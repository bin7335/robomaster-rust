//! 키·마우스 상태를 목표값으로 바꾼다. 화면과 분리해 단위 테스트한다.

use robomaster_core::link::{DriveCommand, MAX_AIM_DPS};

/// 지금 눌려 있는 입력. 떼면 false가 되고, 그 프레임부터 로봇이 멈춘다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyState {
    pub forward: bool,
    pub back: bool,
    pub left: bool,
    pub right: bool,
    /// 방향키: 마우스가 없을 때 쓰는 보조 조준
    pub aim_up: bool,
    pub aim_down: bool,
    pub aim_left: bool,
    pub aim_right: bool,
    /// 좌클릭 또는 Space
    pub fire: bool,
}

/// 이번 프레임에 마우스가 움직인 양(픽셀). 오른쪽·아래가 +.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MouseDelta {
    pub dx: f32,
    pub dy: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedProfile {
    pub label: &'static str,
    pub move_mps: f32,
    /// 방향키 조준 속도
    pub aim_key_dps: f32,
}

pub const SPEED_PROFILES: [SpeedProfile; 3] = [
    SpeedProfile { label: "느림", move_mps: 0.5, aim_key_dps: 60.0 },
    SpeedProfile { label: "보통", move_mps: 1.0, aim_key_dps: 90.0 },
    SpeedProfile { label: "빠름", move_mps: 2.0, aim_key_dps: 120.0 },
];

/// 마우스 감도 단계, 픽셀당 도(°).
pub const SENSITIVITIES: [f32; 5] = [0.04, 0.07, 0.10, 0.14, 0.20];
pub const DEFAULT_SENSITIVITY_INDEX: usize = 2;

fn axis(positive: bool, negative: bool) -> f32 {
    (positive as i8 - negative as i8) as f32
}

/// `active`가 false면(창 비활성 등) 어떤 입력이 있어도 정지한다.
/// 마우스 이동량은 이번 프레임 시간 `dt`로 나눠 회전 속도로 바꾼다.
pub fn map_input(
    keys: &KeyState,
    mouse: MouseDelta,
    dt: f32,
    profile: &SpeedProfile,
    deg_per_px: f32,
    active: bool,
) -> DriveCommand {
    if !active {
        return DriveCommand::STOP;
    }

    let mut fwd = axis(keys.forward, keys.back);
    let mut side = axis(keys.right, keys.left);
    // 대각선 이동이 직진보다 빨라지지 않게 한다.
    if fwd != 0.0 && side != 0.0 {
        fwd *= std::f32::consts::FRAC_1_SQRT_2;
        side *= std::f32::consts::FRAC_1_SQRT_2;
    }

    let (mouse_yaw, mouse_pitch) = if dt > 0.0 {
        // 마우스를 위로 올리면 dy가 음수이고, 조준은 위로 가야 한다.
        (mouse.dx * deg_per_px / dt, -mouse.dy * deg_per_px / dt)
    } else {
        (0.0, 0.0)
    };

    DriveCommand {
        vx: fwd * profile.move_mps,
        vy: side * profile.move_mps,
        aim_yaw: (mouse_yaw + axis(keys.aim_right, keys.aim_left) * profile.aim_key_dps)
            .clamp(-MAX_AIM_DPS, MAX_AIM_DPS),
        aim_pitch: (mouse_pitch + axis(keys.aim_up, keys.aim_down) * profile.aim_key_dps)
            .clamp(-MAX_AIM_DPS, MAX_AIM_DPS),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: SpeedProfile = SPEED_PROFILES[1];
    const SENS: f32 = 0.1;
    const DT: f32 = 1.0 / 60.0;
    const NO_MOUSE: MouseDelta = MouseDelta { dx: 0.0, dy: 0.0 };

    fn keys_only(keys: KeyState) -> DriveCommand {
        map_input(&keys, NO_MOUSE, DT, &P, SENS, true)
    }

    #[test]
    fn no_input_means_stop() {
        assert!(keys_only(KeyState::default()).is_stop());
    }

    #[test]
    fn wasd_moves_without_turning() {
        let cmd = keys_only(KeyState { forward: true, ..Default::default() });
        assert_eq!(cmd.vx, P.move_mps);
        assert_eq!((cmd.vy, cmd.aim_yaw, cmd.aim_pitch), (0.0, 0.0, 0.0));

        let cmd = keys_only(KeyState { left: true, ..Default::default() });
        assert_eq!(cmd.vy, -P.move_mps);
        assert_eq!(cmd.aim_yaw, 0.0);
    }

    #[test]
    fn opposite_keys_cancel() {
        let keys = KeyState { forward: true, back: true, left: true, right: true, ..Default::default() };
        assert!(keys_only(keys).is_stop());
    }

    #[test]
    fn diagonal_is_not_faster_than_straight() {
        let cmd = keys_only(KeyState { forward: true, right: true, ..Default::default() });
        let speed = (cmd.vx * cmd.vx + cmd.vy * cmd.vy).sqrt();
        assert!((speed - P.move_mps).abs() < 1e-5, "speed = {}", speed);
    }

    #[test]
    fn mouse_moves_the_aim() {
        // 오른쪽으로 10픽셀, 위로 5픽셀
        let mouse = MouseDelta { dx: 10.0, dy: -5.0 };
        let cmd = map_input(&KeyState::default(), mouse, DT, &P, SENS, true);
        // 한 프레임 동안 돌아가는 각도 = 픽셀 × 감도
        assert!((cmd.aim_yaw * DT - 1.0).abs() < 1e-4, "yaw = {}", cmd.aim_yaw);
        assert!((cmd.aim_pitch * DT - 0.5).abs() < 1e-4, "pitch = {}", cmd.aim_pitch);
        assert_eq!((cmd.vx, cmd.vy), (0.0, 0.0));
    }

    #[test]
    fn fast_flick_is_limited_to_gimbal_speed() {
        let mouse = MouseDelta { dx: 5000.0, dy: 0.0 };
        let cmd = map_input(&KeyState::default(), mouse, DT, &P, SENS, true);
        assert_eq!(cmd.aim_yaw, MAX_AIM_DPS);
    }

    #[test]
    fn arrow_keys_aim_as_fallback() {
        let cmd = keys_only(KeyState { aim_up: true, aim_left: true, ..Default::default() });
        assert_eq!(cmd.aim_pitch, P.aim_key_dps);
        assert_eq!(cmd.aim_yaw, -P.aim_key_dps);
    }

    #[test]
    fn inactive_window_stops_everything() {
        let keys = KeyState { forward: true, aim_up: true, ..Default::default() };
        let mouse = MouseDelta { dx: 30.0, dy: 30.0 };
        assert!(map_input(&keys, mouse, DT, &P, SENS, false).is_stop());
    }

    #[test]
    fn zero_frame_time_does_not_blow_up() {
        let mouse = MouseDelta { dx: 30.0, dy: 30.0 };
        let cmd = map_input(&KeyState::default(), mouse, 0.0, &P, SENS, true);
        assert_eq!((cmd.aim_yaw, cmd.aim_pitch), (0.0, 0.0));
    }
}
