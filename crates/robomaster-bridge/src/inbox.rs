//! DLL이 보낸 신호를 받아 두는 곳. DLL을 부르지 않는 순수 로직이다.
//!
//! 지키는 규칙:
//! - 어떤 칸도 끝없이 늘지 않는다. 꽉 차면 **옛것부터** 버리고, 버린 수를 센다.
//! - "최신 값만 있으면 되는 신호"로 지정한 번호는, 아직 읽지 않은 값이 있으면 그 자리에 덮어쓴다.
//!   지정하지 않은 신호는 절대 합치지 않는다(피격·발사처럼 한 번 한 번이 의미 있는 신호가 있다).
//! - 영상은 따로 "최신 한 장" 칸에 둔다. 영상이 밀려도 다른 신호를 밀어내지 않는다.
//! - 기록(로그)도 따로 둔다. 기록이 쏟아져도 응답·상태 신호를 밀어내지 않는다.

use crate::proto::{EventCode, EventType};
use std::collections::VecDeque;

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
    /// DLL이 콜백을 부른 순서(0부터). 기록과 신호를 따로 읽어도 순서를 맞출 수 있다.
    pub seq: u64,
    pub code: EventCode,
    pub tag: u64,
    /// DLL이 알려 준 길이 그대로(글자열에서는 의미가 확인되지 않았다).
    pub length: i32,
    pub payload: Payload,
}

/// 콜백 동안만 유효한 데이터를 가리키는 값. 보관할 때만 복사한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Incoming<'a> {
    None,
    /// 글자열의 바이트(끝의 0 제외)
    Text(&'a [u8]),
    Number(i64),
    Bytes(&'a [u8]),
}

impl Incoming<'_> {
    fn to_payload(self) -> Payload {
        match self {
            Incoming::None => Payload::None,
            Incoming::Text(bytes) => Payload::Text(String::from_utf8_lossy(bytes).into_owned()),
            Incoming::Number(n) => Payload::Number(n),
            Incoming::Bytes(bytes) => Payload::Bytes(bytes.to_vec()),
        }
    }

    /// 이미 있는 값에 덮어쓴다. 같은 종류면 잡아 둔 메모리를 다시 쓴다.
    fn write_into(self, payload: &mut Payload) {
        match (self, payload) {
            (Incoming::Bytes(bytes), Payload::Bytes(kept)) => {
                kept.clear();
                kept.extend_from_slice(bytes);
            }
            (Incoming::Text(bytes), Payload::Text(kept)) => {
                kept.clear();
                kept.push_str(&String::from_utf8_lossy(bytes));
            }
            (incoming, payload) => *payload = incoming.to_payload(),
        }
    }
}

/// 신호가 들어갈 칸.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// 응답·상태·연결 신호. 순서대로 읽는다.
    Events,
    /// SDK 기록(200)
    Logs,
    /// 영상(306). 최신 한 장만 둔다.
    Video,
    /// 음성(305). 조종에 쓰지 않으므로 복사하지 않고 수만 센다.
    Ignored,
}

pub fn lane(code: EventCode) -> Lane {
    match code.kind() {
        Some(EventType::VideoDataRecv) => Lane::Video,
        Some(EventType::AudioDataRecv) => Lane::Ignored,
        Some(EventType::PrintLog) => Lane::Logs,
        _ => Lane::Events,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueueStats {
    /// 지금 읽기를 기다리는 수
    pub waiting: usize,
    /// 가장 많이 쌓였던 수
    pub peak_waiting: usize,
    /// 읽기 전에 더 새 값으로 덮어쓴 수(최신 값만 두기로 한 신호)
    pub replaced: u64,
    /// 꽉 차서 버린 옛 신호 수
    pub dropped_oldest: u64,
}

/// 한도가 있는 대기줄.
pub struct Inbox {
    queue: VecDeque<BridgeEvent>,
    /// 대기줄 맨 앞 항목의 자리 번호. 꺼낼 때마다 1씩 는다.
    head: u64,
    /// 최신 값만 두기로 한 번호와, 그 번호의 신호가 대기 중이면 그 자리 번호.
    /// 수십 개 수준이라 차례로 찾는 편이 가장 가볍다.
    latest: Vec<(u64, Option<u64>)>,
    limit: usize,
    stats: QueueStats,
}

impl Inbox {
    pub const fn new(limit: usize) -> Self {
        Self {
            queue: VecDeque::new(),
            head: 0,
            latest: Vec::new(),
            limit,
            stats: QueueStats { waiting: 0, peak_waiting: 0, replaced: 0, dropped_oldest: 0 },
        }
    }

    /// 이 번호의 신호는 최신 값만 있으면 된다고 알린다.
    /// 번호가 정확히 같은 신호끼리만 합친다. 한 번 한 번이 의미 있는 신호에는 쓰지 않는다.
    pub fn keep_latest_only(&mut self, code: EventCode) {
        if !self.latest.iter().any(|(known, _)| *known == code.0) {
            self.latest.push((code.0, None));
        }
    }

    pub fn push(&mut self, seq: u64, code: EventCode, tag: u64, length: i32, data: Incoming<'_>) {
        let slot = self.latest.iter().position(|(known, _)| *known == code.0);
        let waiting_at = slot.and_then(|i| self.latest[i].1);
        if let Some(waiting) = waiting_at.and_then(|at| self.queue.get_mut((at - self.head) as usize))
        {
            // 아직 읽지 않은 옛 값이 있다. 줄을 늘리지 않고 그 자리의 값만 바꾼다.
            waiting.seq = seq;
            waiting.tag = tag;
            waiting.length = length;
            data.write_into(&mut waiting.payload);
            self.stats.replaced += 1;
            return;
        }
        if self.limit == 0 {
            self.stats.dropped_oldest += 1;
            return;
        }
        while self.queue.len() >= self.limit {
            self.remove_front();
            self.stats.dropped_oldest += 1;
        }
        self.queue.push_back(BridgeEvent { seq, code, tag, length, payload: data.to_payload() });
        if let Some(i) = slot {
            self.latest[i].1 = Some(self.head + self.queue.len() as u64 - 1);
        }
        self.stats.peak_waiting = self.stats.peak_waiting.max(self.queue.len());
    }

    /// 가장 오래된 신호 하나.
    pub fn pop(&mut self) -> Option<BridgeEvent> {
        self.remove_front()
    }

    fn remove_front(&mut self) -> Option<BridgeEvent> {
        let event = self.queue.pop_front()?;
        let at = self.head;
        self.head += 1;
        if let Some(entry) = self.latest.iter_mut().find(|(known, _)| *known == event.code.0) {
            if entry.1 == Some(at) {
                entry.1 = None;
            }
        }
        Some(event)
    }

    pub fn stats(&self) -> QueueStats {
        QueueStats { waiting: self.queue.len(), ..self.stats }
    }

    /// 쌓인 것과 집계를 모두 비운다. 최신 값만 두기로 한 번호 목록도 비운다.
    pub fn reset(&mut self) {
        *self = Self::new(self.limit);
    }
}

/// 영상 한 장에 딸린 정보.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameInfo {
    pub seq: u64,
    pub tag: u64,
    /// DLL이 알려 준 길이. 복사 한도보다 크면 실제 받은 바이트 수와 다르다.
    pub length: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameStats {
    pub received: u64,
    /// 가져가기 전에 더 새 장면으로 덮어쓴 수
    pub replaced: u64,
    /// 마지막으로 받은 한 장의 크기(바이트)
    pub last_len: usize,
}

/// "최신 한 장" 칸. 기존 앱도 영상을 버퍼 하나에 덮어쓰는 방식으로 받는다.
///
/// 받는 쪽과 버퍼를 맞바꾸므로, 한번 자리를 잡으면 장면마다 메모리를 새로 잡지 않는다.
pub struct LatestFrame {
    data: Vec<u8>,
    fresh: bool,
    info: FrameInfo,
    stats: FrameStats,
}

impl LatestFrame {
    pub const fn new() -> Self {
        Self {
            data: Vec::new(),
            fresh: false,
            info: FrameInfo { seq: 0, tag: 0, length: 0 },
            stats: FrameStats { received: 0, replaced: 0, last_len: 0 },
        }
    }

    pub fn put(&mut self, info: FrameInfo, bytes: &[u8]) {
        self.stats.received += 1;
        self.stats.replaced += self.fresh as u64;
        self.stats.last_len = bytes.len();
        self.data.clear();
        self.data.extend_from_slice(bytes);
        self.info = info;
        self.fresh = true;
    }

    /// 아직 가져가지 않은 장면이 있으면 `into`와 버퍼를 맞바꿔 넘긴다.
    /// `into`에 있던 버퍼는 다음 장면을 받는 데 다시 쓰인다.
    pub fn take(&mut self, into: &mut Vec<u8>) -> Option<FrameInfo> {
        if !self.fresh {
            return None;
        }
        std::mem::swap(&mut self.data, into);
        self.fresh = false;
        Some(self.info)
    }

    pub fn stats(&self) -> FrameStats {
        self.stats
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }
}

impl Default for LatestFrame {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HIT: EventCode = EventCode::new(EventType::StartListening, 11);
    const ANGLE: EventCode = EventCode::new(EventType::StartListening, 22);
    const REPLY: EventCode = EventCode::new(EventType::GetValue, 33);

    fn number(inbox: &mut Inbox, seq: u64, code: EventCode, value: i64) {
        inbox.push(seq, code, 0, 8, Incoming::Number(value));
    }

    fn drain(inbox: &mut Inbox) -> Vec<(EventCode, Payload)> {
        std::iter::from_fn(|| inbox.pop()).map(|e| (e.code, e.payload)).collect()
    }

    #[test]
    fn signals_are_read_in_the_order_they_came() {
        let mut inbox = Inbox::new(8);
        number(&mut inbox, 0, REPLY, 1);
        number(&mut inbox, 1, HIT, 2);
        number(&mut inbox, 2, REPLY, 3);
        let seqs: Vec<u64> = std::iter::from_fn(|| inbox.pop()).map(|e| e.seq).collect();
        assert_eq!(seqs, vec![0, 1, 2]);
        assert_eq!(inbox.pop(), None);
    }

    #[test]
    fn when_full_the_oldest_goes_and_the_newest_stays() {
        let mut inbox = Inbox::new(3);
        for seq in 0..10 {
            number(&mut inbox, seq, REPLY, seq as i64);
        }
        let stats = inbox.stats();
        assert_eq!((stats.waiting, stats.peak_waiting, stats.dropped_oldest), (3, 3, 7));
        let values: Vec<Payload> = drain(&mut inbox).into_iter().map(|(_, p)| p).collect();
        assert_eq!(values, vec![Payload::Number(7), Payload::Number(8), Payload::Number(9)]);
    }

    #[test]
    fn latest_only_signal_is_replaced_where_it_waits() {
        let mut inbox = Inbox::new(8);
        inbox.keep_latest_only(ANGLE);
        number(&mut inbox, 0, ANGLE, 10);
        number(&mut inbox, 1, REPLY, 99);
        number(&mut inbox, 2, ANGLE, 20);
        number(&mut inbox, 3, ANGLE, 30);
        let stats = inbox.stats();
        assert_eq!((stats.waiting, stats.replaced, stats.dropped_oldest), (2, 2, 0));
        // 줄에서의 자리는 처음 그대로, 값과 순번은 가장 새것.
        let first = inbox.pop().unwrap();
        assert_eq!((first.seq, first.code, first.payload), (3, ANGLE, Payload::Number(30)));
        assert_eq!(inbox.pop().unwrap().payload, Payload::Number(99));
        // 읽고 난 뒤의 새 값은 다시 줄 끝에 선다.
        number(&mut inbox, 4, ANGLE, 40);
        assert_eq!(inbox.stats().waiting, 1);
        assert_eq!(inbox.pop().unwrap().payload, Payload::Number(40));
    }

    #[test]
    fn signals_not_marked_latest_only_are_never_merged() {
        // 피격처럼 한 번 한 번이 의미 있는 신호는 같은 번호라도 전부 남는다.
        let mut inbox = Inbox::new(8);
        inbox.keep_latest_only(ANGLE);
        for seq in 0..3 {
            number(&mut inbox, seq, HIT, 1);
        }
        assert_eq!(inbox.stats().waiting, 3);
        assert_eq!(inbox.stats().replaced, 0);
    }

    #[test]
    fn a_flood_of_one_state_signal_cannot_push_out_a_reply() {
        let mut inbox = Inbox::new(4);
        inbox.keep_latest_only(ANGLE);
        number(&mut inbox, 0, REPLY, 7);
        for seq in 1..10_000 {
            number(&mut inbox, seq, ANGLE, seq as i64);
        }
        let stats = inbox.stats();
        assert_eq!((stats.waiting, stats.dropped_oldest), (2, 0));
        assert_eq!(
            drain(&mut inbox),
            vec![(REPLY, Payload::Number(7)), (ANGLE, Payload::Number(9_999))]
        );
    }

    #[test]
    fn dropping_the_oldest_forgets_its_waiting_place() {
        let mut inbox = Inbox::new(2);
        inbox.keep_latest_only(ANGLE);
        number(&mut inbox, 0, ANGLE, 1);
        number(&mut inbox, 1, REPLY, 2);
        number(&mut inbox, 2, REPLY, 3); // ANGLE(1)이 밀려 나간다.
        number(&mut inbox, 3, ANGLE, 4); // 덮어쓸 자리가 없으니 새로 선다.
        assert_eq!(inbox.stats().replaced, 0);
        assert_eq!(
            drain(&mut inbox),
            vec![(REPLY, Payload::Number(3)), (ANGLE, Payload::Number(4))]
        );
    }

    #[test]
    fn marking_a_signal_late_loses_nothing() {
        let mut inbox = Inbox::new(8);
        number(&mut inbox, 0, ANGLE, 1);
        number(&mut inbox, 1, ANGLE, 2);
        inbox.keep_latest_only(ANGLE);
        number(&mut inbox, 2, ANGLE, 3);
        number(&mut inbox, 3, ANGLE, 4); // 세 번째 것만 덮어쓴다.
        assert_eq!(inbox.pop().unwrap().payload, Payload::Number(1));
        number(&mut inbox, 4, ANGLE, 5); // 앞의 것을 꺼냈어도 대기 중인 자리를 잊지 않는다.
        let values: Vec<Payload> = drain(&mut inbox).into_iter().map(|(_, p)| p).collect();
        assert_eq!(values, vec![Payload::Number(2), Payload::Number(5)]);
    }

    #[test]
    fn replacing_reuses_the_memory_already_held() {
        let mut inbox = Inbox::new(4);
        inbox.keep_latest_only(ANGLE);
        inbox.push(0, ANGLE, 0, 0, Incoming::Text(b"{\"Value\":123456789}"));
        let before = match &inbox.queue[0].payload {
            Payload::Text(text) => text.as_ptr(),
            other => panic!("{other:?}"),
        };
        inbox.push(1, ANGLE, 0, 0, Incoming::Text(b"{\"Value\":1}"));
        match &inbox.queue[0].payload {
            Payload::Text(text) => {
                assert_eq!(text, "{\"Value\":1}");
                assert_eq!(text.as_ptr(), before);
            }
            other => panic!("{other:?}"),
        }
        // 종류가 바뀌어 와도 값은 맞게 바뀐다.
        inbox.push(2, ANGLE, 1 << 56, 8, Incoming::Number(5));
        assert_eq!(inbox.pop().unwrap().payload, Payload::Number(5));
    }

    #[test]
    fn text_that_is_not_utf8_is_kept_readable() {
        let mut inbox = Inbox::new(2);
        inbox.push(0, REPLY, 0, 0, Incoming::Text(&[b'o', b'k', 0xff]));
        assert_eq!(inbox.pop().unwrap().payload, Payload::Text("ok\u{fffd}".into()));
    }

    #[test]
    fn reset_empties_everything() {
        let mut inbox = Inbox::new(2);
        inbox.keep_latest_only(ANGLE);
        for seq in 0..5 {
            number(&mut inbox, seq, REPLY, 0);
        }
        inbox.reset();
        assert_eq!(inbox.stats(), QueueStats::default());
        number(&mut inbox, 0, ANGLE, 1);
        number(&mut inbox, 1, ANGLE, 2);
        assert_eq!(inbox.stats().waiting, 2, "지정 목록도 비워져야 한다");
    }

    #[test]
    fn each_kind_of_signal_goes_to_its_own_lane() {
        assert_eq!(lane(EventCode::of(EventType::VideoDataRecv)), Lane::Video);
        assert_eq!(lane(EventCode::of(EventType::AudioDataRecv)), Lane::Ignored);
        assert_eq!(lane(EventCode::of(EventType::PrintLog)), Lane::Logs);
        assert_eq!(lane(HIT), Lane::Events);
        assert_eq!(lane(REPLY), Lane::Events);
        assert_eq!(lane(EventCode::of(EventType::Connection)), Lane::Events);
        // 모르는 종류도 버리지 않고 순서대로 둔다.
        assert_eq!(lane(EventCode(999u64 << 32)), Lane::Events);
    }

    #[test]
    fn only_the_latest_frame_is_kept() {
        let mut slot = LatestFrame::new();
        let mut mine = Vec::new();
        assert_eq!(slot.take(&mut mine), None);

        slot.put(FrameInfo { seq: 1, tag: 0, length: 3 }, &[1, 1, 1]);
        slot.put(FrameInfo { seq: 2, tag: 0, length: 4 }, &[2, 2, 2, 2]);
        assert_eq!(slot.take(&mut mine).map(|info| info.seq), Some(2));
        assert_eq!(mine, vec![2, 2, 2, 2]);
        assert_eq!(slot.take(&mut mine), None, "같은 장면을 두 번 주지 않는다");
        assert_eq!(slot.stats(), FrameStats { received: 2, replaced: 1, last_len: 4 });
    }

    #[test]
    fn frames_swap_buffers_instead_of_allocating() {
        let mut slot = LatestFrame::new();
        let mut mine = Vec::with_capacity(64);
        let my_buffer = mine.as_ptr();
        slot.put(FrameInfo::default(), &[7; 16]);
        slot.take(&mut mine).unwrap();
        // 내가 쓰던 버퍼가 칸으로 넘어가 다음 장면을 받는다.
        slot.put(FrameInfo::default(), &[8; 16]);
        assert_eq!(slot.data.as_ptr(), my_buffer);
        let slot_buffer = mine.as_ptr();
        slot.take(&mut mine).unwrap();
        assert_eq!(mine, vec![8; 16]);
        slot.put(FrameInfo::default(), &[9; 16]);
        assert_eq!(slot.data.as_ptr(), slot_buffer);
    }
}
