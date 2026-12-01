//! 지연 실측용 표식. 가짜 카메라가 프레임마다 "보낸 시각"을 H.264 부가정보(SEI)로 끼워 보내고,
//! 조작 앱이 그것을 읽어 보낸 뒤 화면에 오르기까지 걸린 시간을 잰다.
//! 디코더는 이 부가정보를 무시하므로 화면에는 영향이 없다.
//! 실제 로봇 영상에는 이 표식이 없으므로 읽기는 `None`을 돌려준다.

use std::time::{SystemTime, UNIX_EPOCH};

/// 시작 코드 + SEI(6) + user_data_unregistered(5) + 길이(32) + 이 표식만의 식별값 16바이트.
/// 뒤에 시각을 16진수 글자 16개로 붙인다. 0이 들어가지 않아 시작 코드와 혼동될 일이 없다.
const HEADER: [u8; 22] = [
    0, 0, 1, 0x06, 0x05, 32, b'r', b'm', b'-', b'p', b'i', b'l', b'o', b't', b'-', b's', b'e',
    b'n', b't', b'-', b'a', b't',
];
const HEX_LEN: usize = 16;
/// 표식은 프레임 맨 앞에 붙는다. 이 범위 안에서만 찾는다.
const SEARCH_LEN: usize = 256;

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 프레임 앞에 붙여 보낼 표식 NAL.
pub fn nal(millis: u64) -> Vec<u8> {
    let mut out = HEADER.to_vec();
    out.extend_from_slice(format!("{millis:016x}").as_bytes());
    out.push(0x80);
    out
}

/// 프레임 데이터에 표식이 있으면 보낸 시각(밀리초)을 돌려준다.
pub fn read(frame: &[u8]) -> Option<u64> {
    let head = &frame[..frame.len().min(SEARCH_LEN)];
    let at = head.windows(HEADER.len()).position(|w| w == HEADER)? + HEADER.len();
    let hex = std::str::from_utf8(head.get(at..at + HEX_LEN)?).ok()?;
    u64::from_str_radix(hex, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::h264::{AccessUnitAssembler, NalSplitter};

    const PICTURE: &[u8] = &[0, 0, 1, 0x65, 0x88, 0x84, 0x21];

    #[test]
    fn time_reads_back_from_a_frame() {
        let frame = [nal(1_796_000_123_456), PICTURE.to_vec()].concat();
        assert_eq!(read(&frame), Some(1_796_000_123_456));
        assert_eq!(read(&[nal(0), PICTURE.to_vec()].concat()), Some(0));
    }

    #[test]
    fn frame_without_stamp_reads_nothing() {
        assert_eq!(read(PICTURE), None);
        assert_eq!(read(&[]), None);
        // 표식이 중간에 잘린 경우
        assert_eq!(read(&nal(5)[..30]), None);
    }

    #[test]
    fn stamp_never_looks_like_a_start_code() {
        let stamp = nal(u64::MAX / 3);
        assert!(!stamp[3..].windows(2).any(|w| w == [0, 0]));
    }

    #[test]
    fn stamp_stays_attached_to_its_picture_through_the_stream() {
        let stream = [nal(111), PICTURE.to_vec(), nal(222), PICTURE.to_vec()].concat();
        let mut splitter = NalSplitter::new();
        let mut assembler = AccessUnitAssembler::new();
        let mut nals = Vec::new();
        splitter.push(&stream, &mut nals);
        nals.extend(splitter.flush());
        let mut frames: Vec<Vec<u8>> = nals.iter().filter_map(|n| assembler.push_nal(n)).collect();
        frames.extend(assembler.take());
        assert_eq!(frames.iter().map(|f| read(f)).collect::<Vec<_>>(), vec![Some(111), Some(222)]);
    }
}
