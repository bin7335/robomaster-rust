//! `unitybridge.dll`을 실제로 불러 호출하는 부분.
//!
//! DLL은 프로세스에 하나뿐인 전역 브리지를 만들고, 자기 스레드에서 콜백을 부른다.
//! 그래서 [`UnityBridge`]도 프로세스에 하나만 만들 수 있고, 콜백은 데이터를 복사해
//! 대기열에 넣기만 한다.

use crate::proto::{payload_kind, Command, EventCode, EventType, Outgoing, PayloadKind};
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Mutex;
use std::time::Duration;

/// 기존 앱의 `UnityEventCallbackFunc(ulong e, IntPtr data, int length, ulong tag)`.
type Callback = unsafe extern "C" fn(u64, *const c_void, i32, u64);

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn GetLastError() -> u32;
}

#[link(name = "ws2_32")]
extern "system" {
    fn WSAStartup(version: u16, data: *mut u64) -> i32;
}

/// Windows 네트워크 기능(Winsock)을 켠다.
///
/// DLL은 초기화할 때 내부 작업 스레드용 소켓 쌍을 만드는데, 스스로 Winsock을 켜지 않는다.
/// 기존 앱에서는 Unity가 먼저 켜 두기 때문에 문제가 없었다. 켜지 않으면 작업 스레드 시작이
/// 실패하고("start worker failed"), 뒤이어 `UnityBridgeInitialize` 안에서 프로그램이 죽는다
/// (2026-12-01 실험으로 확인: 켜기 전 예외 0xC0000005, 켠 뒤 초기화 결과 참).
fn start_winsock() -> Result<(), BridgeError> {
    // WSADATA(408바이트)보다 넉넉한, 8바이트로 정렬된 자리.
    let mut data = [0u64; 64];
    // SAFETY: 충분히 큰 버퍼를 넘긴다. 버전 2.2 요청.
    let code = unsafe { WSAStartup(0x0202, data.as_mut_ptr()) };
    if code == 0 {
        Ok(())
    } else {
        Err(BridgeError::NetworkStartFailed(code))
    }
}

/// DLL이 있는 폴더를 기준으로 그 DLL이 필요로 하는 파일을 찾는다.
const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x8;

/// 기존 앱이 값 읽기에 쓰는 버퍼 크기(`MAX_AVAILABLE_VALUE_LENGTH`).
const VALUE_BUFFER_LEN: usize = 2048;
/// 콜백 대기열 크기. 넘치면 새 이벤트를 버리고 센다(받는 쪽이 멈춰도 메모리가 늘지 않게).
const QUEUE_LEN: usize = 1024;
/// 읽는 법을 모르는 종류에서 복사할 최대 크기.
const UNKNOWN_COPY_LIMIT: usize = 64 * 1024;
/// 영상·음성 한 덩어리의 최대 크기(1280×720 RGBA보다 넉넉하게).
const BYTES_COPY_LIMIT: usize = 16 * 1024 * 1024;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static SINK: Mutex<Option<SyncSender<BridgeEvent>>> = Mutex::new(None);
static SEEN: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub enum BridgeError {
    NotFound(PathBuf),
    LoadFailed { path: PathBuf, os_error: u32 },
    MissingFunction(&'static str),
    /// Windows 네트워크 기능을 켜지 못했다(Windows 오류 번호).
    NetworkStartFailed(i32),
    /// 이 프로세스에서 이미 브리지를 쓰고 있다.
    AlreadyLoaded,
    NotStarted,
    /// 보낼 글자열 안에 0이 들어 있다.
    BadText,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "DLL 파일이 없습니다: {}", path.display()),
            Self::LoadFailed { path, os_error } => {
                write!(f, "DLL을 불러오지 못했습니다(Windows 오류 {os_error}): {}", path.display())
            }
            Self::MissingFunction(name) => write!(f, "DLL에 {name} 함수가 없습니다"),
            Self::NetworkStartFailed(code) => {
                write!(f, "Windows 네트워크 기능을 켜지 못했습니다(오류 {code})")
            }
            Self::AlreadyLoaded => write!(f, "브리지는 프로세스에 하나만 만들 수 있습니다"),
            Self::NotStarted => write!(f, "브리지를 아직 시작하지 않았습니다"),
            Self::BadText => write!(f, "보낼 글자열에 0 문자가 들어 있습니다"),
        }
    }
}

impl std::error::Error for BridgeError {}

/// DLL이 콜백으로 넘긴 데이터(복사본).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    None,
    Text(String),
    Number(i64),
    Bytes(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeEvent {
    pub code: EventCode,
    pub tag: u64,
    /// DLL이 알려 준 길이 그대로(글자열에서는 의미가 확인되지 않았다).
    pub length: i32,
    pub payload: Payload,
}

/// `CreateUnityBridge`에 넘기는 값.
#[derive(Debug, Clone)]
pub struct BridgeOptions {
    pub name: String,
    pub debuggable: bool,
    /// DLL이 기록 파일을 쓸 경로. 기존 앱은 넘기지 않는다.
    pub log_path: Option<String>,
}

impl Default for BridgeOptions {
    /// 기존 앱과 같은 값: `CreateUnityBridge("Robomaster", false, null)`.
    fn default() -> Self {
        Self { name: "Robomaster".into(), debuggable: false, log_path: None }
    }
}

/// DLL이 내보내는 함수들. 형식은 기존 앱의 선언과 같다.
struct Api {
    create: unsafe extern "C" fn(*const c_char, i32, *const c_char),
    destroy: unsafe extern "C" fn(),
    /// 참/거짓을 돌려준다. 아래 1바이트만 믿는다(위쪽은 정해져 있지 않을 수 있다).
    initialize: unsafe extern "C" fn() -> u8,
    uninitialize: unsafe extern "C" fn(),
    set_callback: unsafe extern "C" fn(u64, Option<Callback>),
    send: unsafe extern "C" fn(u64, *mut c_void, u64),
    send_string: unsafe extern "C" fn(u64, *const c_char, u64),
    send_number: unsafe extern "C" fn(u64, u64, u64),
    security_key: unsafe extern "C" fn(i32) -> *const c_char,
}

pub struct UnityBridge {
    api: Api,
    events: Receiver<BridgeEvent>,
    value_buffer: Box<[u8; VALUE_BUFFER_LEN]>,
    started: bool,
}

impl UnityBridge {
    /// DLL을 메모리에 올리고 함수 위치를 찾는다. 아직 아무것도 시작하지 않는다.
    pub fn load(dll: &Path) -> Result<Self, BridgeError> {
        if !dll.is_file() {
            return Err(BridgeError::NotFound(dll.to_path_buf()));
        }
        if ACTIVE.swap(true, Ordering::SeqCst) {
            return Err(BridgeError::AlreadyLoaded);
        }
        match Self::load_inner(dll) {
            Ok(bridge) => Ok(bridge),
            Err(e) => {
                ACTIVE.store(false, Ordering::SeqCst);
                Err(e)
            }
        }
    }

    fn load_inner(dll: &Path) -> Result<Self, BridgeError> {
        start_winsock()?;
        let full = std::path::absolute(dll).unwrap_or_else(|_| dll.to_path_buf());
        let wide: Vec<u16> = full.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: 0으로 끝나는 경로를 넘긴다.
        let module = unsafe {
            LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH)
        };
        if module.is_null() {
            // SAFETY: 인자 없는 Windows 함수.
            let os_error = unsafe { GetLastError() };
            return Err(BridgeError::LoadFailed { path: full, os_error });
        }

        let find = |name: &'static str| -> Result<*mut c_void, BridgeError> {
            let c_name = CString::new(name).map_err(|_| BridgeError::MissingFunction(name))?;
            // SAFETY: 방금 불러온 모듈과 0으로 끝나는 이름.
            let address = unsafe { GetProcAddress(module, c_name.as_ptr()) };
            if address.is_null() {
                Err(BridgeError::MissingFunction(name))
            } else {
                Ok(address)
            }
        };
        // SAFETY: 각 주소는 DLL이 내보낸 함수이고, 형식은 기존 앱의 선언과 같다.
        // x64 Windows에는 호출 규약이 하나뿐이다.
        let api = unsafe {
            Api {
                create: std::mem::transmute(find("CreateUnityBridge")?),
                destroy: std::mem::transmute(find("DestroyUnityBridge")?),
                initialize: std::mem::transmute(find("UnityBridgeInitialize")?),
                // 철자는 DLL에 있는 그대로다(Uninitialze).
                uninitialize: std::mem::transmute(find("UnityBridgeUninitialze")?),
                set_callback: std::mem::transmute(find("UnitySetEventCallback")?),
                send: std::mem::transmute(find("UnitySendEvent")?),
                send_string: std::mem::transmute(find("UnitySendEventWithString")?),
                send_number: std::mem::transmute(find("UnitySendEventWithNumber")?),
                security_key: std::mem::transmute(find("UnityGetSecurityKeyByKeyChainIndex")?),
            }
        };

        let (sender, events) = sync_channel(QUEUE_LEN);
        if let Ok(mut sink) = SINK.lock() {
            *sink = Some(sender);
        }
        Ok(Self { api, events, value_buffer: Box::new([0; VALUE_BUFFER_LEN]), started: false })
    }

    /// 기존 앱의 `Init`과 같은 순서로 브리지를 켠다:
    /// 만들기 → 모든 이벤트 종류에 콜백 걸기 → 초기화.
    /// 초기화 함수가 돌려준 참/거짓을 그대로 돌려준다.
    pub fn start(&mut self, options: &BridgeOptions) -> Result<bool, BridgeError> {
        let name = CString::new(options.name.as_str()).map_err(|_| BridgeError::BadText)?;
        let log_path = match &options.log_path {
            Some(path) => Some(CString::new(path.as_str()).map_err(|_| BridgeError::BadText)?),
            None => None,
        };
        // SAFETY: 글자열은 호출이 끝날 때까지 살아 있고, 콜백은 프로그램이 끝날 때까지 유효한 함수다.
        let ok = unsafe {
            trace("CreateUnityBridge 호출");
            (self.api.create)(
                name.as_ptr(),
                options.debuggable as i32,
                log_path.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            );
            self.started = true;
            trace("콜백 등록");
            for kind in EventType::ALL {
                (self.api.set_callback)(EventCode::of(kind).0, Some(on_event));
            }
            trace("UnityBridgeInitialize 호출");
            (self.api.initialize)() != 0
        };
        trace("초기화 끝");
        Ok(ok)
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    /// 이벤트 하나를 보낸다.
    pub fn send(&self, command: &Command) -> Result<(), BridgeError> {
        if !self.started {
            return Err(BridgeError::NotStarted);
        }
        // SAFETY: 글자열은 호출이 끝날 때까지 살아 있다.
        unsafe {
            match &command.value {
                Outgoing::Nothing => {
                    (self.api.send)(command.code.0, std::ptr::null_mut(), command.tag)
                }
                Outgoing::Number(n) => (self.api.send_number)(command.code.0, *n, command.tag),
                Outgoing::Text(text) => {
                    let c_text = CString::new(text.as_str()).map_err(|_| BridgeError::BadText)?;
                    (self.api.send_string)(command.code.0, c_text.as_ptr(), command.tag)
                }
            }
        }
        Ok(())
    }

    pub fn send_all(&self, commands: &[Command]) -> Result<(), BridgeError> {
        commands.iter().try_for_each(|c| self.send(c))
    }

    /// 버퍼를 넘겨 그 자리에서 글자열 값을 받아 온다(기존 앱의 `GetStringValueWithEvent`).
    pub fn read_text(&mut self, code: EventCode) -> Result<String, BridgeError> {
        if !self.started {
            return Err(BridgeError::NotStarted);
        }
        self.value_buffer.fill(0);
        // SAFETY: 기존 앱과 같은 크기의 버퍼를 넘긴다.
        unsafe { (self.api.send)(code.0, self.value_buffer.as_mut_ptr().cast(), 0) };
        // DLL이 끝의 0을 덮어썼더라도 버퍼 밖을 읽지 않는다.
        let end = self.value_buffer.iter().position(|b| *b == 0).unwrap_or(VALUE_BUFFER_LEN);
        Ok(String::from_utf8_lossy(&self.value_buffer[..end]).into_owned())
    }

    /// DLL 안에 들어 있는 보안 키를 번호로 꺼낸다. 없으면 `None`.
    pub fn security_key(&self, index: i32) -> Result<Option<String>, BridgeError> {
        if !self.started {
            return Err(BridgeError::NotStarted);
        }
        // SAFETY: 돌려받은 주소가 비어 있지 않으면 0으로 끝나는 글자열이다(기존 앱도 그렇게 읽는다).
        unsafe {
            let ptr = (self.api.security_key)(index);
            if ptr.is_null() {
                Ok(None)
            } else {
                Ok(Some(CStr::from_ptr(ptr).to_string_lossy().into_owned()))
            }
        }
    }

    /// 쌓여 있는 이벤트 하나. 없으면 바로 `None`.
    pub fn try_event(&self) -> Option<BridgeEvent> {
        self.events.try_recv().ok()
    }

    /// 이벤트를 기다린다. 시간이 지나면 `None`.
    pub fn wait_event(&self, timeout: Duration) -> Option<BridgeEvent> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Some(event),
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
        }
    }

    /// DLL이 콜백을 부른 횟수.
    pub fn callbacks_seen(&self) -> u64 {
        SEEN.load(Ordering::Relaxed)
    }

    /// 대기열이 차서 버린 이벤트 수.
    pub fn events_dropped(&self) -> u64 {
        DROPPED.load(Ordering::Relaxed)
    }
}

impl Drop for UnityBridge {
    /// 기존 앱의 `UnInit`과 같은 순서: 콜백 해제 → 종료 → 없애기.
    /// DLL 자체는 메모리에서 내리지 않는다(DLL이 만든 스레드가 남아 있을 수 있다).
    fn drop(&mut self) {
        if self.started {
            // SAFETY: 시작한 브리지를 한 번만 정리한다.
            unsafe {
                for kind in EventType::ALL {
                    (self.api.set_callback)(EventCode::of(kind).0, None);
                }
                (self.api.uninitialize)();
                (self.api.destroy)();
            }
        }
        if let Ok(mut sink) = SINK.lock() {
            *sink = None;
        }
        ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// 환경 변수 `ROBOMASTER_BRIDGE_TRACE`가 있으면 DLL 호출 단계를 바로바로 찍는다.
/// DLL 안에서 죽었을 때 어느 호출이었는지 알기 위한 것이다.
fn trace(step: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("ROBOMASTER_BRIDGE_TRACE").is_some()) {
        eprintln!("  [bridge] {step}");
    }
}

/// DLL 스레드에서 불린다. 데이터를 복사해 대기열에 넣기만 하고 바로 돌아간다.
unsafe extern "C" fn on_event(code: u64, data: *const c_void, length: i32, tag: u64) {
    SEEN.fetch_add(1, Ordering::Relaxed);
    let code = EventCode(code);
    trace(&format!("콜백 code={:#x} data={data:?} length={length} tag={tag:#x}", code.0));
    let payload = read_payload(code, data, length, tag);
    let Ok(sink) = SINK.lock() else { return };
    if let Some(sender) = sink.as_ref() {
        if let Err(TrySendError::Full(_)) =
            sender.try_send(BridgeEvent { code, tag, length, payload })
        {
            DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// SAFETY: `data`는 DLL이 콜백 동안 유효하다고 보장하는 주소여야 한다.
unsafe fn read_payload(code: EventCode, data: *const c_void, length: i32, tag: u64) -> Payload {
    if data.is_null() {
        return Payload::None;
    }
    let copy = |limit: usize| match usize::try_from(length) {
        Ok(len) if len > 0 => {
            Payload::Bytes(std::slice::from_raw_parts(data.cast::<u8>(), len.min(limit)).to_vec())
        }
        _ => Payload::None,
    };
    match payload_kind(code, tag) {
        PayloadKind::Text => {
            Payload::Text(CStr::from_ptr(data.cast()).to_string_lossy().into_owned())
        }
        PayloadKind::Number => Payload::Number(data.cast::<i64>().read_unaligned()),
        PayloadKind::Bytes => copy(BYTES_COPY_LIMIT),
        // 읽는 법을 모르면 글자열로 단정하지 않고, 길이가 있을 때만 그만큼 복사한다.
        PayloadKind::Unknown => copy(UNKNOWN_COPY_LIMIT),
    }
}
