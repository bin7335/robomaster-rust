use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Team {
    Red,
    Blue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MarkerId {
    A,
    B,
    C,
    D,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GameStatus {
    Waiting,
    Ready,
    Running,
    Finished,
}

/// Represents the real-time state of an individual S1 robot
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RobotStatus {
    pub id: u8, // 1..=4: Red Team | 5..=8: Blue Team
    pub team: Team,
    pub hp: u16, // Max 100 or 200
    pub max_hp: u16,
    pub is_alive: bool,
    pub current_marker: Option<MarkerId>, // Marker currently locked in camera
}

impl RobotStatus {
    pub fn new(id: u8) -> Self {
        let team = if id <= 4 { Team::Red } else { Team::Blue };
        Self {
            id,
            team,
            hp: 100,
            max_hp: 100,
            is_alive: true,
            current_marker: None,
        }
    }
}

/// Represents a Vision Marker base point (A, B, C, D)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BasePoint {
    pub id: MarkerId,
    pub owner: Option<Team>,
    /// Gauge from -100.0 (fully Blue) to +100.0 (fully Red). 0.0 is neutral.
    pub progress: f32,
    pub red_count: u8,
    pub blue_count: u8,
    pub is_contested: bool,
}

impl BasePoint {
    pub fn new(id: MarkerId) -> Self {
        Self {
            id,
            owner: None,
            progress: 0.0,
            red_count: 0,
            blue_count: 0,
            is_contested: false,
        }
    }
}

/// Complete match arena state managed by the Referee server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArenaState {
    pub status: GameStatus,
    pub time_remaining_secs: u32,
    pub red_score: u32,
    pub blue_score: u32,
    #[serde(default)]
    pub red_score_fraction: f32,
    #[serde(default)]
    pub blue_score_fraction: f32,
    pub bases: Vec<BasePoint>,
    pub robots: Vec<RobotStatus>,
}

impl ArenaState {
    pub fn new() -> Self {
        Self::new_4v4()
    }

    pub fn new_4v4() -> Self {
        let bases = vec![
            BasePoint::new(MarkerId::A),
            BasePoint::new(MarkerId::B),
            BasePoint::new(MarkerId::C),
            BasePoint::new(MarkerId::D),
        ];

        let robots = (1..=8).map(RobotStatus::new).collect();

        Self {
            status: GameStatus::Waiting,
            time_remaining_secs: 180, // 3 minutes standard match
            red_score: 0,
            blue_score: 0,
            red_score_fraction: 0.0,
            blue_score_fraction: 0.0,
            bases,
            robots,
        }
    }

    pub fn new_3v3() -> Self {
        let bases = vec![
            BasePoint::new(MarkerId::A),
            BasePoint::new(MarkerId::B),
            BasePoint::new(MarkerId::C),
            BasePoint::new(MarkerId::D),
        ];

        let robots = (1..=6).map(RobotStatus::new).collect();

        Self {
            status: GameStatus::Waiting,
            time_remaining_secs: 180, // 3 minutes standard match
            red_score: 0,
            blue_score: 0,
            red_score_fraction: 0.0,
            blue_score_fraction: 0.0,
            bases,
            robots,
        }
    }

    /// Real-time tug-of-war calculation executed on Referee server (10 times a second)
    pub fn step_simulation(&mut self, dt_seconds: f32) {
        if self.status != GameStatus::Running {
            return;
        }

        const CAPTURE_SPEED: f32 = 25.0; // 25% per second with 1 robot advantage

        // 1. Reset aimer counts for all bases
        for base in &mut self.bases {
            base.red_count = 0;
            base.blue_count = 0;
        }

        // 2. Tally aimers from alive robots
        for robot in &self.robots {
            if !robot.is_alive {
                continue;
            }
            if let Some(marker) = robot.current_marker {
                for base in &mut self.bases {
                    if base.id == marker {
                        match robot.team {
                            Team::Red => base.red_count += 1,
                            Team::Blue => base.blue_count += 1,
                        }
                    }
                }
            }
        }

        // 3. Compute tug-of-war progression for each base
        for base in &mut self.bases {
            base.is_contested = base.red_count > 0 && base.blue_count > 0;

            let net_speed = (base.red_count as f32) - (base.blue_count as f32);
            base.progress += net_speed * CAPTURE_SPEED * dt_seconds;

            // Clamp progress between -100.0 (Blue) and +100.0 (Red)
            if base.progress >= 100.0 {
                base.progress = 100.0;
                base.owner = Some(Team::Red);
            } else if base.progress <= -100.0 {
                base.progress = -100.0;
                base.owner = Some(Team::Blue);
            } else if base.owner == Some(Team::Red) && base.progress <= 0.0 {
                // Neutralized by Blue
                base.owner = None;
            } else if base.owner == Some(Team::Blue) && base.progress >= 0.0 {
                // Neutralized by Red
                base.owner = None;
            }
        }

        // 4. Accumulate points from owned bases (1.0 point per base per second)
        for base in &self.bases {
            match base.owner {
                Some(Team::Red) => {
                    self.red_score_fraction += 1.0 * dt_seconds;
                    while self.red_score_fraction >= 1.0 {
                        self.red_score += 1;
                        self.red_score_fraction -= 1.0;
                    }
                }
                Some(Team::Blue) => {
                    self.blue_score_fraction += 1.0 * dt_seconds;
                    while self.blue_score_fraction >= 1.0 {
                        self.blue_score += 1;
                        self.blue_score_fraction -= 1.0;
                    }
                }
                None => {}
            }
        }
    }
}

