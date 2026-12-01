//! 조종·상태 키 번호표. 기존 앱의 `DJIKeys` 선언에서 뽑은 `data/keys.tsv`를 읽는다.
//!
//! 키 값은 이벤트의 하위 번호로 쓴다. 예: 연결 상태 듣기 =
//! `EventCode::new(EventType::StartListening, AIR_LINK_CONNECTION)`.

use std::sync::OnceLock;

/// 접근 방식(합산 값).
pub const ACCESS_READ: u8 = 1;
pub const ACCESS_WRITE: u8 = 2;
pub const ACCESS_ACTION: u8 = 4;

/// 로봇과 연결됐는지(참/거짓).
pub const AIR_LINK_CONNECTION: u32 = 117_440_513;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyInfo {
    /// `DJI` 머리말을 뗀 이름. 예: `MainControllerVirtualStick`
    pub name: &'static str,
    pub value: u32,
    /// 기존 앱의 값 형식 이름. 예: `DJIBoolParamValue`, `Void`
    pub data_type: &'static str,
    pub access: u8,
}

impl KeyInfo {
    pub fn can_read(&self) -> bool {
        self.access & ACCESS_READ != 0
    }

    pub fn can_write(&self) -> bool {
        self.access & ACCESS_WRITE != 0
    }

    pub fn can_act(&self) -> bool {
        self.access & ACCESS_ACTION != 0
    }
}

pub fn all() -> &'static [KeyInfo] {
    static TABLE: OnceLock<Vec<KeyInfo>> = OnceLock::new();
    TABLE.get_or_init(|| {
        include_str!("../data/keys.tsv")
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
            .filter_map(|line| {
                let mut cols = line.split('\t');
                Some(KeyInfo {
                    name: cols.next()?,
                    value: cols.next()?.parse().ok()?,
                    data_type: cols.next()?,
                    access: cols.next()?.trim().parse().ok()?,
                })
            })
            .collect()
    })
}

pub fn by_name(name: &str) -> Option<&'static KeyInfo> {
    all().iter().find(|k| k.name == name)
}

pub fn by_value(value: u32) -> Option<&'static KeyInfo> {
    all().iter().find(|k| k.value == value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_table_loads() {
        // 번호표의 줄 수와 같아야 한다(잘못 읽혀 빠진 줄이 없는지).
        let lines = include_str!("../data/keys.tsv")
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .count();
        assert_eq!(all().len(), lines);
        assert_eq!(all().len(), 343);
    }

    #[test]
    fn key_values_are_unique() {
        let mut values: Vec<u32> = all().iter().map(|k| k.value).collect();
        values.sort_unstable();
        values.dedup();
        assert_eq!(values.len(), all().len());
    }

    #[test]
    fn known_keys_have_the_values_from_the_original_app() {
        let conn = by_name("AirLinkConnection").unwrap();
        assert_eq!(conn.value, AIR_LINK_CONNECTION);
        assert_eq!(conn.data_type, "DJIBoolParamValue");
        assert!(conn.can_read() && !conn.can_write() && !conn.can_act());

        let stick = by_name("MainControllerVirtualStick").unwrap();
        assert_eq!(stick.value, 33_554_436);
        assert!(stick.can_act() && !stick.can_read());

        assert_eq!(by_value(67_108_875).unwrap().name, "GimbalAngleIncrementRotation");
        assert!(by_name("NoSuchKey").is_none());
    }
}
