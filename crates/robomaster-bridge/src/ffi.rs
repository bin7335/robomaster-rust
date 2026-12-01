//! `unitybridge.dll`을 실제로 불러 호출하는 부분.
//!
//! DLL은 프로세스에 하나뿐인 전역 브리지를 만들고, 자기 스레드에서 콜백을 부른다.
//! 그래서 [`UnityBridge`]도 프로세스에 하나만 만들 수 있고, 콜백은 데이터를 복사해
//! 정해진 칸([`crate::inbox`])에 넣기만 한다.

use crate::inbox::{
    lane, BridgeEvent, FrameInfo, FrameStats, Inbox, Incoming, Lane, LatestFrame, QueueStats,
};
use crate::proto::{
    payload_kind, Command, EventCode, EventType, Outgoing, PayloadKind, NATIVE_WIFI_BSSID,
    NATIVE_WIFI_SSID,
};
use std::ffi::{c_char, c_void, CStr, CString};
use std::fmt;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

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
/// 응답·상태 신호 대기줄 크기. 넘치면 옛것부터 버리고 센다(받는 쪽이 멈춰도 메모리가 늘지 않게).
const QUEUE_LEN: usize = 1024;
/// SDK 기록 대기줄 크기. 기록은 진단용이라 적게 둔다.
const LOG_QUEUE_LEN: usize = 256;
/// 읽는 법을 모르는 종류에서 복사할 최대 크기.
const UNKNOWN_COPY_LIMIT: usize = 64 * 1024;
/// 글자열에서 끝 표시(0)를 찾아 읽어 나가는 최대 길이.
const TEXT_SCAN_LIMIT: usize = 64 * 1024;
/// 영상 한 장의 최대 크기(1280×720 RGBA보다 넉넉하게).
const BYTES_COPY_LIMIT: usize = 16 * 1024 * 1024;

/// 응답·상태 신호와 SDK 기록을 두는 칸.
struct Queues {
    events: Inbox,
    logs: Inbox,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static QUEUES: Mutex<Queues> =
    Mutex::new(Queues { events: Inbox::new(QUEUE_LEN), logs: Inbox::new(LOG_QUEUE_LEN) });
/// 응답·상태 신호가 들어오면 기다리는 쪽을 깨운다.
static EVENT_ARRIVED: Condvar = Condvar::new();
/// 영상은 크기가 커서 자물쇠를 따로 쓴다. 영상을 복사하는 동안 다른 신호가 기다리지 않는다.
static VIDEO: Mutex<LatestFrame> = Mutex::new(LatestFrame::new());
static SEEN: AtomicU64 = AtomicU64::new(0);
static AUDIO_IGNORED: AtomicU64 = AtomicU64::new(0);
static TEXT_PAST_LENGTH: AtomicU64 = AtomicU64::new(0);
static TEXT_WITHOUT_LENGTH: AtomicU64 = AtomicU64::new(0);

/// 다른 스레드가 죽으면서 자물쇠를 쥐고 있었더라도 내용은 그대로 쓴다.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 받은 신호가 어떻게 처리됐는지. 버리거나 덮어쓴 것을 숨기지 않기 위한 숫자다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BridgeStats {
    /// DLL이 콜백을 부른 횟수
    pub callbacks: u64,
    pub events: QueueStats,
    pub logs: QueueStats,
    pub video: FrameStats,
    /// 복사하지 않고 넘긴 음성 덩어리 수
    pub audio_ignored: u64,
    /// 글자열이 DLL이 알려 준 길이보다 길게 이어진 횟수(길이의 뜻을 확인하기 위한 숫자)
    pub text_past_length: u64,
    /// 글자열인데 길이가 0 이하로 온 횟수
    pub text_without_length: u64,
}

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
    value_buffer: Box<[u8; VALUE_BUFFER_LEN]>,
    started: bool,
}

/// 응답·상태 신호가 올 때까지 기다린다. 기다리는 동안 CPU를 쓰지 않는다.
fn wait_for_event(timeout: Duration) -> Option<BridgeEvent> {
    let deadline = Instant::now() + timeout;
    let mut queues = lock(&QUEUES);
    loop {
        if let Some(event) = queues.events.pop() {
            return Some(event);
        }
        let left = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        queues = EVENT_ARRIVED
            .wait_timeout(queues, left)
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .0;
    }
}

/// 자물쇠는 하나씩, 한 번씩만 잡는다(같은 자물쇠를 한 문장에서 두 번 잡으면 멈춘다).
fn collect_stats() -> BridgeStats {
    let (events, logs) = {
        let queues = lock(&QUEUES);
        (queues.events.stats(), queues.logs.stats())
    };
    BridgeStats {
        callbacks: SEEN.load(Ordering::Relaxed),
        events,
        logs,
        video: lock(&VIDEO).stats(),
        audio_ignored: AUDIO_IGNORED.load(Ordering::Relaxed),
        text_past_length: TEXT_PAST_LENGTH.load(Ordering::Relaxed),
        text_without_length: TEXT_WITHOUT_LENGTH.load(Ordering::Relaxed),
    }
}

/// 이전 브리지가 남긴 신호와 집계를 지운다.
fn reset_received() {
    let mut queues = lock(&QUEUES);
    queues.events.reset();
    queues.logs.reset();
    drop(queues);
    lock(&VIDEO).reset();
    for counter in [&SEEN, &AUDIO_IGNORED, &TEXT_PAST_LENGTH, &TEXT_WITHOUT_LENGTH] {
        counter.store(0, Ordering::Relaxed);
    }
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

        reset_received();
        let bridge = Self { api, value_buffer: Box::new([0; VALUE_BUFFER_LEN]), started: false };
        // 로봇 없이 받아 봐서 "지금 값"이라는 것이 확인된 신호만 처음부터 최신 값만 둔다.
        bridge.keep_latest_only(EventCode::of(EventType::VideoTransferSpeed));
        bridge.keep_latest_only(EventCode::new(EventType::NativeFunctions, NATIVE_WIFI_SSID));
        bridge.keep_latest_only(EventCode::new(EventType::NativeFunctions, NATIVE_WIFI_BSSID));
        Ok(bridge)
    }

    /// 이 번호의 신호는 최신 값만 있으면 된다고 알린다(각도·속도·배터리 같은 "지금 값").
    /// 읽기 전에 같은 번호가 또 오면 줄을 늘리지 않고 값만 바꾼다.
    ///
    /// 피격·발사처럼 한 번 한 번이 의미 있는 신호에는 쓰지 않는다. 지정하지 않은 신호는
    /// 합치지 않고 순서대로 둔다.
    pub fn keep_latest_only(&self, code: EventCode) {
        lock(&QUEUES).events.keep_latest_only(code);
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

    /// 쌓여 있는 응답·상태 신호 하나. 없으면 바로 `None`.
    pub fn try_event(&self) -> Option<BridgeEvent> {
        lock(&QUEUES).events.pop()
    }

    /// 응답·상태 신호를 기다린다. 시간이 지나면 `None`.
    pub fn wait_event(&self, timeout: Duration) -> Option<BridgeEvent> {
        wait_for_event(timeout)
    }

    /// 쌓여 있는 SDK 기록 한 줄. 조종 흐름과 따로 읽는다.
    pub fn try_log(&self) -> Option<BridgeEvent> {
        lock(&QUEUES).logs.pop()
    }

    /// 아직 가져가지 않은 가장 최근 영상 한 장을 `into`에 넘긴다(버퍼 맞바꿈).
    /// 같은 `into`를 계속 넘기면 장면마다 메모리를 새로 잡지 않는다.
    pub fn take_video(&self, into: &mut Vec<u8>) -> Option<FrameInfo> {
        lock(&VIDEO).take(into)
    }

    /// 받은 신호가 어떻게 처리됐는지(쌓인 수, 덮어쓴 수, 버린 수).
    pub fn stats(&self) -> BridgeStats {
        collect_stats()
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
        // 콜백을 해제한 뒤이므로 더 들어오지 않는다. 남은 것은 다음 `load`가 지운다.
        ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// 환경 변수 `ROBOMASTER_BRIDGE_TRACE`가 있으면 DLL 호출 단계를 바로바로 찍는다.
/// DLL 안에서 죽었을 때 어느 호출이었는지 알기 위한 것이다.
fn trace_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("ROBOMASTER_BRIDGE_TRACE").is_some())
}

fn trace(step: &str) {
    if trace_on() {
        eprintln!("  [bridge] {step}");
    }
}

/// DLL 스레드에서 불린다. 데이터를 정해진 칸에 복사해 넣기만 하고 바로 돌아간다.
unsafe extern "C" fn on_event(code: u64, data: *const c_void, length: i32, tag: u64) {
    let seq = SEEN.fetch_add(1, Ordering::Relaxed);
    let code = EventCode(code);
    // 추적을 켰을 때만 글자를 만든다(신호마다 메모리를 잡지 않는다).
    if trace_on() {
        eprintln!("  [bridge] 콜백 code={:#x} data={data:?} length={length} tag={tag:#x}", code.0);
    }
    match lane(code) {
        Lane::Ignored => {
            AUDIO_IGNORED.fetch_add(1, Ordering::Relaxed);
        }
        Lane::Video => {
            if let Some(bytes) = view_bytes(data, length, BYTES_COPY_LIMIT) {
                lock(&VIDEO).put(FrameInfo { seq, tag, length }, bytes);
            }
        }
        Lane::Logs => {
            let incoming = view_payload(code, data, length, tag);
            lock(&QUEUES).logs.push(seq, code, tag, length, incoming);
        }
        Lane::Events => {
            let incoming = view_payload(code, data, length, tag);
            lock(&QUEUES).events.push(seq, code, tag, length, incoming);
            EVENT_ARRIVED.notify_one();
        }
    }
}

/// SAFETY: `data`는 비어 있거나, DLL이 콜백 동안 `length`바이트가 유효하다고 보장하는 주소여야 한다.
unsafe fn view_bytes<'a>(data: *const c_void, length: i32, limit: usize) -> Option<&'a [u8]> {
    match usize::try_from(length) {
        Ok(len) if len > 0 && !data.is_null() => {
            Some(std::slice::from_raw_parts(data.cast::<u8>(), len.min(limit)))
        }
        _ => None,
    }
}

/// 0으로 끝나는 글자열을 끝 표시 앞까지 본다.
///
/// 기존 앱은 길이를 쓰지 않고 끝 표시만 믿는다(`Marshal.PtrToStringAnsi(ptr)`). 길이가 글자 수를
/// 뜻하는지는 로봇으로 확인하지 못했으므로 길이로 자르지 않는다. 대신 읽는 양에 한도를 두고,
/// 길이와 어긋난 횟수를 세어 둔다(로봇을 켜면 이 숫자로 길이의 뜻을 확인할 수 있다).
///
/// SAFETY: `data`는 콜백 동안 유효한, 0으로 끝나는 글자열이어야 한다.
unsafe fn view_text<'a>(data: *const u8, length: i32) -> &'a [u8] {
    let mut end = 0;
    while end < TEXT_SCAN_LIMIT && *data.add(end) != 0 {
        end += 1;
    }
    match usize::try_from(length) {
        Ok(len) if len > 0 => {
            if end > len {
                TEXT_PAST_LENGTH.fetch_add(1, Ordering::Relaxed);
            }
        }
        _ => {
            TEXT_WITHOUT_LENGTH.fetch_add(1, Ordering::Relaxed);
        }
    }
    std::slice::from_raw_parts(data, end)
}

/// SAFETY: `data`는 DLL이 콜백 동안 유효하다고 보장하는 주소여야 한다.
unsafe fn view_payload<'a>(
    code: EventCode,
    data: *const c_void,
    length: i32,
    tag: u64,
) -> Incoming<'a> {
    if data.is_null() {
        return Incoming::None;
    }
    match payload_kind(code, tag) {
        PayloadKind::Text => Incoming::Text(view_text(data.cast(), length)),
        PayloadKind::Number => Incoming::Number(data.cast::<i64>().read_unaligned()),
        PayloadKind::Bytes => {
            view_bytes(data, length, BYTES_COPY_LIMIT).map_or(Incoming::None, Incoming::Bytes)
        }
        // 읽는 법을 모르면 글자열로 단정하지 않고, 길이가 있을 때만 그만큼 복사한다.
        PayloadKind::Unknown => {
            view_bytes(data, length, UNKNOWN_COPY_LIMIT).map_or(Incoming::None, Incoming::Bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::Payload;

    /// 콜백과 전역 칸을 쓰는 시험은 한 번에 하나만 돈다.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn call(code: EventCode, data: &[u8], length: i32, tag: u64) {
        let ptr = if data.is_empty() { std::ptr::null() } else { data.as_ptr().cast() };
        // SAFETY: 시험이 넘긴 버퍼는 호출 동안 살아 있고, 글자열은 0으로 끝난다.
        unsafe { on_event(code.0, ptr, length, tag) };
    }

    fn fresh() -> MutexGuard<'static, ()> {
        let guard = lock(&SERIAL);
        reset_received();
        guard
    }

    fn pop_event() -> Option<BridgeEvent> {
        lock(&QUEUES).events.pop()
    }

    fn stats() -> BridgeStats {
        collect_stats()
    }

    #[test]
    fn video_and_logs_do_not_push_out_replies() {
        let _serial = fresh();
        let reply = EventCode::new(EventType::GetValue, 5);
        call(reply, b"{\"Value\":1}\0", 0, 77);
        // 영상 2000장과 기록 2000줄이 쏟아져도 응답은 그대로 남는다.
        let frame = vec![3u8; 4096];
        for _ in 0..2000 {
            call(EventCode::of(EventType::VideoDataRecv), &frame, frame.len() as i32, 0);
            call(EventCode::of(EventType::PrintLog), b"log line\0", 0, 0);
        }
        let got = stats();
        assert_eq!(got.callbacks, 4001);
        assert_eq!((got.events.waiting, got.events.dropped_oldest), (1, 0));
        assert_eq!((got.logs.waiting, got.logs.dropped_oldest), (LOG_QUEUE_LEN, 2000 - 256));
        assert_eq!(got.video, FrameStats { received: 2000, replaced: 1999, last_len: 4096 });

        let event = pop_event().unwrap();
        assert_eq!((event.seq, event.tag), (0, 77));
        assert_eq!(event.payload, Payload::Text("{\"Value\":1}".into()));

        let mut mine = Vec::new();
        let info = lock(&VIDEO).take(&mut mine).unwrap();
        assert_eq!((info.seq, mine.len()), (3999, 4096));
    }

    #[test]
    fn audio_is_counted_but_not_copied() {
        let _serial = fresh();
        call(EventCode::of(EventType::AudioDataRecv), &[1, 2, 3, 4], 4, 0);
        let got = stats();
        assert_eq!(got.audio_ignored, 1);
        assert_eq!((got.events.waiting, got.logs.waiting, got.video.received), (0, 0, 0));
    }

    #[test]
    fn text_is_read_up_to_its_end_mark_and_length_mismatch_is_counted() {
        let _serial = fresh();
        let listen = EventCode::new(EventType::StartListening, 9);
        call(listen, b"abc\0zzz", 3, 0); // 길이와 맞음
        call(listen, b"abc\0", 4, 0); // 끝 표시까지 센 길이
        call(listen, b"abcdef\0", 2, 0); // 길이보다 길게 이어짐
        call(listen, b"abc\0", 0, 0); // 길이 없음
        let texts: Vec<Payload> = std::iter::from_fn(pop_event).map(|e| e.payload).collect();
        assert_eq!(
            texts,
            ["abc", "abc", "abcdef", "abc"].map(|t| Payload::Text(t.into())).to_vec()
        );
        let got = stats();
        assert_eq!((got.text_past_length, got.text_without_length), (1, 1));
    }

    #[test]
    fn number_and_missing_data_are_read_as_such() {
        let _serial = fresh();
        let speed = EventCode::of(EventType::VideoTransferSpeed);
        call(speed, &42i64.to_le_bytes(), 8, 1 << 56);
        call(EventCode::of(EventType::StartVideo), &[], 0, 0);
        assert_eq!(pop_event().unwrap().payload, Payload::Number(42));
        assert_eq!(pop_event().unwrap().payload, Payload::None);
    }

    #[test]
    fn waiting_reader_gets_the_signal_and_times_out_when_none_comes() {
        let _serial = fresh();
        let started = Instant::now();
        assert!(wait_for_event(Duration::from_millis(50)).is_none());
        assert!(started.elapsed() >= Duration::from_millis(45));

        let sender = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            call(EventCode::of(EventType::Connection), &[], 0, 0);
        });
        let started = Instant::now();
        assert!(wait_for_event(Duration::from_secs(5)).is_some());
        assert!(started.elapsed() < Duration::from_secs(2));
        sender.join().unwrap();
    }
}
