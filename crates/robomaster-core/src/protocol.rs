//! 로봇을 조종하는 PC가 심판 PC에 보내는 보고.
//!
//! 같은 공유기에 로봇·조종 PC가 모두 붙으므로 보고는 "값이 바뀔 때 + 1초에 한 번"만 보낸다.
//! 심판은 보고가 [`crate::battle::LINK_LOST_MS`] 동안 없으면 끊긴 것으로 본다.

use crate::battle::MarkerId;
use serde::{Deserialize, Serialize};

/// 심판이 보고를 받는 UDP 포트. DJI가 로봇에서 쓰는 번호(40921-40926, 45678)와 겹치지 않게 골랐다.
pub const REFEREE_PORT: u16 = 47100;

/// 팀은 싣지 않는다. 번호로 정해지는 규칙이 [`crate::battle::Team::of_robot`] 한 곳에만 있다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RobotReport {
    /// 1-4 빨강, 5-8 파랑
    pub robot_id: u8,
    pub hp: u16,
    pub max_hp: u16,
    /// 지금 카메라에 잡힌 거점 표식
    #[serde(default, alias = "current_marker")]
    pub marker: Option<MarkerId>,
    /// 지금까지 쓰러뜨린 수(누적). 로봇 앱이 알 수 있을 때만 채운다.
    #[serde(default)]
    pub kills: u16,
    /// 지금까지 준 피해(누적). 로봇 앱이 알 수 있을 때만 채운다.
    #[serde(default)]
    pub damage_dealt: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_survives_the_trip() {
        let report = RobotReport {
            robot_id: 6,
            hp: 70,
            max_hp: 100,
            marker: Some(MarkerId::C),
            kills: 2,
            damage_dealt: 340,
        };
        let bytes = serde_json::to_vec(&report).unwrap();
        assert!(bytes.len() < 120, "보고 하나는 작은 묶음 하나에 들어가야 한다: {}", bytes.len());
        assert_eq!(serde_json::from_slice::<RobotReport>(&bytes).unwrap(), report);
    }

    #[test]
    fn the_older_report_format_is_still_read() {
        let old = r#"{"robot_id":3,"team":"Red","hp":40,"max_hp":100,"is_alive":true,"current_marker":"B","last_hit_armor":null}"#;
        let report: RobotReport = serde_json::from_str(old).unwrap();
        assert_eq!((report.robot_id, report.hp, report.marker), (3, 40, Some(MarkerId::B)));
        assert_eq!((report.kills, report.damage_dealt), (0, 0));

        let bare = r#"{"robot_id":5,"hp":100,"max_hp":100}"#;
        assert_eq!(serde_json::from_str::<RobotReport>(bare).unwrap().marker, None);
    }
}
