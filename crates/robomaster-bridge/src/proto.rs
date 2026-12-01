//! 브리지의 번호 체계와 호출 순서. DLL을 부르지 않는 순수 로직이다.

/// 이벤트 종류(`DJIUnityEventType`). 값은 기존 앱과 같다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum EventType {
    SetValue = 0,
    GetValue = 1,
    GetAvailableValue = 2,
    PerformAction = 3,
    StartListening = 4,
    StopListening = 5,
    Activation = 6,
    LocalAlbum = 7,
    FirmwareUpgrade = 8,
    Connection = 100,
    Security = 101,
    PrintLog = 200,
    StartVideo = 300,
    StopVideo = 301,
    Render = 302,
    GetNativeTexture = 303,
    VideoTransferSpeed = 304,
    AudioDataRecv = 305,
    VideoDataRecv = 306,
    NativeFunctions = 500,
}

impl EventType {
    /// 기존 앱은 시작할 때 이 전부에 콜백을 건다.
    pub const ALL: [EventType; 20] = [
        EventType::SetValue,
        EventType::GetValue,
        EventType::GetAvailableValue,
        EventType::PerformAction,
        EventType::StartListening,
        EventType::StopListening,
        EventType::Activation,
        EventType::LocalAlbum,
        EventType::FirmwareUpgrade,
        EventType::Connection,
        EventType::Security,
        EventType::PrintLog,
        EventType::StartVideo,
        EventType::StopVideo,
        EventType::Render,
        EventType::GetNativeTexture,
        EventType::VideoTransferSpeed,
        EventType::AudioDataRecv,
        EventType::VideoDataRecv,
        EventType::NativeFunctions,
    ];

    pub fn from_u32(value: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|t| *t as u32 == value)
    }
}

/// DLL과 주고받는 이벤트 번호. 위 32비트가 종류, 아래 32비트가 하위 번호(키 값 등)다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EventCode(pub u64);

impl EventCode {
    pub const fn new(kind: EventType, sub_type: u32) -> Self {
        Self(((kind as u64) << 32) | sub_type as u64)
    }

    /// 하위 번호 없이 종류만.
    pub const fn of(kind: EventType) -> Self {
        Self::new(kind, 0)
    }

    pub fn raw_type(self) -> u32 {
        (self.0 >> 32) as u32
    }

    /// 모르는 종류가 올 수 있다(DLL 버전 차이).
    pub fn kind(self) -> Option<EventType> {
        EventType::from_u32(self.raw_type())
    }

    pub fn sub_type(self) -> u32 {
        self.0 as u32
    }
}

/// 연결 이벤트의 하위 번호(`DJIConnectionKeys`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum ConnectionKey {
    Open = 0,
    Close = 1,
    SetWifiIp = 2,
    SetWifiPort = 3,
}

/// 기기 기능 이벤트(500)의 하위 번호(`DJINativeFunctionKeys`) 가운데 실제로 받아 본 것.
/// DLL은 시작하고 약 2초 뒤 PC가 붙어 있는 Wi-Fi 이름을 이 번호로 알려 준다
/// (길이만큼의 글자, 끝에 0이 없다).
pub const NATIVE_WIFI_SSID: u32 = 0;
pub const NATIVE_WIFI_BSSID: u32 = 1;

/// 로봇에 직접 붙었을 때(로봇이 만든 Wi-Fi)의 로봇 주소.
pub const DEFAULT_ROBOT_IP: &str = "192.168.2.1";
/// 기존 앱이 연결할 때 넘기는 포트.
pub const ROBOT_PORT: u64 = 10607;

/// 보낼 이벤트에 붙이는 값.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Nothing,
    Text(String),
    Number(u64),
}

/// 보낼 이벤트 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub code: EventCode,
    pub value: Outgoing,
    pub tag: u64,
}

impl Command {
    pub fn new(code: EventCode, value: Outgoing) -> Self {
        Self { code, value, tag: 0 }
    }
}

/// 로봇 연결 순서. 기존 앱의 `RestartDeviceConnection`과 같다:
/// 닫기 → 주소 → 포트 → 열기.
pub fn connect_sequence(robot_ip: &str) -> Vec<Command> {
    let conn = |key: ConnectionKey| EventCode::new(EventType::Connection, key as u32);
    vec![
        Command::new(conn(ConnectionKey::Close), Outgoing::Nothing),
        Command::new(conn(ConnectionKey::SetWifiIp), Outgoing::Text(robot_ip.to_string())),
        Command::new(conn(ConnectionKey::SetWifiPort), Outgoing::Number(ROBOT_PORT)),
        Command::new(conn(ConnectionKey::Open), Outgoing::Nothing),
    ]
}

pub fn disconnect_command() -> Command {
    Command::new(
        EventCode::new(EventType::Connection, ConnectionKey::Close as u32),
        Outgoing::Nothing,
    )
}

/// 키 값이 바뀔 때마다 알려 달라고 요청한다(`StartListeningOnKey`).
pub fn start_listening(key_value: u32) -> Command {
    Command::new(EventCode::new(EventType::StartListening, key_value), Outgoing::Nothing)
}

pub fn stop_listening(key_value: u32) -> Command {
    Command::new(EventCode::new(EventType::StopListening, key_value), Outgoing::Nothing)
}

/// 영상 받기 시작. 기존 앱은 시작(300) 뒤에 텍스처 요청(303)을 이어 보낸다.
pub fn start_video_sequence() -> Vec<Command> {
    vec![
        Command::new(EventCode::of(EventType::StartVideo), Outgoing::Nothing),
        Command::new(EventCode::of(EventType::GetNativeTexture), Outgoing::Nothing),
    ]
}

pub fn stop_video_command() -> Command {
    Command::new(EventCode::of(EventType::StopVideo), Outgoing::Nothing)
}

/// DLL이 콜백으로 넘기는 데이터를 어떻게 읽어야 하는지.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    /// 0으로 끝나는 글자열
    Text,
    /// 8바이트 정수
    Number,
    /// 길이만큼의 바이트(영상·음성)
    Bytes,
    /// 기존 앱이 읽는 방식을 확인하지 못한 종류. 길이가 있으면 그만큼만 복사한다.
    Unknown,
}

/// 기존 앱이 종류별로 데이터를 읽는 방식을 그대로 옮겼다.
///
/// - 기록(200)·텍스처 정보(303): 글자열
/// - 영상 전송량(304): 정수
/// - 음성(305)·영상(306): 바이트
/// - 값 읽기·쓰기·실행·듣기(0-5): 꼬리표 맨 위 바이트가 1이면 정수, 아니면 글자열
pub fn payload_kind(code: EventCode, tag: u64) -> PayloadKind {
    use EventType::*;
    match code.kind() {
        Some(PrintLog | GetNativeTexture) => PayloadKind::Text,
        Some(VideoTransferSpeed) => PayloadKind::Number,
        Some(AudioDataRecv | VideoDataRecv) => PayloadKind::Bytes,
        Some(
            SetValue | GetValue | GetAvailableValue | PerformAction | StartListening
            | StopListening,
        ) => {
            if tag_data_type(tag) == 1 {
                PayloadKind::Number
            } else {
                PayloadKind::Text
            }
        }
        _ => PayloadKind::Unknown,
    }
}

/// 꼬리표의 맨 위 바이트: 데이터 형식(0 글자열, 1 정수).
pub fn tag_data_type(tag: u64) -> u8 {
    (tag >> 56) as u8
}

/// 꼬리표의 아래 32비트: 요청을 구분하는 번호(기존 앱은 이것으로 응답을 짝짓는다).
pub fn tag_request_id(tag: u64) -> u32 {
    tag as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_packs_type_above_sub_type() {
        let code = EventCode::new(EventType::Connection, ConnectionKey::SetWifiPort as u32);
        assert_eq!(code.0, (100u64 << 32) | 3);
        assert_eq!(code.kind(), Some(EventType::Connection));
        assert_eq!(code.sub_type(), 3);
        // 키 값처럼 큰 하위 번호도 종류를 건드리지 않는다.
        let listen = EventCode::new(EventType::StartListening, 117_440_513);
        assert_eq!(listen.0, 0x0000_0004_0700_0001);
        assert_eq!(listen.raw_type(), 4);
        assert_eq!(listen.sub_type(), 117_440_513);
    }

    #[test]
    fn every_type_round_trips_and_unknown_is_kept() {
        for kind in EventType::ALL {
            assert_eq!(EventCode::of(kind).kind(), Some(kind));
        }
        let unknown = EventCode(999u64 << 32 | 7);
        assert_eq!(unknown.kind(), None);
        assert_eq!(unknown.raw_type(), 999);
        assert_eq!(unknown.sub_type(), 7);
    }

    #[test]
    fn connect_closes_first_then_sets_address_and_opens() {
        let steps = connect_sequence(DEFAULT_ROBOT_IP);
        let subs: Vec<u32> = steps.iter().map(|c| c.code.sub_type()).collect();
        assert_eq!(subs, vec![1, 2, 3, 0]);
        assert!(steps.iter().all(|c| c.code.kind() == Some(EventType::Connection)));
        assert_eq!(steps[1].value, Outgoing::Text("192.168.2.1".into()));
        assert_eq!(steps[2].value, Outgoing::Number(10607));
        assert_eq!(steps[0].value, Outgoing::Nothing);
        assert_eq!(steps[3].value, Outgoing::Nothing);
    }

    #[test]
    fn video_start_asks_for_the_texture_after_starting() {
        let codes: Vec<u32> = start_video_sequence().iter().map(|c| c.code.raw_type()).collect();
        assert_eq!(codes, vec![300, 303]);
        assert_eq!(stop_video_command().code.raw_type(), 301);
    }

    #[test]
    fn payload_is_read_the_way_the_original_app_reads_it() {
        let text_tag = 42;
        let number_tag = (1u64 << 56) | 42;
        assert_eq!(payload_kind(EventCode::of(EventType::PrintLog), 0), PayloadKind::Text);
        assert_eq!(
            payload_kind(EventCode::of(EventType::VideoDataRecv), 0),
            PayloadKind::Bytes
        );
        assert_eq!(
            payload_kind(EventCode::of(EventType::VideoTransferSpeed), 0),
            PayloadKind::Number
        );
        let listening = EventCode::new(EventType::StartListening, 117_440_513);
        assert_eq!(payload_kind(listening, text_tag), PayloadKind::Text);
        assert_eq!(payload_kind(listening, number_tag), PayloadKind::Number);
        // 읽는 법을 모르는 종류는 글자열로 단정하지 않는다.
        assert_eq!(
            payload_kind(EventCode::of(EventType::NativeFunctions), 0),
            PayloadKind::Unknown
        );
        assert_eq!(payload_kind(EventCode(999u64 << 32), 0), PayloadKind::Unknown);
    }

    #[test]
    fn wifi_name_event_is_copied_by_length_not_read_as_text() {
        // 끝에 0이 없는 글자라서 글자열로 읽으면 안 된다(길이만큼만 복사).
        let code = EventCode::new(EventType::NativeFunctions, NATIVE_WIFI_SSID);
        assert_eq!(code.0, 500u64 << 32);
        assert_eq!(payload_kind(code, 0), PayloadKind::Unknown);
    }

    #[test]
    fn tag_splits_into_data_type_and_request_id() {
        let tag = (1u64 << 56) | 0x1234;
        assert_eq!(tag_data_type(tag), 1);
        assert_eq!(tag_request_id(tag), 0x1234);
        assert_eq!(tag_data_type(0x1234), 0);
    }
}
