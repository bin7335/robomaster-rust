//! 로봇 영상 수신. 별도 스레드에서 TCP로 H.264를 받아 디코딩하고, 가장 최근 화면 한 장만 넘긴다.
//!
//! 화면을 쌓아 두지 않는다(대기열 없음). 처리가 밀리면 옛 화면을 버리므로 지연이 늘지 않는다.
//! 연결이 끊기면 스스로 다시 붙는다.

use eframe::egui::{Color32, ColorImage, Context};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use robomaster_core::h264::{AccessUnitAssembler, NalSplitter};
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

pub struct VideoFrame {
    pub image: ColorImage,
    /// 이 화면의 마지막 데이터를 받은 시각
    pub received: Instant,
    pub decode_ms: f32,
    /// 시험용 영상에만 들어 있는 "보낸 시각" 표식
    pub sent_at_ms: Option<u64>,
}

#[derive(Default)]
struct Shared {
    latest: Option<VideoFrame>,
    connected: bool,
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

    /// 아직 가져가지 않은 가장 최근 화면.
    pub fn take_frame(&self) -> Option<VideoFrame> {
        lock(&self.shared).latest.take()
    }

    pub fn connected(&self) -> bool {
        lock(&self.shared).connected
    }
}

impl Drop for VideoReceiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run(addr: &str, shared: &Mutex<Shared>, stop: &AtomicBool, ctx: &Context) {
    while !stop.load(Ordering::Relaxed) {
        if let Ok(stream) = connect(addr) {
            lock(shared).connected = true;
            ctx.request_repaint();
            // 끊긴 이유가 무엇이든 할 일은 같다: 다시 붙는다.
            let _ = receive(stream, shared, stop, ctx);
            lock(shared).connected = false;
            ctx.request_repaint();
        }
        std::thread::sleep(RETRY_DELAY);
    }
}

fn connect(addr: &str) -> io::Result<TcpStream> {
    let target = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "주소를 찾을 수 없음"))?;
    let stream = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(QUIET_WAIT))?;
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
    let mut chunk = vec![0u8; 64 * 1024];
    let mut last_data = Instant::now();
    // 아직 디코딩하지 않은 데이터를 쥐고 있는지. 그동안만 짧은 간격으로 확인한다.
    let mut pending = false;
    let mut polling = false;
    let mut idle_step = 0;
    let mut flushed_early = false;

    while !stop.load(Ordering::Relaxed) {
        if polling != pending {
            stream.set_nonblocking(pending)?;
            polling = pending;
        }
        let frame = match stream.read(&mut chunk) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                last_data = Instant::now();
                let dropped = splitter.dropped_bytes();
                splitter.push(&chunk[..n], &mut nals);
                if flushed_early && splitter.dropped_bytes() > dropped {
                    // 방금 처리한 프레임의 나머지가 뒤늦게 왔다: 너무 일찍 처리했다.
                    idle_step += 1;
                    if std::env::var_os("PILOT_INFO").is_some() {
                        eprintln!("video: 프레임이 조각나 도착함 → 대기 단계 {idle_step}");
                    }
                }
                flushed_early = false;
                pending = idle_step < IDLE_FLUSH_STEPS.len();

                let mut newest = None;
                for nal in nals.drain(..) {
                    if let Some(unit) = assembler.push_nal(&nal) {
                        newest = decode(&mut decoder, &unit, last_data).or(newest);
                    }
                }
                // 다음 프레임의 앞머리가 벌써 보이면 지금 프레임은 다 온 것이다.
                if let Some(unit) = assembler.take_if_followed_by(splitter.pending()) {
                    newest = decode(&mut decoder, &unit, last_data).or(newest);
                }
                newest
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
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
                let before = splitter
                    .flush()
                    .and_then(|nal| assembler.push_nal(&nal))
                    .and_then(|unit| decode(&mut decoder, &unit, last_data));
                let current = assembler
                    .take()
                    .and_then(|unit| decode(&mut decoder, &unit, last_data));
                current.or(before)
            }
            Err(e) => return Err(e),
        };
        if let Some(frame) = frame {
            lock(shared).latest = Some(frame);
            // 지연 0으로 요청하면 egui가 화면을 두 번 그린다. 아주 짧은 지연을 주면 한 번만 그린다.
            ctx.request_repaint_after(Duration::from_nanos(1));
        }
    }
    Ok(())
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
