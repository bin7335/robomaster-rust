//! 키·마우스 상태를 목표값으로 바꾼다. 화면과 분리해 단위 테스트한다.

use crate::control::Intent;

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

/// 키 상태를 "지금 누르고 있는 것"으로 바꾼다.
/// `active`가 false면(창 비활성 등) 어떤 키가 눌려 있어도 정지한다.
pub fn map_keys(keys: &KeyState, profile: &SpeedProfile, active: bool) -> Intent {
    if !active {
        return Intent::default();
    }

    let mut fwd = axis(keys.forward, keys.back);
    let mut side = axis(keys.right, keys.left);
    // 대각선 이동이 직진보다 빨라지지 않게 한다.
    if fwd != 0.0 && side != 0.0 {
        fwd *= std::f32::consts::FRAC_1_SQRT_2;
        side *= std::f32::consts::FRAC_1_SQRT_2;
    }

    Intent {
        active: true,
        vx: fwd * profile.move_mps,
        vy: side * profile.move_mps,
        key_aim_yaw: axis(keys.aim_right, keys.aim_left) * profile.aim_key_dps,
        key_aim_pitch: axis(keys.aim_up, keys.aim_down) * profile.aim_key_dps,
        fire: keys.fire,
    }
}

/// 마우스 이동량(픽셀)을 돌릴 각도(도)로 바꾼다. (오른쪽 +, 위 +)
///
/// 프레임 시간으로 나눠 속도로 만들지 않는다. 그러면 프레임이 짧은 순간에
/// 속도 한계에 걸려 움직인 만큼이 잘린다. 각도 그대로 조종 흐름에 넘긴다.
pub fn mouse_degrees(mouse: MouseDelta, deg_per_px: f32) -> (f32, f32) {
    // 마우스를 위로 올리면 dy가 음수이고, 조준은 위로 가야 한다.
    (mouse.dx * deg_per_px, -mouse.dy * deg_per_px)
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: SpeedProfile = SPEED_PROFILES[1];
    const SENS: f32 = 0.1;

    fn held(keys: KeyState) -> Intent {
        map_keys(&keys, &P, true)
    }

    fn is_stop(intent: &Intent) -> bool {
        (intent.vx, intent.vy, intent.key_aim_yaw, intent.key_aim_pitch) == (0.0, 0.0, 0.0, 0.0)
            && !intent.fire
    }

    #[test]
    fn no_input_means_stop() {
        let intent = held(KeyState::default());
        assert!(intent.active);
        assert!(is_stop(&intent));
    }

    #[test]
    fn wasd_moves_without_turning() {
        let intent = held(KeyState { forward: true, ..Default::default() });
        assert_eq!(intent.vx, P.move_mps);
        assert_eq!((intent.vy, intent.key_aim_yaw, intent.key_aim_pitch), (0.0, 0.0, 0.0));

        let intent = held(KeyState { left: true, ..Default::default() });
        assert_eq!(intent.vy, -P.move_mps);
        assert_eq!(intent.key_aim_yaw, 0.0);
    }

    #[test]
    fn opposite_keys_cancel() {
        let keys = KeyState { forward: true, back: true, left: true, right: true, ..Default::default() };
        assert!(is_stop(&held(keys)));
    }

    #[test]
    fn diagonal_is_not_faster_than_straight() {
        let intent = held(KeyState { forward: true, right: true, ..Default::default() });
        let speed = (intent.vx * intent.vx + intent.vy * intent.vy).sqrt();
        assert!((speed - P.move_mps).abs() < 1e-5, "speed = {}", speed);
    }

    #[test]
    fn arrow_keys_aim_as_fallback() {
        let intent = held(KeyState { aim_up: true, aim_left: true, ..Default::default() });
        assert_eq!(intent.key_aim_pitch, P.aim_key_dps);
        assert_eq!(intent.key_aim_yaw, -P.aim_key_dps);
    }

    #[test]
    fn fire_button_is_passed_on() {
        assert!(held(KeyState { fire: true, ..Default::default() }).fire);
    }

    #[test]
    fn inactive_window_stops_everything() {
        let keys = KeyState { forward: true, aim_up: true, fire: true, ..Default::default() };
        let intent = map_keys(&keys, &P, false);
        assert!(!intent.active);
        assert!(is_stop(&intent));
    }

    #[test]
    fn mouse_pixels_become_degrees() {
        // 오른쪽으로 10픽셀, 위로 5픽셀
        let (yaw, pitch) = mouse_degrees(MouseDelta { dx: 10.0, dy: -5.0 }, SENS);
        assert!((yaw - 1.0).abs() < 1e-5, "yaw = {yaw}");
        assert!((pitch - 0.5).abs() < 1e-5, "pitch = {pitch}");
    }

    #[test]
    fn fast_flick_keeps_its_full_angle() {
        // 예전에는 여기서 속도 한계로 잘렸다. 이제는 각도 그대로 넘어간다.
        let (yaw, _) = mouse_degrees(MouseDelta { dx: 5000.0, dy: 0.0 }, SENS);
        assert!((yaw - 500.0).abs() < 1e-3, "yaw = {yaw}");
    }
}
