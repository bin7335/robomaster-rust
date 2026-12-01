//! 조종 전용 흐름. 화면 그리기와 따로, 일정한 간격으로 돈다.
//!
//! 화면은 "지금 누르고 있는 것"(`Intent`)과 마우스가 움직인 각도만 넘긴다.
//! 이 흐름이 그것을 로봇 명령으로 바꿔 보내고, 화면이 멈춰 소식이 끊기면
//! 스스로 정지 명령을 낸다. 창을 끌거나 화면이 느려져도 명령 간격은 변하지 않는다.
//!
//! 쌓이는 것은 없다. 누르고 있는 것은 최신 값 하나만 두고, 마우스 각도는
//! 상한이 있는 "아직 덜 돌린 각도" 하나로만 모은다.
//!
//! 무선을 아낀다. 여러 대가 공유기 하나를 같이 쓰므로, 명령은 값이 바뀔 때만 보내고
//! 안 바뀌는 동안에는 느린 생존 신호만 보낸다(`SendGate`).

use robomaster_core::link::{
    DebugAction, DriveCommand, LinkStatus, RobotLink, Telemetry, DEADMAN_SECS, MAX_AIM_DPS,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 조종 단계 횟수(초당). 명령을 보낼 수 있는 최대 횟수이기도 하다.
/// 높이면 입력이 빨리 반영되지만 무선을 더 쓴다(50이면 입력 반영이 최대 20ms 늦는다).
pub const CONTROL_HZ: u32 = 50;
/// 명령이 그대로일 때 생존 신호를 보내는 간격. 로봇 쪽 정지 시간(`DEADMAN_SECS`)의
/// 절반보다 짧아서, 신호 하나가 사라져도 로봇이 멈추지 않는다.
pub const KEEPALIVE_SECS: f32 = 0.1;
/// 한 번에 진행할 수 있는 최대 시간. 흐름이 잠깐 멈췄다 깨어나도 로봇이 튀지 않게 한다.
const MAX_STEP_SECS: f32 = 0.05;
/// 덜 돌린 각도의 상한. 이보다 많이 밀린 회전은 버린다.
const MAX_PENDING_YAW_DEG: f32 = 180.0;
const MAX_PENDING_PITCH_DEG: f32 = 60.0;
/// 이보다 작은 나머지는 0으로 본다.
const PENDING_EPSILON_DEG: f32 = 1e-4;

/// 화면이 매 프레임 알려 주는, 지금 누르고 있는 것. 마지막 값만 유효하다.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Intent {
    /// false면(창 비활성 등) 나머지 값과 상관없이 정지한다.
    pub active: bool,
    /// 보는 방향으로 전진(+) / 후진(-), m/s
    pub vx: f32,
    /// 보는 방향 기준 오른쪽(+) / 왼쪽(-), m/s
    pub vy: f32,
    /// 방향키 조준 속도, deg/s. 오른쪽·위가 +.
    pub key_aim_yaw: f32,
    pub key_aim_pitch: f32,
    /// 발사 버튼을 누르고 있는지
    pub fire: bool,
}

/// 마우스로 돌리라고 했지만 아직 다 못 돌린 각도.
///
/// 마우스 이동을 그 자리에서 "속도"로 바꿔 자르면 빠르게 움직인 만큼이 사라진다.
/// 대신 각도로 모아 두고, 로봇이 낼 수 있는 속도로 여러 번에 걸쳐 내보낸다.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AimBacklog {
    yaw_deg: f32,
    pitch_deg: f32,
}

impl AimBacklog {
    pub fn add(&mut self, yaw_deg: f32, pitch_deg: f32) {
        self.yaw_deg = (self.yaw_deg + yaw_deg).clamp(-MAX_PENDING_YAW_DEG, MAX_PENDING_YAW_DEG);
        self.pitch_deg =
            (self.pitch_deg + pitch_deg).clamp(-MAX_PENDING_PITCH_DEG, MAX_PENDING_PITCH_DEG);
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// 덜 돌린 각도를 꺼내 가고 0으로 만든다.
    fn take(&mut self) -> (f32, f32) {
        let taken = (self.yaw_deg, self.pitch_deg);
        self.clear();
        taken
    }

    #[cfg(test)]
    fn pending(&self) -> (f32, f32) {
        (self.yaw_deg, self.pitch_deg)
    }

    /// 이번 `dt` 동안 낼 조준 속도(deg/s)를 정하고, 그만큼을 덜어 낸다.
    /// 방향키 속도(`key_*_dps`)와 합쳐 로봇의 속도 한계를 넘지 않게 한다.
    pub fn drain(&mut self, key_yaw_dps: f32, key_pitch_dps: f32, dt: f32) -> (f32, f32) {
        (
            drain_axis(&mut self.yaw_deg, key_yaw_dps, dt),
            drain_axis(&mut self.pitch_deg, key_pitch_dps, dt),
        )
    }
}

fn drain_axis(pending_deg: &mut f32, key_dps: f32, dt: f32) -> f32 {
    let key_dps = key_dps.clamp(-MAX_AIM_DPS, MAX_AIM_DPS);
    if dt <= 0.0 {
        return key_dps;
    }
    let total = (key_dps + *pending_deg / dt).clamp(-MAX_AIM_DPS, MAX_AIM_DPS);
    *pending_deg -= (total - key_dps) * dt;
    if pending_deg.abs() < PENDING_EPSILON_DEG {
        *pending_deg = 0.0;
    }
    total
}

/// 한 번의 조종 단계에서 로봇에 낼 명령을 정한다. `Some(발사 여부)`와 함께 돌려준다.
///
/// `intent_age`는 화면이 마지막으로 소식을 준 뒤 지난 시간(초)이다.
/// 화면이 멈췄거나 창이 비활성이면 정지하고, 밀린 회전도 버린다.
pub fn decide(
    intent: &Intent,
    intent_age: f32,
    backlog: &mut AimBacklog,
    dt: f32,
) -> (DriveCommand, bool) {
    if !intent.active || intent_age > DEADMAN_SECS {
        backlog.clear();
        return (DriveCommand::STOP, false);
    }
    let (aim_yaw, aim_pitch) = backlog.drain(intent.key_aim_yaw, intent.key_aim_pitch, dt);
    (DriveCommand { vx: intent.vx, vy: intent.vy, aim_yaw, aim_pitch }, intent.fire)
}

/// 명령을 무선으로 내보낼지 정한다: 값이 바뀌었을 때, 또는 생존 신호를 보낼 때만.
///
/// 로봇은 마지막으로 받은 명령을 계속 따르므로 같은 값을 매번 다시 보낼 필요가 없다.
#[derive(Debug, Clone, Copy, Default)]
pub struct SendGate {
    last: Option<DriveCommand>,
    since_sent: f32,
}

impl SendGate {
    /// `elapsed`는 지난 호출 뒤 흐른 시간(초). 보내야 하면 true.
    pub fn should_send(&mut self, command: DriveCommand, elapsed: f32) -> bool {
        self.since_sent += elapsed.max(0.0);
        if self.last == Some(command) && self.since_sent < KEEPALIVE_SECS {
            return false;
        }
        self.last = Some(command);
        self.since_sent = 0.0;
        true
    }
}

/// 조종 흐름이 실제로 얼마나 일정하게 도는지.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ControlStats {
    /// 지난 1초 동안 실제로 돈 횟수
    pub hz: f32,
    /// 지난 1초 동안 가장 늦게 깨어난 정도, ms
    pub worst_late_ms: f32,
    /// 지난 1초 동안 로봇에 명령을 내보낸 횟수
    pub sends_per_sec: f32,
    /// 화면 소식이 끊겨 정지시키는 중인지
    pub input_stale: bool,
}

/// 화면에 그릴 로봇 상태.
#[derive(Debug, Clone, Copy)]
pub struct Snapshot {
    pub telemetry: Telemetry,
    pub status: LinkStatus,
    pub stats: ControlStats,
}

struct Shared {
    // 화면 → 조종 흐름
    intent: Intent,
    intent_at: Instant,
    aim_add: AimBacklog,
    debug_counts: [u8; 3],
    // 조종 흐름 → 화면
    prev: Telemetry,
    cur: Telemetry,
    cur_at: Instant,
    status: LinkStatus,
    stats: ControlStats,
}

fn debug_slot(action: DebugAction) -> usize {
    match action {
        DebugAction::Hit => 0,
        DebugAction::Repair => 1,
        DebugAction::ResetPose => 2,
    }
}

const DEBUG_ACTIONS: [DebugAction; 3] =
    [DebugAction::Hit, DebugAction::Repair, DebugAction::ResetPose];

/// 조종 흐름을 띄우고, 화면 쪽에서 쓰는 손잡이.
pub struct ControlLoop {
    name: String,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ControlLoop {
    pub fn spawn(link: Box<dyn RobotLink + Send>) -> Self {
        let now = Instant::now();
        let telemetry = link.telemetry();
        let shared = Arc::new(Mutex::new(Shared {
            intent: Intent::default(),
            intent_at: now,
            aim_add: AimBacklog::default(),
            debug_counts: [0; 3],
            prev: telemetry,
            cur: telemetry,
            cur_at: now,
            status: link.status(),
            stats: ControlStats::default(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let name = link.name().to_owned();
        let thread = std::thread::Builder::new()
            .name("control".to_owned())
            .spawn({
                let shared = shared.clone();
                let stop = stop.clone();
                move || run(link, &shared, &stop)
            })
            .expect("조종 흐름을 띄우지 못함");
        Self { name, shared, stop, thread: Some(thread) }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// 화면이 매 프레임 부른다. 이 호출이 끊기면 조종 흐름이 로봇을 세운다.
    /// `aim_*_deg`는 이번 프레임에 마우스로 돌린 각도(오른쪽·위가 +).
    pub fn submit(&self, intent: Intent, aim_yaw_deg: f32, aim_pitch_deg: f32) {
        let mut shared = lock(&self.shared);
        shared.intent = intent;
        shared.intent_at = Instant::now();
        if intent.active {
            shared.aim_add.add(aim_yaw_deg, aim_pitch_deg);
        } else {
            shared.aim_add.clear();
        }
    }

    pub fn debug_action(&self, action: DebugAction) {
        let mut shared = lock(&self.shared);
        let slot = &mut shared.debug_counts[debug_slot(action)];
        *slot = slot.saturating_add(1);
    }

    /// 화면에 그릴 상태. 조종 흐름과 화면의 박자가 달라도 움직임이 고르게 보이도록
    /// 마지막 두 상태 사이를 지금 시각에 맞춰 이어 준다.
    pub fn snapshot(&self) -> Snapshot {
        let shared = lock(&self.shared);
        let since = shared.cur_at.elapsed().as_secs_f32();
        let alpha = (since * CONTROL_HZ as f32).clamp(0.0, 1.0);
        Snapshot {
            telemetry: blend(&shared.prev, &shared.cur, alpha),
            status: shared.status,
            stats: shared.stats,
        }
    }
}

impl Drop for ControlLoop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// 다른 쪽이 잠금을 쥔 채 죽었어도 값 자체는 멀쩡하므로 그대로 쓴다.
fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lerp(a: f32, b: f32, alpha: f32) -> f32 {
    a + (b - a) * alpha
}

/// 각도는 가까운 쪽으로 돈다(359도 → 1도는 2도 차이).
fn lerp_angle_deg(a: f32, b: f32, alpha: f32) -> f32 {
    let diff = (b - a + 180.0).rem_euclid(360.0) - 180.0;
    (a + diff * alpha).rem_euclid(360.0)
}

fn blend(prev: &Telemetry, cur: &Telemetry, alpha: f32) -> Telemetry {
    Telemetry {
        x: lerp(prev.x, cur.x, alpha),
        y: lerp(prev.y, cur.y, alpha),
        heading_deg: lerp_angle_deg(prev.heading_deg, cur.heading_deg, alpha),
        gimbal_pitch_deg: lerp(prev.gimbal_pitch_deg, cur.gimbal_pitch_deg, alpha),
        gimbal_yaw_deg: lerp(prev.gimbal_yaw_deg, cur.gimbal_yaw_deg, alpha),
        ..*cur
    }
}

fn run(mut link: Box<dyn RobotLink + Send>, shared: &Mutex<Shared>, stop: &AtomicBool) {
    let interval = Duration::from_secs_f64(1.0 / CONTROL_HZ as f64);
    let mut backlog = AimBacklog::default();
    let mut gate = SendGate::default();
    let mut window_sends: u32 = 0;
    let mut last = Instant::now();
    let mut due = last + interval;
    let mut window_start = last;
    let mut window_ticks: u32 = 0;
    let mut window_worst_late = Duration::ZERO;
    let mut stats = ControlStats::default();

    while !stop.load(Ordering::Relaxed) {
        if let Some(wait) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let now = Instant::now();
        let late = now.saturating_duration_since(due);
        window_worst_late = window_worst_late.max(late);
        // 한 단계 넘게 늦었으면 밀린 단계를 몰아서 하지 않고 기준 시각을 다시 잡는다.
        due = if late > interval { now + interval } else { due + interval };
        let elapsed = now.duration_since(last).as_secs_f32();
        let dt = elapsed.min(MAX_STEP_SECS);
        last = now;

        let (intent, intent_age, debug_counts) = {
            let mut shared = lock(shared);
            let (yaw, pitch) = shared.aim_add.take();
            backlog.add(yaw, pitch);
            let counts = std::mem::take(&mut shared.debug_counts);
            (shared.intent, now.saturating_duration_since(shared.intent_at).as_secs_f32(), counts)
        };

        for (action, count) in DEBUG_ACTIONS.iter().zip(debug_counts) {
            for _ in 0..count {
                link.debug_action(*action);
            }
        }
        let (command, fire) = decide(&intent, intent_age, &mut backlog, dt);
        if gate.should_send(command, elapsed) {
            link.set_command(command);
            window_sends += 1;
        }
        if fire {
            link.fire();
        }
        link.tick(dt);

        window_ticks += 1;
        let window = now.duration_since(window_start).as_secs_f32();
        if window >= 1.0 {
            stats.hz = window_ticks as f32 / window;
            stats.worst_late_ms = window_worst_late.as_secs_f32() * 1000.0;
            stats.sends_per_sec = window_sends as f32 / window;
            window_sends = 0;
            window_start = now;
            window_ticks = 0;
            window_worst_late = Duration::ZERO;
        }
        stats.input_stale = intent.active && intent_age > DEADMAN_SECS;

        let telemetry = link.telemetry();
        let status = link.status();
        let mut shared = lock(shared);
        shared.prev = shared.cur;
        shared.cur = telemetry;
        shared.cur_at = now;
        shared.status = status;
        shared.stats = stats;
    }

    // 앱을 닫을 때 로봇이 마지막 명령대로 계속 가지 않게 한다.
    link.set_command(DriveCommand::STOP);
    link.tick(interval.as_secs_f32());
}

#[cfg(test)]
mod tests {
    use super::*;
    use robomaster_core::link::SimLink;

    const DT: f32 = 1.0 / CONTROL_HZ as f32;

    fn active() -> Intent {
        Intent { active: true, ..Default::default() }
    }

    /// 덜 돌린 각도가 다 빠질 때까지 돌리고, 실제로 돌아간 각도와 걸린 단계 수를 돌려준다.
    fn drain_all(backlog: &mut AimBacklog, dt: f32) -> (f32, f32, u32) {
        let (mut yaw, mut pitch, mut steps) = (0.0, 0.0, 0);
        while backlog.pending() != (0.0, 0.0) && steps < 10_000 {
            let (yaw_dps, pitch_dps) = backlog.drain(0.0, 0.0, dt);
            assert!(yaw_dps.abs() <= MAX_AIM_DPS && pitch_dps.abs() <= MAX_AIM_DPS);
            yaw += yaw_dps * dt;
            pitch += pitch_dps * dt;
            steps += 1;
        }
        (yaw, pitch, steps)
    }

    #[test]
    fn small_mouse_move_is_delivered_in_one_step() {
        let mut backlog = AimBacklog::default();
        backlog.add(1.0, -0.5);
        let (yaw_dps, pitch_dps) = backlog.drain(0.0, 0.0, DT);
        assert!((yaw_dps * DT - 1.0).abs() < 1e-4, "yaw = {yaw_dps}");
        assert!((pitch_dps * DT + 0.5).abs() < 1e-4, "pitch = {pitch_dps}");
        assert_eq!(backlog.pending(), (0.0, 0.0));
    }

    #[test]
    fn fast_flick_is_not_lost() {
        // 한 프레임에 40도: 속도 한계(540도/초)로는 한 단계에 5.4도밖에 못 돈다.
        let mut backlog = AimBacklog::default();
        backlog.add(40.0, 0.0);
        let (yaw_dps, _) = backlog.drain(0.0, 0.0, DT);
        assert_eq!(yaw_dps, MAX_AIM_DPS);
        let (rest, _, steps) = drain_all(&mut backlog, DT);
        // 잘리지 않고, 여러 단계에 걸쳐 40도를 다 돈다.
        assert!((yaw_dps * DT + rest - 40.0).abs() < 1e-2, "turned = {}", yaw_dps * DT + rest);
        assert!(steps >= 2, "steps = {steps}");
    }

    #[test]
    fn total_turn_does_not_depend_on_step_length() {
        for dt in [0.004, 0.01, 0.0167, 0.05] {
            let mut backlog = AimBacklog::default();
            backlog.add(25.0, 12.0);
            let (yaw, pitch, _) = drain_all(&mut backlog, dt);
            assert!((yaw - 25.0).abs() < 1e-2, "dt = {dt} yaw = {yaw}");
            assert!((pitch - 12.0).abs() < 1e-2, "dt = {dt} pitch = {pitch}");
        }
    }

    #[test]
    fn backlog_is_bounded() {
        let mut backlog = AimBacklog::default();
        for _ in 0..1000 {
            backlog.add(90.0, 90.0);
        }
        assert_eq!(backlog.pending(), (MAX_PENDING_YAW_DEG, MAX_PENDING_PITCH_DEG));
    }

    #[test]
    fn opposite_mouse_moves_cancel() {
        let mut backlog = AimBacklog::default();
        backlog.add(30.0, 0.0);
        backlog.add(-30.0, 0.0);
        assert_eq!(backlog.drain(0.0, 0.0, DT), (0.0, 0.0));
    }

    #[test]
    fn arrow_keys_share_the_speed_limit_with_the_mouse() {
        let mut backlog = AimBacklog::default();
        backlog.add(40.0, 0.0);
        let (yaw_dps, _) = backlog.drain(120.0, 0.0, DT);
        assert_eq!(yaw_dps, MAX_AIM_DPS);
        // 방향키가 쓴 몫만큼은 마우스 각도에서 빠지지 않는다.
        let (pending, _) = backlog.pending();
        assert!((pending - (40.0 - (MAX_AIM_DPS - 120.0) * DT)).abs() < 1e-3, "pending = {pending}");
    }

    #[test]
    fn zero_step_time_does_not_blow_up() {
        let mut backlog = AimBacklog::default();
        backlog.add(10.0, 10.0);
        assert_eq!(backlog.drain(0.0, 0.0, 0.0), (0.0, 0.0));
        assert_eq!(backlog.pending(), (10.0, 10.0));
    }

    #[test]
    fn decide_passes_movement_and_fire_through() {
        let mut backlog = AimBacklog::default();
        let intent = Intent { vx: 1.0, vy: -0.5, key_aim_yaw: 90.0, fire: true, ..active() };
        let (command, fire) = decide(&intent, 0.0, &mut backlog, DT);
        assert_eq!(command, DriveCommand { vx: 1.0, vy: -0.5, aim_yaw: 90.0, aim_pitch: 0.0 });
        assert!(fire);
    }

    #[test]
    fn decide_stops_when_the_screen_goes_quiet() {
        let mut backlog = AimBacklog::default();
        backlog.add(40.0, 10.0);
        let intent = Intent { vx: 1.0, fire: true, ..active() };
        let (command, fire) = decide(&intent, DEADMAN_SECS + 0.01, &mut backlog, DT);
        assert!(command.is_stop());
        assert!(!fire);
        // 밀린 회전도 버린다. 화면이 돌아온 뒤 뒤늦게 돌면 안 된다.
        assert_eq!(backlog.pending(), (0.0, 0.0));
    }

    #[test]
    fn decide_stops_when_inactive() {
        let mut backlog = AimBacklog::default();
        backlog.add(40.0, 10.0);
        let intent = Intent { active: false, vx: 1.0, fire: true, ..Default::default() };
        let (command, fire) = decide(&intent, 0.0, &mut backlog, DT);
        assert!(command.is_stop());
        assert!(!fire);
        assert_eq!(backlog.pending(), (0.0, 0.0));
    }

    #[test]
    fn unchanged_command_is_only_sent_as_a_slow_keepalive() {
        let mut gate = SendGate::default();
        let forward = DriveCommand { vx: 1.0, ..DriveCommand::STOP };
        let mut sends = 0;
        // 같은 명령을 1초 동안 유지: 매 단계가 아니라 생존 신호 간격으로만 나간다.
        for _ in 0..CONTROL_HZ {
            sends += gate.should_send(forward, DT) as u32;
        }
        let expected = (1.0 / KEEPALIVE_SECS).round() as u32;
        assert!(sends >= expected - 1 && sends <= expected + 1, "sends = {sends}");
    }

    #[test]
    fn changed_command_is_sent_at_once() {
        let mut gate = SendGate::default();
        let forward = DriveCommand { vx: 1.0, ..DriveCommand::STOP };
        assert!(gate.should_send(forward, DT));
        assert!(!gate.should_send(forward, DT));
        // 키를 떼면 생존 신호 간격을 기다리지 않고 바로 정지를 보낸다.
        assert!(gate.should_send(DriveCommand::STOP, DT));
        assert!(!gate.should_send(DriveCommand::STOP, DT));
    }

    #[test]
    fn keepalive_is_fast_enough_to_survive_one_lost_packet() {
        const { assert!(KEEPALIVE_SECS * 2.0 < DEADMAN_SECS) };
    }

    #[test]
    fn angle_blend_takes_the_short_way_round() {
        assert!((lerp_angle_deg(359.0, 1.0, 0.5) - 0.0).abs() < 1e-3);
        assert!((lerp_angle_deg(1.0, 359.0, 0.5) - 0.0).abs() < 1e-3);
        assert!((lerp_angle_deg(10.0, 20.0, 0.25) - 12.5).abs() < 1e-3);
    }

    /// 진짜 흐름을 띄워, 화면이 멈춘 상황(소식 끊김)에서 로봇이 서는지 본다.
    #[test]
    fn robot_stops_by_itself_when_the_screen_freezes() {
        let control = ControlLoop::spawn(Box::new(SimLink::new()));
        let forward = Intent { vx: 1.0, ..active() };

        // 화면이 살아 있는 동안: 0.5초간 계속 소식을 준다.
        let until = Instant::now() + Duration::from_millis(500);
        while Instant::now() < until {
            control.submit(forward, 0.0, 0.0);
            std::thread::sleep(Duration::from_millis(16));
        }
        let moving = control.snapshot();
        assert!(moving.telemetry.vx > 0.8, "vx = {}", moving.telemetry.vx);
        assert!(!moving.stats.input_stale);

        // 화면이 멈춤: 마지막 명령은 "전진"인 채로 소식만 끊긴다.
        std::thread::sleep(Duration::from_millis(1200));
        let stopped = control.snapshot();
        assert!(stopped.telemetry.vx.abs() < 0.02, "vx = {}", stopped.telemetry.vx);
        assert!(stopped.stats.input_stale);
        let y_after_stop = stopped.telemetry.y;
        std::thread::sleep(Duration::from_millis(300));
        assert!((control.snapshot().telemetry.y - y_after_stop).abs() < 0.01);

        // 화면이 돌아오면 다시 움직인다.
        let until = Instant::now() + Duration::from_millis(400);
        while Instant::now() < until {
            control.submit(forward, 0.0, 0.0);
            std::thread::sleep(Duration::from_millis(16));
        }
        assert!(control.snapshot().telemetry.vx > 0.8);
    }

    #[test]
    fn control_rate_does_not_depend_on_the_screen() {
        let control = ControlLoop::spawn(Box::new(SimLink::new()));
        // 화면이 초당 5번밖에 못 그리는 상황.
        let until = Instant::now() + Duration::from_millis(2300);
        while Instant::now() < until {
            control.submit(active(), 0.0, 0.0);
            std::thread::sleep(Duration::from_millis(200));
        }
        let stats = control.snapshot().stats;
        let hz = stats.hz;
        assert!(hz > CONTROL_HZ as f32 * 0.9 && hz < CONTROL_HZ as f32 * 1.1, "hz = {hz}");
        // 아무것도 안 누르고 있으면 명령은 생존 신호만 나간다.
        let keepalive_hz = 1.0 / KEEPALIVE_SECS;
        assert!(
            stats.sends_per_sec > keepalive_hz * 0.7 && stats.sends_per_sec < keepalive_hz * 1.3,
            "sends = {}",
            stats.sends_per_sec
        );
    }

    #[test]
    fn mouse_turn_reaches_the_robot_in_full() {
        let control = ControlLoop::spawn(Box::new(SimLink::new()));
        // 한 번에 60도를 돌리라고 한 뒤, 화면은 계속 살아 있다.
        control.submit(active(), 60.0, 0.0);
        let until = Instant::now() + Duration::from_millis(600);
        while Instant::now() < until {
            control.submit(active(), 0.0, 0.0);
            std::thread::sleep(Duration::from_millis(16));
        }
        let aim = control.snapshot().telemetry.aim_heading_deg();
        assert!((aim - 60.0).abs() < 1.0, "aim = {aim}");
    }
}
