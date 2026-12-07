//! 가짜 로봇 카메라. 로봇 없이 조작 앱의 영상 경로를 시험할 때 쓴다.
//!
//! 로봇과 같은 방식으로 TCP 40921에서 H.264(Annex B) 30fps를 보낸다.
//! 실제 로봇은 압축을 로봇 안에서 하므로, 여기서도 PC에 부담을 주지 않도록 시작할 때
//! 2초 분량을 미리 압축해 두고 반복해서 보낸다. 프레임마다 지연 측정용 "찍은 시각"이 붙는다.
//!
//! 사용법: robomaster-fakecam [--port 40921] [--once] [--replay <파일.h264>] [--image <파일.ppm>] [--hiccup <ms>]
//!   --once    시청자 한 명이 끊으면 종료한다(조작 앱이 직접 띄울 때 사용).
//!   --replay  시험용 무늬 대신 받아 둔 H.264 파일을 반복해서 보낸다.
//!   --image   시험용 무늬 대신 정지 사진(1280×720 이진 PPM)을 영상처럼 보낸다. 화면 사진 찍기용.
//!   --hiccup  약 5.7초마다 이 시간만큼 멈췄다가 밀린 프레임을 한꺼번에 보낸다(무선 끊김 흉내).

use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, IntraFramePeriod,
};
use openh264::formats::{RgbSliceU8, YUVBuffer};
use openh264::OpenH264API;
use robomaster_core::h264::{AccessUnitAssembler, NalSplitter};
use robomaster_core::teststamp;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

const WIDTH: usize = 1280;
const HEIGHT: usize = 720;
const FPS: u32 = 30;
/// 반복 재생할 길이. 움직임이 이 주기로 정확히 되풀이되어 이음매가 보이지 않는다.
const LOOP_FRAMES: u32 = FPS * 2;
const DEFAULT_PORT: u16 = 40921;
/// 끊김 흉내를 내는 간격(프레임 수). 반복 길이의 배수가 아니라서, 밀린 묶음 속에서
/// 기준 화면(IDR)이 놓이는 자리가 매번 달라진다.
const HICCUP_EVERY: u64 = FPS as u64 * 5 + 20;

fn main() {
    let mut port = DEFAULT_PORT;
    let mut once = false;
    let mut replay = None;
    let mut image = None;
    let mut hiccup = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT),
            "--once" => once = true,
            "--replay" => replay = args.next(),
            "--image" => image = args.next(),
            "--hiccup" => {
                hiccup = args.next().and_then(|ms| ms.parse().ok()).map(Duration::from_millis)
            }
            other => eprintln!("알 수 없는 인자: {other}"),
        }
    }

    // 이 PC 안에서만 받는다. 바깥으로 열지 않으므로 방화벽 허용 창도 뜨지 않는다.
    let listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
        Ok(listener) => listener,
        Err(e) => fail(&format!("포트 {port}를 열 수 없습니다: {e}")),
    };

    let prepared = Instant::now();
    let frames = match (&replay, &image) {
        (Some(path), _) => load_frames(path),
        (None, Some(path)) => load_ppm(path).and_then(|rgb| encode_frames(|buf, _| buf.copy_from_slice(&rgb))),
        (None, None) => {
            let scene = Scene::new();
            encode_frames(|buf, frame_no| scene.render(buf, frame_no))
        }
    }
    .unwrap_or_else(|e| fail(&e));
    let bytes: usize = frames.iter().map(Vec::len).sum();
    println!(
        "가짜 카메라 대기 중: 127.0.0.1:{port} · {} 프레임 반복 · {:.1} Mbps · 준비 {:.1}초",
        frames.len(),
        bytes as f32 * 8.0 * FPS as f32 / frames.len() as f32 / 1e6,
        prepared.elapsed().as_secs_f32()
    );

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                println!("시청자 연결 종료 ({} 프레임 전송)", serve(stream, &frames, hiccup))
            }
            Err(e) => eprintln!("연결 실패: {e}"),
        }
        if once {
            break;
        }
    }
}

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}

/// 프레임을 30fps 간격으로 끝없이 보낸다. 보낸 프레임 수를 돌려준다.
///
/// `hiccup`이 있으면 주기적으로 그만큼 멈춘다. 멈춘 뒤에는 밀린 프레임이 쉬지 않고 나간다.
fn serve(mut stream: TcpStream, frames: &[Vec<u8>], hiccup: Option<Duration>) -> u64 {
    let _ = stream.set_nodelay(true);
    let frame_time = Duration::from_secs_f64(1.0 / FPS as f64);
    let started = Instant::now();
    let started_ms = teststamp::now_millis();
    let mut packet = Vec::new();
    let mut sent: u64 = 0;
    for frame in frames.iter().cycle() {
        packet.clear();
        // 표식은 보낸 시각이 아니라 찍은 시각이다. 늦게 나가도 찍은 시각은 그대로여서,
        // 밀린 만큼이 받는 쪽 화면의 지연 수치에 그대로 드러난다.
        let captured_ms = started_ms + sent * 1000 / FPS as u64;
        packet.extend_from_slice(&teststamp::nal(captured_ms));
        packet.extend_from_slice(frame);
        if stream.write_all(&packet).is_err() {
            break;
        }
        sent += 1;
        if let Some(pause) = hiccup.filter(|_| sent.is_multiple_of(HICCUP_EVERY)) {
            std::thread::sleep(pause);
        }
        let due = started + frame_time.mul_f64(sent as f64);
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
    }
    sent
}

/// 받아 둔 H.264 파일을 프레임 단위로 자른다.
fn load_frames(path: &str) -> Result<Vec<Vec<u8>>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let mut splitter = NalSplitter::new();
    let mut assembler = AccessUnitAssembler::new();
    let mut nals = Vec::new();
    splitter.push(&data, &mut nals);
    nals.extend(splitter.flush());
    let mut frames: Vec<Vec<u8>> = nals.iter().filter_map(|nal| assembler.push_nal(nal)).collect();
    frames.extend(assembler.take());
    if frames.is_empty() {
        return Err(format!("{path}: H.264 프레임을 찾지 못했습니다"));
    }
    Ok(frames)
}

/// 1280×720 이진 PPM(P6, 최대값 255)을 RGB 바이트로 읽는다.
fn load_ppm(path: &str) -> Result<Vec<u8>, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    // 머리글: "P6" 너비 높이 최대값, 공백으로 구분, 마지막 공백 한 글자 뒤부터 픽셀.
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 && at < data.len() {
        while at < data.len() && data[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while at < data.len() && !data[at].is_ascii_whitespace() {
            at += 1;
        }
        fields.push(String::from_utf8_lossy(&data[start..at]).into_owned());
    }
    let expected = ["P6".to_string(), WIDTH.to_string(), HEIGHT.to_string(), "255".to_string()];
    if fields != expected {
        return Err(format!("{path}: {WIDTH}×{HEIGHT} 이진 PPM(P6, 255)이 아닙니다: {fields:?}"));
    }
    let pixels = data.get(at + 1..).unwrap_or_default();
    if pixels.len() != WIDTH * HEIGHT * 3 {
        return Err(format!("{path}: 픽셀 데이터 크기가 맞지 않습니다 ({}바이트)", pixels.len()));
    }
    Ok(pixels.to_vec())
}

/// 그림 2초 분량을 미리 압축한다. 첫 프레임이 완전한 화면(IDR)이라 반복해도 깨지지 않는다.
fn encode_frames(mut draw: impl FnMut(&mut [u8], u32)) -> Result<Vec<Vec<u8>>, String> {
    let config = EncoderConfig::new()
        .bitrate(BitRate::from_bps(4_000_000))
        .max_frame_rate(FrameRate::from_hz(FPS as f32))
        .skip_frames(false)
        .complexity(Complexity::Low)
        .intra_frame_period(IntraFramePeriod::from_num_frames(LOOP_FRAMES));
    let mut encoder =
        Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| e.to_string())?;

    let mut rgb = vec![0u8; WIDTH * HEIGHT * 3];
    let mut yuv = YUVBuffer::new(WIDTH, HEIGHT);
    let mut frames = Vec::with_capacity(LOOP_FRAMES as usize);
    for frame_no in 0..LOOP_FRAMES {
        draw(&mut rgb, frame_no);
        yuv.read_rgb8(RgbSliceU8::new(&rgb, (WIDTH, HEIGHT)));
        let bits = encoder.encode(&yuv).map_err(|e| e.to_string())?;
        frames.push(bits.to_vec());
    }
    Ok(frames)
}

// ───────────────────────── 시험용 무늬 ─────────────────────────

type Rgb = [u8; 3];

fn fill(buf: &mut [u8], x: i32, y: i32, w: i32, h: i32, color: Rgb) {
    let x0 = x.clamp(0, WIDTH as i32) as usize;
    let x1 = (x + w).clamp(0, WIDTH as i32) as usize;
    let y0 = y.clamp(0, HEIGHT as i32) as usize;
    let y1 = (y + h).clamp(0, HEIGHT as i32) as usize;
    for row in y0..y1 {
        for px in buf[(row * WIDTH + x0) * 3..(row * WIDTH + x1) * 3].chunks_exact_mut(3) {
            px.copy_from_slice(&color);
        }
    }
}

/// 7세그먼트 숫자. 글꼴 없이 프레임 번호를 그린다.
fn digit(buf: &mut [u8], x: i32, y: i32, value: u8, color: Rgb) {
    const W: i32 = 44;
    const H: i32 = 80;
    const T: i32 = 10;
    // 켜지는 선: 위, 오른쪽 위, 오른쪽 아래, 아래, 왼쪽 아래, 왼쪽 위, 가운데
    const SEGMENTS: [u8; 10] = [
        0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111,
        0b1111111, 0b1101111,
    ];
    let on = SEGMENTS[(value % 10) as usize];
    let half = (H - T) / 2;
    let bars = [
        (0, 0, W, T),
        (W - T, 0, T, half + T),
        (W - T, half, T, half + T),
        (0, H - T, W, T),
        (0, half, T, half + T),
        (0, 0, T, half + T),
        (0, half, W, T),
    ];
    for (i, (dx, dy, w, h)) in bars.iter().enumerate() {
        if on & (1 << i) != 0 {
            fill(buf, x + dx, y + dy, *w, *h, color);
        }
    }
}

struct Scene {
    background: Vec<u8>,
}

impl Scene {
    fn new() -> Self {
        let mut background = vec![0u8; WIDTH * HEIGHT * 3];
        for y in 0..HEIGHT {
            let t = y as f32 / HEIGHT as f32;
            let base = [20.0 + 34.0 * t, 30.0 + 44.0 * t, 46.0 + 52.0 * t];
            for x in 0..WIDTH {
                let line = x % 80 == 0 || y % 80 == 0;
                let px = &mut background[(y * WIDTH + x) * 3..][..3];
                for (c, value) in px.iter_mut().zip(base) {
                    *c = (value + if line { 26.0 } else { 0.0 }) as u8;
                }
            }
        }
        // 아래쪽 색 막대: 색이 뒤바뀌거나 뭉개지는지 눈으로 확인한다.
        const BARS: [Rgb; 8] = [
            [235, 235, 235],
            [235, 220, 60],
            [60, 220, 220],
            [70, 210, 90],
            [215, 80, 215],
            [220, 70, 70],
            [70, 90, 220],
            [20, 20, 20],
        ];
        let bar_w = (WIDTH / BARS.len()) as i32;
        for (i, color) in BARS.iter().enumerate() {
            fill(&mut background, i as i32 * bar_w, HEIGHT as i32 - 150, bar_w, 40, *color);
        }
        Self { background }
    }

    fn render(&self, buf: &mut [u8], frame_no: u32) {
        buf.copy_from_slice(&self.background);
        // 0에서 1까지 한 바퀴. 모든 움직임이 이 값으로만 정해져 반복해도 튀지 않는다.
        let phase = frame_no as f32 / LOOP_FRAMES as f32;
        let turn = phase * std::f32::consts::TAU;

        // 화면을 가로지르는 세로 막대: 끊김이 있으면 움직임이 튄다.
        let sweep = (phase * WIDTH as f32) as i32;
        fill(buf, sweep - 4, 0, 8, HEIGHT as i32, [245, 245, 245]);

        // 부드럽게 도는 사각형
        let cx = WIDTH as f32 / 2.0 + turn.sin() * 430.0;
        let cy = HEIGHT as f32 / 2.0 - 60.0 + (turn * 2.0).cos() * 170.0;
        fill(buf, cx as i32 - 45, cy as i32 - 45, 90, 90, [245, 184, 61]);
        fill(buf, cx as i32 - 33, cy as i32 - 33, 66, 66, [26, 31, 39]);

        // 프레임 번호(왼쪽 가운데)
        digit(buf, 70, 180, (frame_no / 10) as u8, [61, 219, 217]);
        digit(buf, 128, 180, (frame_no % 10) as u8, [61, 219, 217]);

        // 카메라 잡음. 없으면 화면이 너무 단순해 데이터량과 디코딩 부하가 실제보다 훨씬 작게 나온다.
        let mut seed = frame_no.wrapping_mul(2_654_435_761).wrapping_add(1);
        for px in buf.chunks_exact_mut(3) {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = (seed >> 29) as i16 - 4;
            for c in px {
                *c = (*c as i16 + noise).clamp(0, 255) as u8;
            }
        }
    }
}
