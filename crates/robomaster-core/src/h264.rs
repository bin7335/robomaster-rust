//! H.264 바이트 스트림(Annex B)을 프레임 단위로 자른다. 디코더와 무관한 순수 로직.
//!
//! 로봇은 영상을 TCP로 끊김 없이 이어 보낸다. NAL 하나가 끝났는지는 원래 다음 시작 코드
//! (`00 00 01`)가 와야 알 수 있어서, 그대로 기다리면 화면이 한 프레임(약 33ms) 늦는다.
//! 그래서 데이터가 잠깐 끊기면 지금까지 받은 것을 한 프레임으로 보고 먼저 내보낼 수 있게
//! `flush`를 둔다.

const START_CODE: [u8; 3] = [0, 0, 1];

fn find_start_code(buf: &[u8], from: usize) -> Option<usize> {
    buf.get(from..)?
        .windows(START_CODE.len())
        .position(|w| w == START_CODE)
        .map(|p| p + from)
}

fn trim_trailing_zeros(nal: &mut Vec<u8>) -> usize {
    let kept = nal.iter().rposition(|b| *b != 0).map_or(0, |p| p + 1);
    let removed = nal.len() - kept;
    nal.truncate(kept);
    removed
}

/// 이어 들어오는 바이트를 NAL 단위로 자른다. 내보내는 NAL은 항상 `00 00 01`로 시작한다.
#[derive(Default)]
pub struct NalSplitter {
    buf: Vec<u8>,
    /// `buf`가 시작 코드로 시작하는지
    synced: bool,
    /// `buf`에서 다음 시작 코드를 이미 찾아본 위치
    scanned: usize,
    /// 시작 코드를 찾느라 버린 바이트 수(0은 제외)
    dropped: u64,
}

impl NalSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 새로 받은 바이트를 넣고, 끝이 확인된 NAL을 `out`에 덧붙인다.
    pub fn push(&mut self, data: &[u8], out: &mut Vec<Vec<u8>>) {
        self.buf.extend_from_slice(data);
        loop {
            if !self.synced {
                let found = find_start_code(&self.buf, 0);
                // 시작 코드가 두 번의 수신에 걸쳐 올 수 있으니, 못 찾았으면 끝의 2바이트는 남긴다.
                let cut = found.unwrap_or(self.buf.len().saturating_sub(2));
                self.dropped += self.buf.drain(..cut).filter(|b| *b != 0).count() as u64;
                if found.is_none() {
                    return;
                }
                self.synced = true;
                self.scanned = START_CODE.len();
            }
            let from = self.scanned.saturating_sub(2).max(START_CODE.len());
            match find_start_code(&self.buf, from) {
                Some(next) => {
                    let mut nal: Vec<u8> = self.buf.drain(..next).collect();
                    // 4바이트 시작 코드(00 00 00 01)의 맨 앞 0은 앞 NAL의 일부가 아니다.
                    trim_trailing_zeros(&mut nal);
                    if nal.len() > START_CODE.len() {
                        out.push(nal);
                    }
                    self.scanned = START_CODE.len();
                }
                None => {
                    self.scanned = self.buf.len();
                    return;
                }
            }
        }
    }

    /// 아직 끝이 확인되지 않은 마지막 NAL의 지금까지 받은 부분.
    /// 앞머리만 봐도 새 프레임의 시작인지 알 수 있어, 직전 프레임을 기다리지 않고 내보낼 때 쓴다.
    pub fn pending(&self) -> &[u8] {
        if self.synced {
            &self.buf
        } else {
            &[]
        }
    }

    /// 시작 코드를 찾느라 버린 바이트 수. `flush` 뒤에 이 값이 늘었다면 덜 받은 NAL을
    /// 너무 일찍 내보냈다는 뜻이다.
    pub fn dropped_bytes(&self) -> u64 {
        self.dropped
    }

    /// 데이터가 끊겼을 때 호출한다. 받고 있던 마지막 NAL을 완성된 것으로 보고 내보낸다.
    /// 실제로는 덜 받은 상태였다면 뒤이어 오는 나머지는 다음 시작 코드까지 버려진다.
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        if !self.synced || self.buf.len() <= START_CODE.len() {
            return None;
        }
        let mut nal = std::mem::take(&mut self.buf);
        let zeros = trim_trailing_zeros(&mut nal);
        // 끝의 0은 다음 시작 코드의 앞부분일 수 있으니 남겨 둔다.
        self.buf.resize(zeros.min(2), 0);
        self.synced = false;
        self.scanned = 0;
        (nal.len() > START_CODE.len()).then_some(nal)
    }
}

fn nal_type(nal: &[u8]) -> Option<u8> {
    nal.get(START_CODE.len()).map(|b| b & 0x1f)
}

/// NAL을 프레임(access unit) 하나 분량으로 묶는다.
#[derive(Default)]
pub struct AccessUnitAssembler {
    unit: Vec<u8>,
    /// 묶는 중인 프레임에 그림 데이터(슬라이스)가 들어 있는지
    has_picture: bool,
}

impl AccessUnitAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// NAL 하나를 넣는다. 이 NAL이 새 프레임의 시작이면 직전 프레임을 돌려준다.
    pub fn push_nal(&mut self, nal: &[u8]) -> Option<Vec<u8>> {
        let kind = nal_type(nal)?;
        let finished = self.take_if_followed_by(nal);
        self.unit.extend_from_slice(nal);
        self.has_picture |= (1..=5).contains(&kind);
        finished
    }

    /// 다음에 올 NAL의 앞머리만 보고, 그것이 새 프레임의 시작이면 직전 프레임을 돌려준다.
    /// 다음 NAL이 다 도착하기를 기다리지 않아도 된다.
    pub fn take_if_followed_by(&mut self, next_nal_head: &[u8]) -> Option<Vec<u8>> {
        let starts_frame = match nal_type(next_nal_head)? {
            // 슬라이스 헤더의 first_mb_in_slice가 0이면(첫 비트가 1) 프레임의 첫 조각이다.
            1 | 5 => next_nal_head.get(START_CODE.len() + 1)? & 0x80 != 0,
            // SEI, SPS, PPS, AUD 등은 그림 뒤에 오면 다음 프레임에 속한다.
            6..=9 | 14..=18 => true,
            _ => false,
        };
        if starts_frame {
            self.take()
        } else {
            None
        }
    }

    /// 그림이 들어 있으면 지금까지 묶은 프레임을 돌려준다(데이터가 끊겼을 때).
    pub fn take(&mut self) -> Option<Vec<u8>> {
        if !self.has_picture {
            return None;
        }
        self.has_picture = false;
        Some(std::mem::take(&mut self.unit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0, 0, 0, 1, 0x67, 0x42, 0x10];
    const PPS: &[u8] = &[0, 0, 0, 1, 0x68, 0xce];
    const IDR: &[u8] = &[0, 0, 1, 0x65, 0x88, 0x84, 0x21];
    /// 첫 조각이 아닌 슬라이스(first_mb_in_slice != 0)
    const SLICE_REST: &[u8] = &[0, 0, 1, 0x41, 0x30, 0x11];
    const P_FRAME: &[u8] = &[0, 0, 1, 0x41, 0x9a, 0x22, 0x33];

    fn split_in_chunks(stream: &[u8], chunk: usize) -> Vec<Vec<u8>> {
        let mut splitter = NalSplitter::new();
        let mut out = Vec::new();
        for part in stream.chunks(chunk) {
            splitter.push(part, &mut out);
        }
        out.extend(splitter.flush());
        out
    }

    fn stream() -> Vec<u8> {
        [SPS, PPS, IDR, P_FRAME].concat()
    }

    #[test]
    fn splits_the_same_way_for_any_chunk_size() {
        let expected: Vec<Vec<u8>> = vec![
            vec![0, 0, 1, 0x67, 0x42, 0x10],
            vec![0, 0, 1, 0x68, 0xce],
            IDR.to_vec(),
            P_FRAME.to_vec(),
        ];
        for chunk in 1..=stream().len() {
            assert_eq!(split_in_chunks(&stream(), chunk), expected, "chunk = {chunk}");
        }
    }

    #[test]
    fn last_nal_waits_for_the_next_start_code_or_flush() {
        let mut splitter = NalSplitter::new();
        let mut out = Vec::new();
        splitter.push(IDR, &mut out);
        assert!(out.is_empty());
        assert_eq!(splitter.flush(), Some(IDR.to_vec()));
        assert_eq!(splitter.flush(), None);
    }

    #[test]
    fn skips_garbage_before_the_first_start_code() {
        let data = [&[9u8, 9, 9, 0, 9][..], IDR, P_FRAME].concat();
        assert_eq!(split_in_chunks(&data, 3), vec![IDR.to_vec(), P_FRAME.to_vec()]);
    }

    #[test]
    fn rest_of_a_nal_flushed_too_early_is_dropped() {
        let mut splitter = NalSplitter::new();
        let mut out = Vec::new();
        splitter.push(&IDR[..5], &mut out);
        assert!(splitter.flush().is_some());
        // 잘린 NAL의 나머지가 뒤늦게 오면 버리고, 다음 NAL부터 다시 맞춘다.
        splitter.push(&IDR[5..], &mut out);
        splitter.push(P_FRAME, &mut out);
        assert!(out.is_empty());
        assert_eq!(splitter.flush(), Some(P_FRAME.to_vec()));
    }

    #[test]
    fn early_flush_is_noticed_by_dropped_bytes() {
        let mut splitter = NalSplitter::new();
        let mut out = Vec::new();
        // 제때 내보낸 경우: 버린 것이 없다.
        splitter.push(&[SPS, PPS, IDR].concat(), &mut out);
        splitter.flush();
        splitter.push(P_FRAME, &mut out);
        assert_eq!(splitter.dropped_bytes(), 0);
        // 덜 받고 내보낸 경우: 나머지가 버려진 만큼 늘어난다.
        splitter.push(&IDR[..5], &mut out);
        splitter.flush();
        splitter.push(&IDR[5..], &mut out);
        splitter.push(P_FRAME, &mut out);
        assert_eq!(splitter.dropped_bytes(), 2);
    }

    #[test]
    fn previous_frame_is_released_by_the_head_of_the_next() {
        let mut splitter = NalSplitter::new();
        let mut assembler = AccessUnitAssembler::new();
        let mut out = Vec::new();
        splitter.push(IDR, &mut out);
        assert!(out.is_empty());
        // 다음 프레임의 앞머리(시작 코드 + 2바이트)만 도착해도 앞 프레임을 내보낼 수 있다.
        splitter.push(&P_FRAME[..5], &mut out);
        assert_eq!(out, vec![IDR.to_vec()]);
        assert!(assembler.push_nal(&out[0]).is_none());
        assert_eq!(assembler.take_if_followed_by(splitter.pending()), Some(IDR.to_vec()));
        // 같은 프레임의 나머지 조각이 뒤따르는 경우에는 내보내지 않는다.
        assert!(assembler.push_nal(P_FRAME).is_none());
        assert!(assembler.take_if_followed_by(&SLICE_REST[..5]).is_none());
        // 앞머리가 아직 덜 온 경우에도 내보내지 않는다.
        assert!(assembler.take_if_followed_by(&P_FRAME[..4]).is_none());
    }

    #[test]
    fn start_code_split_by_a_flush_is_still_found() {
        let mut splitter = NalSplitter::new();
        let mut out = Vec::new();
        splitter.push(&[IDR, &[0, 0]].concat(), &mut out);
        assert_eq!(splitter.flush(), Some(IDR.to_vec()));
        splitter.push(&P_FRAME[2..], &mut out);
        assert_eq!(splitter.flush(), Some(P_FRAME.to_vec()));
    }

    fn assemble(nals: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut assembler = AccessUnitAssembler::new();
        let mut frames = Vec::new();
        for nal in nals {
            // 분리기가 내보내는 형태(3바이트 시작 코드)로 맞춘다.
            let nal: Vec<u8> = split_in_chunks(nal, 64).remove(0);
            frames.extend(assembler.push_nal(&nal));
        }
        frames.extend(assembler.take());
        frames
    }

    #[test]
    fn parameter_sets_travel_with_the_following_picture() {
        let frames = assemble(&[SPS, PPS, IDR, P_FRAME]);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], [&SPS[1..], &PPS[1..], IDR].concat());
        assert_eq!(frames[1], P_FRAME.to_vec());
    }

    #[test]
    fn slices_of_one_picture_stay_together() {
        let frames = assemble(&[IDR, SLICE_REST, P_FRAME, SLICE_REST]);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0], [IDR, SLICE_REST].concat());
        assert_eq!(frames[1], [P_FRAME, SLICE_REST].concat());
    }

    #[test]
    fn nothing_to_take_without_a_picture() {
        let mut assembler = AccessUnitAssembler::new();
        assert!(assembler.push_nal(&SPS[1..]).is_none());
        assert!(assembler.take().is_none());
        // 그림이 오면 앞서 받은 설정 정보와 함께 나온다.
        assert!(assembler.push_nal(IDR).is_none());
        assert_eq!(assembler.take(), Some([&SPS[1..], IDR].concat()));
    }
}
