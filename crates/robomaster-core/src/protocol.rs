use crate::battle::{MarkerId, Team};
use serde::{Deserialize, Serialize};

/// Telemetry report sent by each Player PC to the central Referee Server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobotTelemetryReport {
    pub robot_id: u8, // 1..=3 (Red), 4..=6 (Blue)
    pub team: Team,
    pub hp: u16,
    pub max_hp: u16,
    pub is_alive: bool,
    #[serde(default)]
    pub current_marker: Option<MarkerId>, // Marker A, B, C, D currently in camera sights
    #[serde(default)]
    pub last_hit_armor: Option<u8>,       // 1: Front, 2: Back, 3: Left, 4: Right
}

impl RobotTelemetryReport {
    pub fn new(robot_id: u8) -> Self {
        let team = if robot_id <= 3 { Team::Red } else { Team::Blue };
        Self {
            robot_id,
            team,
            hp: 100,
            max_hp: 100,
            is_alive: true,
            current_marker: None,
            last_hit_armor: None,
        }
    }
}
