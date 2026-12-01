//! `unitybridge.dll`을 Rust에서 불러 보는 실험 도구.
//!
//! 사용법: robomaster-bridge-probe --dll <unitybridge.dll 경로> [옵션]
//!   --seconds <초>     이벤트를 지켜볼 시간(기본 5)
//!   --debug            DLL의 디버그 기록을 켠다
//!   --log-dir <폴더>   DLL이 기록 파일을 쓸 폴더
//!   --connect [주소]   연결 순서를 보낸다(기본 192.168.2.1). 로봇이 없으면 연결되지 않는다.
//!   --video            영상 시작 요청까지 보낸다
//!
//! `--dll`이 없으면 환경 변수 `ROBOMASTER_BRIDGE_DLL`, 그다음 실행 파일 옆의
//! `unitybridge.dll`을 찾는다.

#[cfg(not(windows))]
fn main() {
    eprintln!("이 도구는 Windows에서만 동작합니다.");
}

#[cfg(windows)]
fn main() {
    windows_main::run();
}

#[cfg(windows)]
mod windows_main {
    use robomaster_bridge::proto::{
        connect_sequence, disconnect_command, start_listening, start_video_sequence,
        stop_video_command, EventCode, EventType, DEFAULT_ROBOT_IP,
    };
    use robomaster_bridge::{keys, proto, BridgeEvent, BridgeOptions, Payload, UnityBridge};
    use std::collections::BTreeMap;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    struct Options {
        dll: Option<PathBuf>,
        seconds: f32,
        debug: bool,
        log_dir: Option<String>,
        connect: Option<String>,
        video: bool,
    }

    fn parse_args() -> Options {
        let mut opts = Options {
            dll: None,
            seconds: 5.0,
            debug: false,
            log_dir: None,
            connect: None,
            video: false,
        };
        let mut args = std::env::args().skip(1).peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--dll" => opts.dll = args.next().map(PathBuf::from),
                "--seconds" => {
                    opts.seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(5.0)
                }
                "--debug" => opts.debug = true,
                "--log-dir" => opts.log_dir = args.next(),
                "--connect" => {
                    let ip = args.next_if(|next| !next.starts_with("--"));
                    opts.connect = Some(ip.unwrap_or_else(|| DEFAULT_ROBOT_IP.to_string()));
                }
                "--video" => opts.video = true,
                other => eprintln!("알 수 없는 인자: {other}"),
            }
        }
        opts
    }

    fn find_dll(opts: &Options) -> Option<PathBuf> {
        opts.dll
            .clone()
            .or_else(|| std::env::var_os("ROBOMASTER_BRIDGE_DLL").map(PathBuf::from))
            .or_else(|| {
                let beside = std::env::current_exe().ok()?.with_file_name("unitybridge.dll");
                beside.is_file().then_some(beside)
            })
    }

    pub fn run() {
        let opts = parse_args();
        let Some(dll) = find_dll(&opts) else {
            eprintln!("unitybridge.dll 위치를 알려 주세요: --dll <경로>");
            std::process::exit(2);
        };

        crash_report::install();
        let before = Usage::now();
        println!("[0] 시작 전: 메모리 {:.1} MB", before.memory_mb);

        let started = Instant::now();
        let mut bridge = match UnityBridge::load(&dll) {
            Ok(bridge) => bridge,
            Err(e) => {
                eprintln!("실패: {e}");
                std::process::exit(1);
            }
        };
        crash_report::arm_watch_points();
        let loaded = Usage::now();
        println!(
            "[1] DLL 불러오기 성공: {:.0} ms · 메모리 {:.1} MB (+{:.1})",
            started.elapsed().as_secs_f64() * 1e3,
            loaded.memory_mb,
            loaded.memory_mb - before.memory_mb
        );

        let options = BridgeOptions {
            debuggable: opts.debug,
            log_path: opts.log_dir.clone(),
            ..BridgeOptions::default()
        };
        let init_started = Instant::now();
        let initialized = match bridge.start(&options) {
            Ok(ok) => ok,
            Err(e) => {
                eprintln!("실패: {e}");
                std::process::exit(1);
            }
        };
        let ready = Usage::now();
        println!(
            "[2] 브리지 만들기·콜백 20종 등록·초기화: {:.0} ms · 초기화 결과 {} · 메모리 {:.1} MB (+{:.1})",
            init_started.elapsed().as_secs_f64() * 1e3,
            if initialized { "참" } else { "거짓" },
            ready.memory_mb,
            ready.memory_mb - loaded.memory_mb
        );

        // 보안 키는 값을 찍지 않고 있는지와 길이만 본다.
        let key_lengths: Vec<String> = (0..8)
            .map(|i| match bridge.security_key(i) {
                Ok(Some(key)) if !key.is_empty() => format!("{i}번 {}자", key.chars().count()),
                Ok(_) => format!("{i}번 없음"),
                Err(e) => format!("{i}번 오류({e})"),
            })
            .collect();
        println!("[3] 보안 키 조회: {}", key_lengths.join(" · "));

        let listen = start_listening(keys::AIR_LINK_CONNECTION);
        report("연결 상태 듣기 요청", bridge.send(&listen));
        let available =
            EventCode::new(EventType::GetAvailableValue, keys::AIR_LINK_CONNECTION);
        match bridge.read_text(available) {
            Ok(text) => println!("[4] 연결 상태 값 바로 읽기: {:?}", shorten(&text, 200)),
            Err(e) => println!("[4] 연결 상태 값 바로 읽기 실패: {e}"),
        }

        if let Some(ip) = &opts.connect {
            report(&format!("연결 순서 전송({ip})"), bridge.send_all(&connect_sequence(ip)));
        }
        if opts.video {
            report("영상 시작 요청", bridge.send_all(&start_video_sequence()));
        }

        println!("[5] {:.0}초 동안 이벤트를 지켜봅니다…", opts.seconds);
        let watch_started = Instant::now();
        let watch_usage = Usage::now();
        let window = Duration::from_secs_f32(opts.seconds.max(0.0));
        let mut counts: BTreeMap<u32, u64> = BTreeMap::new();
        let mut shown = 0u32;
        while let Some(left) = window.checked_sub(watch_started.elapsed()) {
            let event = bridge.wait_event(left.min(Duration::from_millis(200)));
            // SDK 기록은 따로 쌓인다. 신호를 기다린 김에 같이 비운다.
            let logs = std::iter::from_fn(|| bridge.try_log());
            for event in event.into_iter().chain(logs) {
                *counts.entry(event.code.raw_type()).or_default() += 1;
                if shown < 60 {
                    let at = watch_started.elapsed().as_secs_f32();
                    println!("    +{at:6.3}s {}", describe(&event));
                    shown += 1;
                }
            }
        }
        let idle = Usage::now();
        let watched = watch_started.elapsed().as_secs_f64();
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let cpu_one_core = (idle.cpu_secs - watch_usage.cpu_secs) / watched.max(1e-9) * 100.0;
        let stats = bridge.stats();
        println!(
            "[6] 지켜본 결과: 콜백 {}회 · CPU 코어 하나의 {:.1}% (전체의 {:.2}%) · 메모리 {:.1} MB",
            stats.callbacks,
            cpu_one_core,
            cpu_one_core / cores,
            idle.memory_mb
        );
        println!(
            "    신호: 가장 많이 쌓인 수 {} · 최신 값으로 덮어씀 {} · 꽉 차서 버림 {}",
            stats.events.peak_waiting, stats.events.replaced, stats.events.dropped_oldest
        );
        println!(
            "    기록: 가장 많이 쌓인 수 {} · 꽉 차서 버림 {}",
            stats.logs.peak_waiting, stats.logs.dropped_oldest
        );
        // 영상 한 장의 크기가 늘 같으면 풀린 화면, 들쭉날쭉하면 압축된 조각이다(로봇으로 확인할 것).
        println!(
            "    영상: {}장 · 못 가져가 덮어씀 {} · 마지막 한 장 {}바이트 · 음성(복사 안 함) {}개",
            stats.video.received, stats.video.replaced, stats.video.last_len, stats.audio_ignored
        );
        println!(
            "    글자 신호: 알려 준 길이보다 긺 {} · 길이 없이 옴 {}",
            stats.text_past_length, stats.text_without_length
        );
        for (raw_type, count) in &counts {
            println!("    종류 {}: {count}회", type_name(*raw_type));
        }

        if opts.video {
            report("영상 정지 요청", bridge.send(&stop_video_command()));
        }
        if opts.connect.is_some() {
            report("연결 닫기", bridge.send(&disconnect_command()));
        }
        let closing = Instant::now();
        drop(bridge);
        println!("[7] 정리(콜백 해제·종료·없애기): {:.0} ms · 정상 종료", closing.elapsed().as_secs_f64() * 1e3);
    }

    fn report(what: &str, result: Result<(), robomaster_bridge::BridgeError>) {
        match result {
            Ok(()) => println!("    {what}: 보냄"),
            Err(e) => println!("    {what}: 실패({e})"),
        }
    }

    fn type_name(raw_type: u32) -> String {
        match EventType::from_u32(raw_type) {
            Some(kind) => format!("{kind:?}({raw_type})"),
            None => format!("모름({raw_type})"),
        }
    }

    fn describe(event: &BridgeEvent) -> String {
        let sub = event.code.sub_type();
        let key = keys::by_value(sub).map_or(String::new(), |k| format!(" {}", k.name));
        let head = format!(
            "#{} {} 하위 {sub}{key} · 꼬리표 {:#x} · 길이 {}",
            event.seq,
            type_name(event.code.raw_type()),
            event.tag,
            event.length
        );
        // 500번의 0·1은 PC가 붙어 있는 Wi-Fi 이름·주소다. 화면에 그대로 찍지 않는다.
        let is_wifi_name = event.code.kind() == Some(EventType::NativeFunctions)
            && matches!(sub, proto::NATIVE_WIFI_SSID | proto::NATIVE_WIFI_BSSID);
        if is_wifi_name {
            return format!("{head} · PC의 Wi-Fi 이름/주소(내용 가림)");
        }
        match &event.payload {
            Payload::None => format!("{head} · 데이터 없음"),
            Payload::Text(text) => format!("{head} · 글자 {:?}", shorten(text, 240)),
            Payload::Number(n) => format!("{head} · 숫자 {n}"),
            Payload::Bytes(bytes) => {
                let hex: Vec<String> = bytes.iter().take(24).map(|b| format!("{b:02x}")).collect();
                format!("{head} · 바이트 {}개 [{}…]", bytes.len(), hex.join(" "))
            }
        }
    }

    fn shorten(text: &str, max_chars: usize) -> String {
        if text.chars().count() <= max_chars {
            text.to_string()
        } else {
            format!("{}…", text.chars().take(max_chars).collect::<String>())
        }
    }

    // ───────────────────────── 죽은 위치 알아내기 ─────────────────────────

    /// DLL 안에서 죽으면 어디서 왜 죽었는지 찍고 끝낸다.
    mod crash_report {
        use std::ffi::c_void;

        #[repr(C)]
        struct ExceptionRecord {
            code: u32,
            flags: u32,
            record: *mut ExceptionRecord,
            address: *mut c_void,
            parameter_count: u32,
            information: [usize; 15],
        }

        #[repr(C)]
        struct ExceptionPointers {
            record: *mut ExceptionRecord,
            context: *mut c_void,
        }

        #[link(name = "kernel32")]
        extern "system" {
            fn AddVectoredExceptionHandler(
                first: u32,
                handler: unsafe extern "system" fn(*mut ExceptionPointers) -> i32,
            ) -> *mut c_void;
            fn GetModuleHandleW(name: *const u16) -> *mut c_void;
            fn GetCurrentThreadId() -> u32;
            fn GetCurrentProcess() -> *mut c_void;
            fn VirtualProtect(address: *mut c_void, size: usize, protect: u32, old: *mut u32) -> i32;
            fn FlushInstructionCache(process: *mut c_void, address: *const c_void, size: usize) -> i32;
            fn RtlCaptureStackBackTrace(
                skip: u32,
                count: u32,
                frames: *mut *mut c_void,
                hash: *mut u32,
            ) -> u16;
        }

        pub fn install() {
            // SAFETY: 프로그램이 끝날 때까지 유효한 함수를 등록한다.
            unsafe { AddVectoredExceptionHandler(1, handler) };
        }

        fn bridge_base() -> usize {
            let name: Vec<u16> = "unitybridge.dll".encode_utf16().chain(Some(0)).collect();
            // SAFETY: 0으로 끝나는 이름.
            unsafe { GetModuleHandleW(name.as_ptr()) as usize }
        }

        fn place(address: usize, base: usize) -> String {
            // DLL 크기(약 17MB) 안이면 DLL 기준 위치로 보여 준다.
            if base != 0 && address >= base && address - base < 0x1100_0000 {
                format!("unitybridge+{:#x}", address - base)
            } else {
                format!("{address:#x}")
            }
        }

        /// 진단용 관측점. 환경 변수 `ROBOMASTER_BRIDGE_WATCH`에 DLL 기준 위치를 쉼표로 적으면
        /// (예: `0x28B4D0,0x28BA07`) 그 자리를 처음 지날 때 한 번씩 레지스터 값을 찍는다.
        /// 명령의 첫 바이트를 잠깐 중단 명령으로 바꿨다가, 걸리면 되돌리고 이어서 실행한다.
        static WATCH: std::sync::OnceLock<Vec<(usize, u8)>> = std::sync::OnceLock::new();

        pub fn arm_watch_points() {
            let Ok(list) = std::env::var("ROBOMASTER_BRIDGE_WATCH") else { return };
            let base = bridge_base();
            if base == 0 {
                return;
            }
            let mut points = Vec::new();
            for item in list.split(',') {
                let item = item.trim().trim_start_matches("0x");
                let Ok(rva) = usize::from_str_radix(item, 16) else { continue };
                let address = base + rva;
                // SAFETY: 불러온 DLL의 코드 영역 안 주소다(사용자가 지정).
                unsafe {
                    let mut old = 0u32;
                    if VirtualProtect(address as *mut c_void, 1, 0x40, &mut old) == 0 {
                        continue;
                    }
                    points.push((address, *(address as *const u8)));
                }
            }
            let _ = WATCH.set(points.clone());
            // 표를 먼저 등록한 뒤에 바꿔 넣는다(걸렸을 때 원래 값을 찾을 수 있게).
            for (address, _) in points {
                // SAFETY: 위에서 쓰기 가능하게 바꾼 주소.
                unsafe {
                    *(address as *mut u8) = 0xCC;
                    FlushInstructionCache(GetCurrentProcess(), address as *const c_void, 1);
                }
            }
        }

        /// 관측점에 걸린 것이면 값을 찍고 원래 명령으로 되돌린 뒤 참을 돌려준다.
        unsafe fn on_watch_point(record: &ExceptionRecord, context: *mut c_void) -> bool {
            let address = record.address as usize;
            let Some(points) = WATCH.get() else { return false };
            let Some(&(_, original)) = points.iter().find(|(a, _)| *a == address) else {
                return false;
            };
            let reg = |offset: usize| -> u64 { *((context as usize + offset) as *const u64) };
            let (rax, rcx, rdx) = (reg(0x78), reg(0x80), reg(0x88));
            eprintln!(
                "  [관측] {} 스레드={} rax={rax:#x}(al={}) rcx={rcx:#x} rdx={rdx:#x}",
                place(address, bridge_base()),
                GetCurrentThreadId(),
                rax & 0xFF
            );
            *(address as *mut u8) = original;
            FlushInstructionCache(GetCurrentProcess(), address as *const c_void, 1);
            *((context as usize + 0xF8) as *mut u64) = address as u64; // 같은 자리부터 다시 실행
            true
        }

        /// 진단용: 2023년판 DLL(13.6 MB)의 내부 상태를 읽어 어디까지 준비됐는지 본다.
        unsafe fn dump_state(base: usize) {
            let ptr_at = |address: usize| -> usize { *(address as *const usize) };
            let bridge = ptr_at(base + 0xC9_FE80);
            let mediator = ptr_at(base + 0xD2_1490);
            let video = ptr_at(base + 0xCA_0D88);
            let logger = ptr_at(base + 0xCA_0DE8);
            eprintln!("!! 상태: 브리지={bridge:#x} 중재자={mediator:#x} 영상관리={video:#x} 내부기록기={logger:#x}");
            if bridge != 0 {
                eprintln!("!!   브리지 초기화 결과 표시(+0x28) = {}", *((bridge + 0x28) as *const u8));
            }
            if mediator != 0 {
                eprintln!("!!   중재자 작업자(+0x108) = {:#x}", ptr_at(mediator + 0x108));
            }
            if video != 0 {
                eprintln!(
                    "!!   영상관리 부품: +0={:#x} +0x10={:#x} +0x20={:#x} +0x118={:#x}",
                    ptr_at(video),
                    ptr_at(video + 0x10),
                    ptr_at(video + 0x20),
                    ptr_at(video + 0x118)
                );
            }
        }

        unsafe extern "system" fn handler(info: *mut ExceptionPointers) -> i32 {
            let record = &*(*info).record;
            if record.code == 0x8000_0003 && on_watch_point(record, (*info).context) {
                return -1; // 이어서 실행
            }
            // 치명적인 것만(C++ 예외나 디버그 출력은 그냥 지나간다).
            let fatal = matches!(record.code, 0xC000_0005 | 0xC000_001D | 0xC000_0094 | 0xC000_00FD | 0xC000_0409);
            if !fatal {
                return 0; // 계속 찾기
            }
            let base = bridge_base();
            eprintln!("!! DLL 안에서 죽음: 예외 {:#x} · 위치 {}", record.code, place(record.address as usize, base));
            if record.code == 0xC000_0005 && record.parameter_count >= 2 {
                let what = match record.information[0] {
                    0 => "읽기",
                    1 => "쓰기",
                    _ => "실행",
                };
                eprintln!("!! 잘못된 메모리 {what}: 주소 {:#x}", record.information[1]);
            }
            let mut frames = [std::ptr::null_mut::<c_void>(); 24];
            let n = RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut());
            let trail: Vec<String> = frames[..n as usize].iter().map(|f| place(*f as usize, base)).collect();
            eprintln!("!! 호출 경로: {}", trail.join(" ← "));
            if base != 0 && std::env::var_os("ROBOMASTER_BRIDGE_TRACE").is_some() {
                dump_state(base);
            }
            std::process::exit(70);
        }
    }

    // ───────────────────────── 사용량 측정 ─────────────────────────

    #[repr(C)]
    #[derive(Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct MemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set: usize,
        working_set: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_non_paged: usize,
        quota_non_paged: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut MemoryCounters,
            size: u32,
        ) -> i32;
    }

    /// 이 프로세스가 지금까지 쓴 CPU 시간과 현재 메모리.
    struct Usage {
        cpu_secs: f64,
        memory_mb: f64,
    }

    impl Usage {
        fn now() -> Self {
            let (mut creation, mut exit) = (FileTime::default(), FileTime::default());
            let (mut kernel, mut user) = (FileTime::default(), FileTime::default());
            let mut memory = MemoryCounters::default();
            memory.cb = std::mem::size_of::<MemoryCounters>() as u32;
            // SAFETY: 이 프로세스 자신을 조회하고, 크기가 맞는 구조체를 넘긴다.
            unsafe {
                let process = GetCurrentProcess();
                GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user);
                K32GetProcessMemoryInfo(process, &mut memory, memory.cb);
            }
            // 100나노초 단위
            let ticks = |t: &FileTime| ((t.high as u64) << 32 | t.low as u64) as f64;
            Self {
                cpu_secs: (ticks(&kernel) + ticks(&user)) / 1e7,
                memory_mb: memory.working_set as f64 / (1024.0 * 1024.0),
            }
        }
    }
}
