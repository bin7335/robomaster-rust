//! 로봇 영상 수신. 별도 스레드에서 TCP로 H.264를 받아 디코딩하고, 가장 최근 화면 한 장만 넘긴다.
//!
//! 화면을 쌓아 두지 않는다(대기열 없음). 처리가 밀리면 옛 화면을 버리므로 지연이 늘지 않는다.
//! 영상이 한꺼번에 밀려 오면 운영체제에 쌓인 것까지 그 자리에서 다 읽고, 맨 마지막 한 장만
//! 화면용으로 바꾼다. 그 사이에 기준 화면이 있으면 그 앞은 디코딩도 건너뛴다.
//! 연결이 끊기면 스스로 다시 붙고, 안 붙는 이유를 화면에 알려 준다.

use eframe::egui::{Color32, ColorImage, Context};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use robomaster_core::h264::{self, AccessUnitAssembler, NalSplitter};
use robomaster_core::teststamp;
use std::io::{self, Read};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// 이만큼 데이터가 끊기면 지금까지 받은 것을 한 프레임으로 보고 바로 디코딩한다.
/// 다음 프레임이 올 때까지(약 33ms) 기다리지 않기 위한 값이다.
///
/// 무선에서는 한 프레임이 조각나 뜸을 들이며 올 수 있다. 덜 받은 프레임을 처리해 버린 것이
/// 확인될 때마다 다음 단계로 늘리고, 끝까지 가면 이 방식을 끄고 다음 프레임의 시작을
/// 기다린다(항상 안전하지만 한 프레임만큼 늦다).
const IDLE_FLUSH_STEPS: [Duration; 3] = [
    Duration::from_millis(3),
    Duration::from_millis(6),
    Duration::from_millis(12),
];
/// 프레임을 받는 도중에 다음 데이터를 확인하는 간격.
/// Windows의 소켓 수신 제한 시간은 10ms 넘게 늦어져서 직접 짧게 확인한다.
const POLL: Duration = Duration::from_millis(1);
/// 받을 것이 없을 때 한 번 기다리는 시간(종료 신호를 확인하는 주기).
const QUIET_WAIT: Duration = Duration::from_millis(250);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const RETRY_DELAY: Duration = Duration::from_millis(500);
/// 밀린 데이터를 한 번에 읽어 들이는 양의 한도. 넘으면 일단 처리하고 이어서 읽는다.
const DRAIN_LIMIT: usize = 4 * 1024 * 1024;

pub struct VideoFrame {
    pub image: ColorImage,
    /// 이 화면의 마지막 데이터를 받은 시각
    pub received: Instant,
    pub decode_ms: f32,
    /// 시험용 영상에만 들어 있는 "보낸 시각" 표식
    pub sent_at_ms: Option<u64>,
}

/// 영상이 얼마나 밀리고 버려졌는지. 화면에 그대로 보여 준다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VideoCounters {
    /// 화면에 올리지 않고 넘어간 프레임 수(더 새 화면이 이미 와 있었다)
    pub not_shown: u64,
    /// 그중 디코딩도 하지 않고 건너뛴 수(기준 화면부터 다시 시작)
    pub skipped: u64,
    /// 영상이 아닌 데이터가 한도까지 쌓여 버린 횟수
    pub resyncs: u64,
    /// 마지막으로 확인한 뒤 한꺼번에 도착한 프레임 수의 최댓값. 1 이하면 밀림이 없다.
    pub peak_batch: u32,
}

/// 화면이 한 번에 가져가는 영상 상태.
pub struct VideoUpdate {
    /// 아직 가져가지 않은 가장 최근 화면
    pub frame: Option<VideoFrame>,
    pub connected: bool,
    /// 연결이 안 되거나 끊긴 이유
    pub trouble: Option<Arc<str>>,
    /// 누적값. `peak_batch`만 지난번 확인 뒤의 값이다.
    pub counters: VideoCounters,
}

#[derive(Default)]
struct Shared {
    latest: Option<VideoFrame>,
    connected: bool,
    trouble: Option<Arc<str>>,
    counters: VideoCounters,
}

pub struct VideoReceiver {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl VideoReceiver {
    /// `addr`은 `호스트:포트`. 새 화면이 오면 `ctx`로 다시 그리기를 요청한다.
    pub fn spawn(addr: String, ctx: Context) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_shared, thread_stop) = (shared.clone(), stop.clone());
        std::thread::Builder::new()
            .name("video".to_owned())
            .spawn(move || run(&addr, &thread_shared, &thread_stop, &ctx))
            .expect("영상 스레드를 만들 수 없음");
        Self { shared, stop }
    }

    /// 화면이 매 프레임 부른다. 새 화면과 상태를 한 번에 가져간다.
    pub fn poll(&self) -> VideoUpdate {
        let mut shared = lock(&self.shared);
        let counters = shared.counters;
        shared.counters.peak_batch = 0;
        VideoUpdate {
            frame: shared.latest.take(),
            connected: shared.connected,
            trouble: shared.trouble.clone(),
            counters,
        }
    }
}

impl Drop for VideoReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(addr: &str, shared: &Mutex<Shared>, stop: &AtomicBool, ctx: &Context) {
    while !stop.load(Ordering::Relaxed) {
        // 끊긴 이유가 무엇이든 할 일은 같다(다시 붙는다). 다만 이유는 화면에 알려 준다.
        let trouble = match connect(addr) {
            Ok(stream) => {
                set_link_state(shared, true, None);
                ctx.request_repaint();
                match receive(stream, shared, stop, ctx) {
                    Ok(()) => "카메라 쪽에서 연결을 끊음".to_owned(),
                    Err(e) => format!("받는 중 끊김 · {e}"),
                }
            }
            Err(reason) => reason,
        };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        set_link_state(shared, false, Some(&trouble));
        ctx.request_repaint();
        std::thread::sleep(RETRY_DELAY);
    }
}

fn set_link_state(shared: &Mutex<Shared>, connected: bool, trouble: Option<&str>) {
    let mut shared = lock(shared);
    shared.connected = connected;
    // 같은 이유로 다시 실패할 때마다 글자를 새로 만들지 않는다.
    if shared.trouble.as_deref() != trouble {
        shared.trouble = trouble.map(Arc::from);
    }
}

/// 연결이 안 되는 이유를 사람이 읽을 말로 바꾼다.
fn connect_trouble(kind: io::ErrorKind, detail: &str) -> String {
    use io::ErrorKind::*;
    match kind {
        ConnectionRefused => "거부됨 · 카메라가 꺼져 있거나 포트가 다름".to_owned(),
        TimedOut => "응답 없음 · 카메라가 꺼져 있거나 주소·포트가 다름".to_owned(),
        NetworkUnreachable | HostUnreachable | AddrNotAvailable => {
            "그 주소로 갈 수 없음 · 로봇 Wi-Fi에 연결돼 있는지 확인".to_owned()
        }
        _ => format!("연결 실패 · {detail}"),
    }
}

fn connect(addr: &str) -> Result<TcpStream, String> {
    let target = addr
        .to_socket_addrs()
        .ok()
        .and_then(|mut found| found.next())
        .ok_or_else(|| "주소를 알 수 없음 · 호스트:포트 형식인지 확인".to_owned())?;
    let stream = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT)
        .map_err(|e| connect_trouble(e.kind(), &e.to_string()))?;
    stream
        .set_nodelay(true)
        .and_then(|()| stream.set_read_timeout(Some(QUIET_WAIT)))
        .map_err(|e| format!("연결 설정 실패 · {e}"))?;
    Ok(stream)
}

fn receive(
    mut stream: TcpStream,
    shared: &Mutex<Shared>,
    stop: &AtomicBool,
    ctx: &Context,
) -> io::Result<()> {
    let mut decoder = Decoder::new().map_err(io::Error::other)?;
    let mut splitter = NalSplitter::new();
    let mut assembler = AccessUnitAssembler::new();
    let mut nals = Vec::new();
    // 이번에 한꺼번에 도착한 프레임들. 보통은 0장 또는 1장이다.
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut tally = VideoCounters::default();
    let mut overflows_seen = 0u64;
    let mut chunk = vec![0u8; 64 * 1024];
    let mut last_data = Instant::now();
    // 아직 디코딩하지 않은 데이터를 쥐고 있는지. 그동안만 짧은 간격으로 확인한다.
    let mut pending = false;
    let mut polling = false;
    let mut idle_step = 0;
    let mut flushed_early = false;
    let verbose = std::env::var_os("PILOT_INFO").is_some();

    while !stop.load(Ordering::Relaxed) {
        if polling != pending {
            stream.set_nonblocking(pending)?;
            polling = pending;
        }
        units.clear();
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                let dropped = splitter.dropped_bytes();
                splitter.push(&chunk[..n], &mut nals);
                // 버퍼를 꽉 채워 읽혔다면 운영체제에 더 밀려 있다는 뜻이다. 남기지 않고 지금 다 읽는다.
                // 남겨 두면 그만큼이 화면의 지연 수치에 잡히지 않는 지연이 된다.
                let (mut got, mut drained) = (n, n);
                while got == chunk.len() && drained < DRAIN_LIMIT {
                    if !polling {
                        stream.set_nonblocking(true)?;
                        polling = true;
                    }
                    match stream.read(&mut chunk) {
                        Ok(0) => return Ok(()),
                        Ok(more) => {
                            splitter.push(&chunk[..more], &mut nals);
                            got = more;
                            drained += more;
                        }
                        Err(e) if is_quiet(&e) => break,
                        Err(e) => return Err(e),
                    }
                }
                last_data = Instant::now();
                if flushed_early && splitter.dropped_bytes() > dropped {
                    // 방금 처리한 프레임의 나머지가 뒤늦게 왔다: 너무 일찍 처리했다.
                    idle_step += 1;
                    if verbose {
                        eprintln!("video: 프레임이 조각나 도착함 → 대기 단계 {idle_step}");
                    }
                }
                flushed_early = false;
                pending = idle_step < IDLE_FLUSH_STEPS.len();

                for nal in nals.drain(..) {
                    units.extend(assembler.push_nal(&nal));
                }
                // 다음 프레임의 앞머리가 벌써 보이면 지금 프레임은 다 온 것이다.
                units.extend(assembler.take_if_followed_by(splitter.pending()));
            }
            Err(e) if is_quiet(&e) => {
                let Some(idle) = IDLE_FLUSH_STEPS.get(idle_step).filter(|_| pending) else {
                    continue;
                };
                if last_data.elapsed() < *idle {
                    std::thread::sleep(POLL);
                    continue;
                }
                // 데이터가 끊겼다 = 프레임 하나가 다 왔다고 보고 바로 처리한다.
                pending = false;
                flushed_early = true;
                units.extend(splitter.flush().and_then(|nal| assembler.push_nal(&nal)));
                units.extend(assembler.take());
            }
            Err(e) => return Err(e),
        }

        let batch_started = Instant::now();
        let frame = decode_batch(&mut decoder, &units, last_data, &mut tally);
        if verbose && units.len() > 1 {
            eprintln!(
                "video: 한꺼번에 {}장 도착 → {}장 건너뜀, 처리 {:.1} ms",
                units.len(),
                h264::catch_up_start(&units),
                batch_started.elapsed().as_secs_f32() * 1000.0
            );
        }
        let overflows = splitter.overflows() + assembler.overflows();
        tally.resyncs = overflows - overflows_seen;
        overflows_seen = overflows;

        if frame.is_some() || tally != VideoCounters::default() {
            let mut shared = lock(shared);
            if let Some(frame) = frame {
                // 화면이 앞의 것을 아직 안 가져갔으면 그것은 끝내 보이지 않는다.
                tally.not_shown += shared.latest.replace(frame).is_some() as u64;
                // 지연 0으로 요청하면 egui가 화면을 두 번 그린다. 아주 짧은 지연을 주면 한 번만 그린다.
                ctx.request_repaint_after(Duration::from_nanos(1));
            }
            shared.counters.not_shown += tally.not_shown;
            shared.counters.skipped += tally.skipped;
            shared.counters.resyncs += tally.resyncs;
            shared.counters.peak_batch = shared.counters.peak_batch.max(tally.peak_batch);
            tally = VideoCounters::default();
        }
    }
    Ok(())
}

fn is_quiet(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// 한꺼번에 도착한 프레임들을 처리해 맨 마지막 한 장만 화면용으로 돌려준다.
///
/// 앞의 것들은 화면에 올리지 않는다. 다만 뒤 프레임이 앞 프레임에 기대어 그려지므로
/// 디코딩은 해야 하고(색 변환만 생략), 중간에 기준 화면이 있으면 그 앞은 디코딩도 건너뛴다.
fn decode_batch(
    decoder: &mut Decoder,
    units: &[Vec<u8>],
    received: Instant,
    tally: &mut VideoCounters,
) -> Option<VideoFrame> {
    let (last, earlier) = units.split_last()?;
    let start = h264::catch_up_start(units);
    tally.peak_batch = tally.peak_batch.max(units.len() as u32);
    tally.not_shown += earlier.len() as u64;
    tally.skipped += start as u64;
    for unit in &earlier[start..] {
        let _ = decoder.decode(unit);
    }
    decode(decoder, last, received)
}

/// 프레임 하나를 디코딩해 화면용 RGBA로 바꾼다. 깨진 프레임은 건너뛴다.
fn decode(decoder: &mut Decoder, unit: &[u8], received: Instant) -> Option<VideoFrame> {
    let started = Instant::now();
    let yuv = decoder.decode(unit).ok()??;
    let (width, height) = yuv.dimensions();
    let mut image = ColorImage::new([width, height], Color32::BLACK);
    let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut image.pixels);
    yuv.write_rgba8(bytes);
    Some(VideoFrame {
        image,
        received,
        decode_ms: started.elapsed().as_secs_f32() * 1000.0,
        sent_at_ms: teststamp::read(unit),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn connection_trouble_is_explained() {
        use io::ErrorKind::*;
        assert!(connect_trouble(ConnectionRefused, "").starts_with("거부됨"));
        assert!(connect_trouble(TimedOut, "").starts_with("응답 없음"));
        assert!(connect_trouble(NetworkUnreachable, "").starts_with("그 주소로 갈 수 없음"));
        assert_eq!(connect_trouble(PermissionDenied, "막힘"), "연결 실패 · 막힘");
    }

    #[test]
    fn bad_address_is_reported_without_trying_to_connect() {
        let reason = connect("주소가 아님").unwrap_err();
        assert!(reason.starts_with("주소를 알 수 없음"), "{reason}");
    }

    #[test]
    fn closed_port_gives_a_reason() {
        // 포트를 잡았다가 바로 놓아, 아무도 듣지 않는 포트 번호를 얻는다.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let reason = connect(&format!("127.0.0.1:{port}")).unwrap_err();
        assert!(reason.starts_with("거부됨") || reason.starts_with("응답 없음"), "{reason}");
    }

    /// 기대한 상태가 될 때까지 화면이 하듯이 계속 확인한다.
    fn wait_for<T>(
        receiver: &VideoReceiver,
        mut check: impl FnMut(&VideoUpdate) -> Option<T>,
    ) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(found) = check(&receiver.poll()) {
                return found;
            }
            assert!(Instant::now() < deadline, "5초 안에 기대한 상태가 되지 않음");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn dropped_connection_is_reported_and_then_retried() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let receiver = VideoReceiver::spawn(addr, Context::default());

        // 붙자마자 끊는 카메라.
        drop(listener.accept().unwrap());
        let trouble = wait_for(&receiver, |u| u.trouble.clone().filter(|_| !u.connected));
        assert!(trouble.contains("끊"), "{trouble}");

        // 스스로 다시 붙고, 붙으면 이유 표시는 사라진다.
        let _held = listener.accept().unwrap();
        wait_for(&receiver, |u| (u.connected && u.trouble.is_none()).then_some(()));
    }

    #[test]
    fn data_that_is_not_video_does_not_pile_up() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let receiver = VideoReceiver::spawn(addr, Context::default());
        let (mut stream, _) = listener.accept().unwrap();

        // 시작 코드 하나 뒤로 영상이 아닌 데이터를 한도의 두 배 넘게 보낸다.
        stream.write_all(&[0, 0, 1, 0x65]).unwrap();
        let junk = vec![0xabu8; 256 * 1024];
        for _ in 0..(2 * h264::MAX_NAL_BYTES / junk.len() + 2) {
            stream.write_all(&junk).unwrap();
        }
        // 누적값이므로 한 번 버린 뒤로는 계속 1이어야 한다(다시 쌓이지 않는다).
        let resyncs = wait_for(&receiver, |u| Some(u.counters.resyncs).filter(|n| *n > 0));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(resyncs, 1);
        assert_eq!(receiver.poll().counters.resyncs, 1);
    }
}
