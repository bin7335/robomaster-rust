//! 받아 둔 H.264 파일(.h264, Annex B)을 디코딩해 프레임당 걸리는 시간을 잰다.
//! 앱의 영상 경로와 같은 순서(프레임 분리 → 디코딩 → RGBA 변환)로 처리한다.
//!
//! 사용법: cargo run --release -p robomaster-pilot --example decode_bench -- <파일.h264>

use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use robomaster_core::h264::{AccessUnitAssembler, NalSplitter};
use std::time::{Duration, Instant};

fn main() {
    let path = std::env::args().nth(1).expect("파일 경로가 필요합니다");
    let data = std::fs::read(&path).expect("파일을 읽을 수 없습니다");

    let mut splitter = NalSplitter::new();
    let mut assembler = AccessUnitAssembler::new();
    let mut nals = Vec::new();
    splitter.push(&data, &mut nals);
    nals.extend(splitter.flush());
    let mut units: Vec<Vec<u8>> = nals.iter().filter_map(|nal| assembler.push_nal(nal)).collect();
    units.extend(assembler.take());

    let mut decoder = Decoder::new().expect("디코더를 만들 수 없습니다");
    let mut rgba = Vec::new();
    let (mut decode, mut convert) = (Duration::ZERO, Duration::ZERO);
    let (mut frames, mut errors, mut size) = (0u32, 0u32, (0, 0));
    for unit in &units {
        let started = Instant::now();
        match decoder.decode(unit) {
            Ok(Some(yuv)) => {
                let decoded = Instant::now();
                size = yuv.dimensions();
                rgba.resize(size.0 * size.1 * 4, 0u8);
                yuv.write_rgba8(&mut rgba);
                decode += decoded - started;
                convert += decoded.elapsed();
                frames += 1;
            }
            Ok(None) => {}
            Err(_) => errors += 1,
        }
    }
    let per = |d: Duration| d.as_secs_f32() * 1000.0 / frames.max(1) as f32;
    println!(
        "{}×{} · {} 프레임 · {:.1} Mbps(30fps 기준) · 오류 {}",
        size.0,
        size.1,
        frames,
        data.len() as f32 * 8.0 * 30.0 / frames.max(1) as f32 / 1e6,
        errors
    );
    println!("프레임당 디코딩 {:.2} ms + 색 변환 {:.2} ms", per(decode), per(convert));
}
