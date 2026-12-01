//! 로봇 통신 분리 계층.
//!
//! 조작 화면은 `RobotLink`만 알고, 실제 통신 방식(평문 SDK, unitybridge 등)은
//! 이 트레이트의 구현체로 갈아 끼운다. `SimLink`는 로봇 없이 화면과 입력을
//! 확인하기 위한 가상 로봇이다.

/// 조종 흐름이 일정 간격으로 보내는 목표값. 마지막 값이 유효하다.
///
/// 짐벌 주도 방식: 조종자는 보는 방향(조준)만 움직이고, 섀시는 그 방향을
/// 스스로 따라간다. 이동은 섀시가 아니라 보는 방향 기준이다.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DriveCommand {
    /// 보는 방향으로 전진(+) / 후진(-), m/s
    pub vx: f32,
    /// 보는 방향 기준 오른쪽(+) / 왼쪽(-), m/s
    pub vy: f32,
    /// 조준 오른쪽(+) / 왼쪽(-) 회전, deg/s
    pub aim_yaw: f32,
    /// 조준 위(+) / 아래(-), deg/s
    pub aim_pitch: f32,
}

impl DriveCommand {
    pub const STOP: Self = Self {
        vx: 0.0,
        vy: 0.0,
        aim_yaw: 0.0,
        aim_pitch: 0.0,
    };

    pub fn is_stop(&self) -> bool {
        *self == Self::STOP
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkStatus {
    /// 가상 로봇
    Simulated,
    Connecting,
    Connected,
    Disconnected,
}

/// 화면에 표시할 로봇 상태.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Telemetry {
    pub hp: u16,
    pub max_hp: u16,
    pub is_alive: bool,
    /// 위치를 아는 링크만 true. 실제 로봇은 모를 수 있다.
    pub has_pose: bool,
    /// 경기장 중심 기준 위치, m. x는 오른쪽, y는 위쪽.
    pub x: f32,
    pub y: f32,
    /// 0도 = 위쪽, 시계 방향이 +.
    pub heading_deg: f32,
    /// 실제 속도(목표값이 아니라 현재 값). 보는 방향 기준.
    pub vx: f32,
    pub vy: f32,
    /// 섀시 회전 속도, deg/s
    pub wz: f32,
    /// 섀시 기준 짐벌 각도.
    pub gimbal_pitch_deg: f32,
    pub gimbal_yaw_deg: f32,
    pub shots_fired: u32,
}

impl Telemetry {
    /// 지금 보는 방향(섀시 방향 + 짐벌 좌우 각도). 0도 = 위쪽.
    pub fn aim_heading_deg(&self) -> f32 {
        (self.heading_deg + self.gimbal_yaw_deg).rem_euclid(360.0)
    }
}

/// 시뮬레이션 확인용 동작. 실제 링크는 무시한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DebugAction {
    Hit,
    Repair,
    ResetPose,
}

pub trait RobotLink {
    fn name(&self) -> &str;
    fn status(&self) -> LinkStatus;
    /// 속도 목표값 갱신. 일정 시간 갱신이 끊기면 링크가 스스로 멈춰야 한다.
    /// 값이 바뀔 때와 느린 생존 신호 때만 불린다(무선을 아끼려고 매 단계 부르지 않는다).
    /// 링크는 받은 값을 다음 값이 올 때까지 유지한다.
    fn set_command(&mut self, cmd: DriveCommand);
    /// 발사 시도. 실제로 발사됐으면 true.
    fn fire(&mut self) -> bool;
    /// 조종 흐름이 일정 간격으로 호출. dt는 지난 호출 뒤 흐른 시간(초).
    fn tick(&mut self, dt: f32);
    fn telemetry(&self) -> Telemetry;
    fn debug_action(&mut self, _action: DebugAction) {}
}

/// 경기장 한 변 길이, m.
pub const ARENA_SIZE_M: f32 = 5.0;
/// 명령이 이 시간 동안 갱신되지 않으면 정지한다.
pub const DEADMAN_SECS: f32 = 0.25;

const ACCEL_TAU_SECS: f32 = 0.12;
const FIRE_COOLDOWN_SECS: f32 = 0.2;
const HIT_DAMAGE: u16 = 20;
const GIMBAL_PITCH_MIN: f32 = -20.0;
const GIMBAL_PITCH_MAX: f32 = 35.0;
const GIMBAL_YAW_LIMIT: f32 = 250.0;
/// 조준 회전 속도 한계, deg/s
pub const MAX_AIM_DPS: f32 = 540.0;
/// 섀시가 짐벌을 따라가는 세기: 벌어진 각도 1도당 회전 속도(deg/s)
const FOLLOW_GAIN: f32 = 4.0;
const FOLLOW_MAX_DPS: f32 = 360.0;

/// 로봇 없이 쓰는 가상 로봇. 가속 지연과 명령 끊김 정지를 흉내 낸다.
pub struct SimLink {
    cmd: DriveCommand,
    since_cmd: f32,
    fire_cooldown: f32,
    t: Telemetry,
}

impl SimLink {
    pub fn new() -> Self {
        Self {
            cmd: DriveCommand::STOP,
            since_cmd: 0.0,
            fire_cooldown: 0.0,
            t: Telemetry {
                hp: 100,
                max_hp: 100,
                is_alive: true,
                has_pose: true,
                x: 0.0,
                y: 0.0,
                heading_deg: 0.0,
                vx: 0.0,
                vy: 0.0,
                wz: 0.0,
                gimbal_pitch_deg: 0.0,
                gimbal_yaw_deg: 0.0,
                shots_fired: 0,
            },
        }
    }
}

impl Default for SimLink {
    fn default() -> Self {
        Self::new()
    }
}

impl RobotLink for SimLink {
    fn name(&self) -> &str {
        "가상 로봇"
    }

    fn status(&self) -> LinkStatus {
        LinkStatus::Simulated
    }

    fn set_command(&mut self, cmd: DriveCommand) {
        self.cmd = cmd;
        self.since_cmd = 0.0;
    }

    fn fire(&mut self) -> bool {
        if !self.t.is_alive || self.fire_cooldown > 0.0 {
            return false;
        }
        self.fire_cooldown = FIRE_COOLDOWN_SECS;
        self.t.shots_fired += 1;
        true
    }

    fn tick(&mut self, dt: f32) {
        if dt <= 0.0 {
            return;
        }
        self.since_cmd += dt;
        self.fire_cooldown = (self.fire_cooldown - dt).max(0.0);

        let target = if self.t.is_alive && self.since_cmd <= DEADMAN_SECS {
            self.cmd
        } else {
            DriveCommand::STOP
        };

        // 1차 지연으로 가속을 흉내 낸다.
        let k = 1.0 - (-dt / ACCEL_TAU_SECS).exp();
        self.t.vx += (target.vx - self.t.vx) * k;
        self.t.vy += (target.vy - self.t.vy) * k;

        // 섀시는 짐벌과 벌어진 각도를 줄이는 쪽으로 돈다.
        let follow = if self.t.is_alive {
            (FOLLOW_GAIN * self.t.gimbal_yaw_deg).clamp(-FOLLOW_MAX_DPS, FOLLOW_MAX_DPS)
        } else {
            0.0
        };
        self.t.wz += (follow - self.t.wz) * k;
        self.t.heading_deg = (self.t.heading_deg + self.t.wz * dt).rem_euclid(360.0);

        // 조준은 바닥 기준이라, 섀시가 돈 만큼 짐벌 각도에서 빼 준다.
        let aim_yaw = target.aim_yaw.clamp(-MAX_AIM_DPS, MAX_AIM_DPS);
        let aim_pitch = target.aim_pitch.clamp(-MAX_AIM_DPS, MAX_AIM_DPS);
        self.t.gimbal_yaw_deg = (self.t.gimbal_yaw_deg + (aim_yaw - self.t.wz) * dt)
            .clamp(-GIMBAL_YAW_LIMIT, GIMBAL_YAW_LIMIT);
        self.t.gimbal_pitch_deg =
            (self.t.gimbal_pitch_deg + aim_pitch * dt).clamp(GIMBAL_PITCH_MIN, GIMBAL_PITCH_MAX);

        // 이동은 보는 방향 기준. 앞 = (sin a, cos a), 오른쪽 = (cos a, -sin a)
        let (sin_a, cos_a) = self.t.aim_heading_deg().to_radians().sin_cos();
        let half = ARENA_SIZE_M / 2.0;
        self.t.x = (self.t.x + (self.t.vx * sin_a + self.t.vy * cos_a) * dt).clamp(-half, half);
        self.t.y = (self.t.y + (self.t.vx * cos_a - self.t.vy * sin_a) * dt).clamp(-half, half);
    }

    fn telemetry(&self) -> Telemetry {
        self.t
    }

    fn debug_action(&mut self, action: DebugAction) {
        match action {
            DebugAction::Hit => {
                self.t.hp = self.t.hp.saturating_sub(HIT_DAMAGE);
                self.t.is_alive = self.t.hp > 0;
            }
            DebugAction::Repair => {
                self.t.hp = self.t.max_hp;
                self.t.is_alive = true;
            }
            DebugAction::ResetPose => {
                self.t.x = 0.0;
                self.t.y = 0.0;
                self.t.heading_deg = 0.0;
                self.t.gimbal_pitch_deg = 0.0;
                self.t.gimbal_yaw_deg = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;

    /// 명령을 계속 갱신하면서 secs초 동안 진행한다.
    fn hold(link: &mut SimLink, cmd: DriveCommand, secs: f32) {
        let steps = (secs / DT).round() as usize;
        for _ in 0..steps {
            link.set_command(cmd);
            link.tick(DT);
        }
    }

    /// 명령 갱신 없이 secs초 동안 진행한다.
    fn coast(link: &mut SimLink, secs: f32) {
        let steps = (secs / DT).round() as usize;
        for _ in 0..steps {
            link.tick(DT);
        }
    }

    #[test]
    fn forward_moves_up_the_arena() {
        let mut link = SimLink::new();
        let cmd = DriveCommand { vx: 1.0, ..DriveCommand::STOP };
        hold(&mut link, cmd, 1.0);
        let t = link.telemetry();
        assert!(t.y > 0.8 && t.y < 1.0, "y = {}", t.y);
        assert!(t.x.abs() < 1e-3, "x = {}", t.x);
    }

    #[test]
    fn chassis_follows_the_aim() {
        let mut link = SimLink::new();
        hold(&mut link, DriveCommand { aim_yaw: 90.0, ..DriveCommand::STOP }, 1.0);
        hold(&mut link, DriveCommand::STOP, 2.0);
        let t = link.telemetry();
        assert!((t.aim_heading_deg() - 90.0).abs() < 1.0, "aim = {}", t.aim_heading_deg());
        assert!((t.heading_deg - 90.0).abs() < 2.0, "heading = {}", t.heading_deg);
        assert!(t.gimbal_yaw_deg.abs() < 2.0, "gimbal = {}", t.gimbal_yaw_deg);
    }

    #[test]
    fn aim_stays_put_while_chassis_catches_up() {
        let mut link = SimLink::new();
        // 빠르게 90도 돌린 직후: 섀시는 아직 뒤처져 있지만 보는 방향은 정확해야 한다.
        hold(&mut link, DriveCommand { aim_yaw: 360.0, ..DriveCommand::STOP }, 0.25);
        let t = link.telemetry();
        assert!((t.aim_heading_deg() - 90.0).abs() < 1.0, "aim = {}", t.aim_heading_deg());
        assert!(t.gimbal_yaw_deg > 20.0, "gimbal = {}", t.gimbal_yaw_deg);

        hold(&mut link, DriveCommand::STOP, 2.0);
        let t = link.telemetry();
        assert!((t.aim_heading_deg() - 90.0).abs() < 1.0, "aim = {}", t.aim_heading_deg());
    }

    #[test]
    fn movement_is_relative_to_the_aim() {
        let mut link = SimLink::new();
        // 오른쪽(동쪽)을 본 직후 전진 → 섀시가 따라오기 전에도 +x로 간다.
        hold(&mut link, DriveCommand { aim_yaw: 360.0, ..DriveCommand::STOP }, 0.25);
        hold(&mut link, DriveCommand { vx: 1.0, ..DriveCommand::STOP }, 1.0);
        let t = link.telemetry();
        assert!(t.x > 0.8, "x = {}", t.x);
        assert!(t.y.abs() < 0.05, "y = {}", t.y);

        // 같은 방향을 보며 오른쪽 이동 → 화면 아래(-y)로 간다.
        let y_before = t.y;
        hold(&mut link, DriveCommand { vy: 1.0, ..DriveCommand::STOP }, 1.0);
        assert!(link.telemetry().y < y_before - 0.7, "y = {}", link.telemetry().y);
    }

    #[test]
    fn stops_when_commands_stop_arriving() {
        let mut link = SimLink::new();
        hold(&mut link, DriveCommand { vx: 1.0, ..DriveCommand::STOP }, 0.5);
        assert!(link.telemetry().vx > 0.9);

        coast(&mut link, 1.5);
        let t = link.telemetry();
        assert!(t.vx.abs() < 0.01, "vx = {}", t.vx);
        let y_after_stop = t.y;
        coast(&mut link, 1.0);
        assert!((link.telemetry().y - y_after_stop).abs() < 0.01);
    }

    #[test]
    fn stays_inside_arena() {
        let mut link = SimLink::new();
        hold(&mut link, DriveCommand { vx: 3.0, ..DriveCommand::STOP }, 5.0);
        assert_eq!(link.telemetry().y, ARENA_SIZE_M / 2.0);
    }

    #[test]
    fn gimbal_respects_limits() {
        let mut link = SimLink::new();
        hold(&mut link, DriveCommand { aim_pitch: 120.0, ..DriveCommand::STOP }, 2.0);
        assert_eq!(link.telemetry().gimbal_pitch_deg, GIMBAL_PITCH_MAX);
        hold(&mut link, DriveCommand { aim_pitch: -120.0, ..DriveCommand::STOP }, 2.0);
        assert_eq!(link.telemetry().gimbal_pitch_deg, GIMBAL_PITCH_MIN);
    }

    #[test]
    fn fire_has_cooldown() {
        let mut link = SimLink::new();
        assert!(link.fire());
        assert!(!link.fire());
        coast(&mut link, FIRE_COOLDOWN_SECS + DT);
        assert!(link.fire());
        assert_eq!(link.telemetry().shots_fired, 2);
    }

    #[test]
    fn destroyed_robot_ignores_commands_until_repaired() {
        let mut link = SimLink::new();
        for _ in 0..5 {
            link.debug_action(DebugAction::Hit);
        }
        assert!(!link.telemetry().is_alive);
        assert!(!link.fire());

        hold(&mut link, DriveCommand { vx: 1.0, ..DriveCommand::STOP }, 1.0);
        assert!(link.telemetry().y.abs() < 1e-3);

        link.debug_action(DebugAction::Repair);
        hold(&mut link, DriveCommand { vx: 1.0, ..DriveCommand::STOP }, 1.0);
        assert!(link.telemetry().y > 0.8);
    }
}
