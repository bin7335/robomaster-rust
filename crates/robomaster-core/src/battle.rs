//! 점령전(컨퀘스트) 심판 규칙. 통신도 화면도 없이 계산만 한다.
//!
//! 규칙은 기존 RoboMaster 앱의 팀전 심판(`Module.Battle.System.BattleJudgeTeam`)을 읽어 옮겼다.
//! - 0.2초마다 판정한다. 거점 표식을 보고 있는 로봇 1대마다 그 거점 게이지가 자기 팀 쪽으로 2씩
//!   움직인다. 게이지는 -100(빨강) … +100(파랑).
//! - 게이지가 끝에 닿으면 그 팀이 거점을 차지한다. 게이지가 0을 넘어 반대쪽으로 가면 주인이 없어진다.
//! - 켜 둔 거점을 한 팀이 모두 차지하면 바로 끝난다. 시간이 다 돼도 끝난다.
//! - 부활이 꺼져 있고 거점이 하나도 없을 때만, 한 팀이 모두 쓰러지면 끝난다.
//! - 승패: 차지한 거점 수 → 같으면 팀 점수 합 → 그래도 같으면 무승부.
//! - 로봇 점수 = 처치×100 − 쓰러짐×50 + 점령 기여×2 + 준 피해÷10. 0보다 작아지지 않는다.
//!
//! 기존 앱에 없어서 새로 정한 것(바꿔도 되는 값):
//! - 시작 전 3초 카운트다운([`COUNTDOWN_MS`]).
//! - 보고가 [`LINK_LOST_MS`] 동안 없으면 "연결 끊김"으로 보고 점령에서 뺀다. 기존 앱은 Unity
//!   네트워크가 접속 종료를 알려 줬다.
//!
//! 시간은 호출하는 쪽이 1/1000초 단위 정수로 넘긴다. 그래서 시계 없이 시험할 수 있고, 판정이
//! 늦게 불려도 흐른 시간만큼 한꺼번에 따라잡는다(호출 횟수가 아니라 시간으로 센다).

use crate::protocol::RobotReport;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const MAX_ROBOTS: usize = 8;
pub const TEAM_SIZE: usize = 4;
pub const STRONGHOLDS: usize = 4;
/// 판정 간격(0.2초). 기존 앱 `JudgeInterval`.
pub const JUDGE_TICK_MS: u64 = 200;
const TICKS_PER_SEC: u32 = 5;
/// 판정 한 번에 로봇 1대가 움직이는 게이지. 기존 앱 `UnitProgress`.
pub const UNIT_PROGRESS: f32 = 2.0;
/// 기존 앱 `MaxProgress`.
pub const MAX_PROGRESS: f32 = 100.0;
pub const COUNTDOWN_MS: u64 = 3_000;
/// 보내는 쪽이 "바뀔 때 + 1초에 한 번" 보낸다고 보고, 두 번 연속 놓쳐도 버티는 값.
pub const LINK_LOST_MS: u64 = 2_500;
pub const EVENT_LOG_LEN: usize = 16;
pub const DEFAULT_DURATION_SECS: u32 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Team {
    Red,
    Blue,
}

impl Team {
    /// 팀을 정하는 규칙은 여기 한 곳뿐이다: 1-4번 빨강, 5-8번 파랑. 그 밖의 번호는 팀이 없다.
    pub fn of_robot(id: u8) -> Option<Team> {
        match id {
            1..=4 => Some(Team::Red),
            5..=8 => Some(Team::Blue),
            _ => None,
        }
    }

    pub fn other(self) -> Team {
        match self {
            Team::Red => Team::Blue,
            Team::Blue => Team::Red,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MarkerId {
    A,
    B,
    C,
    D,
}

impl MarkerId {
    pub const ALL: [MarkerId; STRONGHOLDS] = [MarkerId::A, MarkerId::B, MarkerId::C, MarkerId::D];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn letter(self) -> char {
        (b'A' + self as u8) as char
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchConfig {
    pub duration_secs: u32,
    /// 켜면 쓰러진 로봇이 되살아나는 경기다. 이때는 전멸로 끝나지 않는다.
    pub revive: bool,
    /// 쓸 거점(A, B, C, D 순).
    pub strongholds: [bool; STRONGHOLDS],
}

impl Default for MatchConfig {
    fn default() -> Self {
        Self { duration_secs: DEFAULT_DURATION_SECS, revive: true, strongholds: [true; STRONGHOLDS] }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 경기 전. 설정을 바꿀 수 있다.
    Lobby,
    Countdown,
    Playing,
    Paused,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    TimeUp,
    AllStrongholds,
    TeamDown,
    /// 심판이 끝냄
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Win(Team),
    Draw,
}

/// 승패를 가른 기준.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecidedBy {
    Strongholds,
    Score,
    /// 거점 수도 점수도 같음
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchResult {
    pub outcome: Outcome,
    pub reason: EndReason,
    pub decided_by: DecidedBy,
    /// [빨강, 파랑]
    pub strongholds: [u8; 2],
    pub scores: [u32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// 한 번도 보고가 없었다.
    Never,
    Live,
    Lost,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Robot {
    pub id: u8,
    pub team: Team,
    pub link: Link,
    pub hp: u16,
    pub max_hp: u16,
    /// 로봇이 지금 보고 있다고 알려 온 표식
    pub marker: Option<MarkerId>,
    pub deaths: u16,
    pub kills: u16,
    pub damage_dealt: u32,
    /// 점령 기여. 게이지를 움직인 판정마다 2씩 는다.
    pub hold: u32,
    last_report: u64,
    /// 로봇 앱이 알려 온 누적값. 경기 중에 늘어난 만큼만 위 값에 더한다.
    reported_kills: u16,
    reported_damage: u32,
}

impl Robot {
    fn new(id: u8, team: Team) -> Self {
        Self {
            id,
            team,
            link: Link::Never,
            hp: 0,
            max_hp: 0,
            marker: None,
            deaths: 0,
            kills: 0,
            damage_dealt: 0,
            hold: 0,
            last_report: 0,
            reported_kills: 0,
            reported_damage: 0,
        }
    }

    /// 기존 앱 `GetScore`.
    pub fn score(&self) -> u32 {
        let score = 100 * i64::from(self.kills) - 50 * i64::from(self.deaths)
            + 2 * i64::from(self.hold)
            + i64::from(self.damage_dealt / 10);
        score.clamp(0, i64::from(u32::MAX)) as u32
    }

    /// 거점을 끌어당길 수 있는 상태인지: 연결돼 있고 쓰러지지 않았다.
    pub fn can_capture(&self) -> bool {
        self.link == Link::Live && self.hp > 0
    }

    fn clear_record(&mut self) {
        self.deaths = 0;
        self.kills = 0;
        self.damage_dealt = 0;
        self.hold = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stronghold {
    pub marker: MarkerId,
    pub enabled: bool,
    /// -100(빨강) … +100(파랑)
    pub progress: f32,
    pub owner: Option<Team>,
    /// 지난 판정에서 끌어당긴 로봇 수 [빨강, 파랑]
    pub pulling: [u8; 2],
}

impl Stronghold {
    fn new(marker: MarkerId, enabled: bool) -> Self {
        Self { marker, enabled, progress: 0.0, owner: None, pulling: [0; 2] }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Started,
    Paused,
    Resumed,
    Finished,
    Captured { marker: MarkerId, team: Team },
    /// 차지하고 있던 팀이 거점을 잃었다.
    Neutralized { marker: MarkerId, from: Team },
    Down { robot: u8 },
    Revived { robot: u8 },
    Joined { robot: u8 },
    LinkLost { robot: u8 },
    LinkBack { robot: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchEvent {
    /// 경기가 시작되고 흐른 시간(초)
    pub at_secs: u32,
    pub kind: EventKind,
}

fn log(events: &mut VecDeque<MatchEvent>, at_secs: u32, kind: EventKind) {
    if events.len() >= EVENT_LOG_LEN {
        events.pop_front();
    }
    events.push_back(MatchEvent { at_secs, kind });
}

/// 로봇 앱이 보내는 누적값이 얼마나 늘었는지. 앱을 다시 켜서 0부터 다시 세면 그 값 전체가 새로 는 것이다.
fn grown<T: Copy + PartialOrd + std::ops::Sub<Output = T>>(now: T, before: T) -> T {
    if now >= before {
        now - before
    } else {
        now
    }
}

/// 경기 한 판. 심판 화면은 이것을 복사해서 그리기만 한다.
#[derive(Debug, Clone)]
pub struct Match {
    config: MatchConfig,
    phase: Phase,
    robots: [Robot; MAX_ROBOTS],
    strongholds: [Stronghold; STRONGHOLDS],
    /// 지금까지 한 판정 횟수. 경기 시간은 이것으로 센다.
    ticks: u32,
    /// 아직 판정으로 바꾸지 못한 시간
    tick_debt: u64,
    countdown_left: u64,
    last_now: Option<u64>,
    result: Option<MatchResult>,
    events: VecDeque<MatchEvent>,
    rejected: u64,
    revision: u64,
}

impl Default for Match {
    fn default() -> Self {
        Self::new(MatchConfig::default())
    }
}

impl Match {
    pub fn new(config: MatchConfig) -> Self {
        let robots = std::array::from_fn(|i| {
            let id = i as u8 + 1;
            Robot::new(id, Team::of_robot(id).expect("1-8번은 모두 팀이 있다"))
        });
        let strongholds =
            std::array::from_fn(|i| Stronghold::new(MarkerId::ALL[i], config.strongholds[i]));
        Self {
            config,
            phase: Phase::Lobby,
            robots,
            strongholds,
            ticks: 0,
            tick_debt: 0,
            countdown_left: 0,
            last_now: None,
            result: None,
            events: VecDeque::with_capacity(EVENT_LOG_LEN),
            rejected: 0,
            revision: 0,
        }
    }

    pub fn config(&self) -> MatchConfig {
        self.config
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn robots(&self) -> &[Robot; MAX_ROBOTS] {
        &self.robots
    }

    pub fn strongholds(&self) -> &[Stronghold; STRONGHOLDS] {
        &self.strongholds
    }

    pub fn result(&self) -> Option<MatchResult> {
        self.result
    }

    pub fn events(&self) -> impl DoubleEndedIterator<Item = &MatchEvent> + ExactSizeIterator {
        self.events.iter()
    }

    /// 번호가 1-8이 아니어서 버린 보고 수
    pub fn rejected(&self) -> u64 {
        self.rejected
    }

    /// 화면에 보이는 것이 바뀔 때마다 는다. 화면을 다시 그릴지 정하는 데 쓴다.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn total_ticks(&self) -> u32 {
        self.config.duration_secs.saturating_mul(TICKS_PER_SEC)
    }

    pub fn elapsed_secs(&self) -> u32 {
        self.ticks / TICKS_PER_SEC
    }

    /// 남은 시간(초). 올림이라 0이 보이면 정말 끝난 것이다.
    pub fn remaining_secs(&self) -> u32 {
        self.total_ticks().saturating_sub(self.ticks).div_ceil(TICKS_PER_SEC)
    }

    /// 카운트다운에 보여 줄 숫자(3, 2, 1). 카운트다운 중이 아니면 0.
    pub fn countdown_secs(&self) -> u32 {
        if self.phase == Phase::Countdown {
            self.countdown_left.div_ceil(1_000).max(1) as u32
        } else {
            0
        }
    }

    pub fn team_score(&self, team: Team) -> u32 {
        self.robots.iter().filter(|r| r.team == team).map(Robot::score).sum()
    }

    pub fn strongholds_held(&self, team: Team) -> u8 {
        self.strongholds.iter().filter(|s| s.enabled && s.owner == Some(team)).count() as u8
    }

    /// 설정은 경기 전에만 바꿀 수 있다.
    pub fn set_config(&mut self, config: MatchConfig) -> bool {
        if self.phase != Phase::Lobby {
            return false;
        }
        if self.config != config {
            self.config = config;
            self.clear_board();
            self.revision += 1;
        }
        true
    }

    fn clear_board(&mut self) {
        for (i, stronghold) in self.strongholds.iter_mut().enumerate() {
            *stronghold = Stronghold::new(MarkerId::ALL[i], self.config.strongholds[i]);
        }
        for robot in &mut self.robots {
            robot.clear_record();
        }
        self.ticks = 0;
        self.tick_debt = 0;
        self.result = None;
        self.events.clear();
    }

    /// 경기 전 → 카운트다운. 끝난 경기는 [`Match::reset`]을 먼저 해야 다시 시작된다.
    pub fn start(&mut self) -> bool {
        if self.phase != Phase::Lobby {
            return false;
        }
        self.clear_board();
        self.phase = Phase::Countdown;
        self.countdown_left = COUNTDOWN_MS;
        self.revision += 1;
        true
    }

    /// 경기 중 ↔ 일시정지. 카운트다운 중이면 시작을 취소한다.
    pub fn toggle_pause(&mut self) -> bool {
        let (next, event) = match self.phase {
            Phase::Playing => (Phase::Paused, Some(EventKind::Paused)),
            Phase::Paused => (Phase::Playing, Some(EventKind::Resumed)),
            Phase::Countdown => (Phase::Lobby, None),
            Phase::Lobby | Phase::Finished => return false,
        };
        self.phase = next;
        if let Some(kind) = event {
            let at = self.elapsed_secs();
            log(&mut self.events, at, kind);
        }
        self.revision += 1;
        true
    }

    /// 심판이 경기를 끝낸다. 지금까지의 결과로 승패를 낸다.
    pub fn stop(&mut self) -> bool {
        match self.phase {
            Phase::Playing | Phase::Paused => {
                self.finish(EndReason::Stopped);
                true
            }
            Phase::Countdown => self.toggle_pause(),
            Phase::Lobby | Phase::Finished => false,
        }
    }

    /// 새 경기 준비. 점수·거점·기록을 지운다. 연결된 로봇과 설정은 그대로 둔다.
    pub fn reset(&mut self) {
        self.clear_board();
        self.phase = Phase::Lobby;
        self.revision += 1;
    }

    /// 로봇 앱이 보낸 보고를 반영한다. 번호가 1-8이 아니면 버리고 `false`.
    pub fn report(&mut self, now: u64, report: &RobotReport) -> bool {
        let Some(index) = usize::from(report.robot_id).checked_sub(1).filter(|i| *i < MAX_ROBOTS)
        else {
            self.rejected += 1;
            return false;
        };
        let in_match = matches!(self.phase, Phase::Playing | Phase::Paused);
        let at = self.elapsed_secs();
        let robot = &mut self.robots[index];
        let before = *robot;

        let max_hp = if report.max_hp == 0 { report.hp.max(1) } else { report.max_hp };
        let hp = report.hp.min(max_hp);
        match robot.link {
            Link::Never => log(&mut self.events, at, EventKind::Joined { robot: robot.id }),
            Link::Lost | Link::Live => {
                if robot.link == Link::Lost {
                    log(&mut self.events, at, EventKind::LinkBack { robot: robot.id });
                }
                if in_match {
                    robot.kills =
                        robot.kills.saturating_add(grown(report.kills, robot.reported_kills));
                    robot.damage_dealt = robot
                        .damage_dealt
                        .saturating_add(grown(report.damage_dealt, robot.reported_damage));
                    if robot.hp > 0 && hp == 0 {
                        robot.deaths = robot.deaths.saturating_add(1);
                        log(&mut self.events, at, EventKind::Down { robot: robot.id });
                    } else if robot.hp == 0 && hp > 0 {
                        log(&mut self.events, at, EventKind::Revived { robot: robot.id });
                    }
                }
            }
        }
        robot.link = Link::Live;
        robot.hp = hp;
        robot.max_hp = max_hp;
        robot.marker = report.marker;
        robot.reported_kills = report.kills;
        robot.reported_damage = report.damage_dealt;
        robot.last_report = now;

        let unchanged = Robot { last_report: before.last_report, ..*robot } == before;
        if !unchanged {
            self.revision += 1;
        }
        true
    }

    /// 시간을 `now`(1/1000초)까지 진행한다. 자주 불러도 되고 드물게 불러도 결과가 같다.
    /// 처음 부른 때가 기준이 된다.
    pub fn advance(&mut self, now: u64) {
        let dt = self.last_now.map_or(0, |prev| now.saturating_sub(prev));
        self.last_now = Some(now);

        let at = self.elapsed_secs();
        for robot in &mut self.robots {
            if robot.link == Link::Live && now.saturating_sub(robot.last_report) > LINK_LOST_MS {
                robot.link = Link::Lost;
                robot.marker = None;
                log(&mut self.events, at, EventKind::LinkLost { robot: robot.id });
                self.revision += 1;
            }
        }

        match self.phase {
            Phase::Countdown => {
                if dt >= self.countdown_left {
                    let left_over = dt - self.countdown_left;
                    self.countdown_left = 0;
                    self.phase = Phase::Playing;
                    log(&mut self.events, 0, EventKind::Started);
                    self.revision += 1;
                    self.play(left_over);
                } else {
                    let shown = self.countdown_secs();
                    self.countdown_left -= dt;
                    if self.countdown_secs() != shown {
                        self.revision += 1;
                    }
                }
            }
            Phase::Playing => self.play(dt),
            Phase::Lobby | Phase::Paused | Phase::Finished => {}
        }
    }

    fn play(&mut self, dt: u64) {
        self.tick_debt += dt;
        while self.phase == Phase::Playing && self.tick_debt >= JUDGE_TICK_MS {
            self.tick_debt -= JUDGE_TICK_MS;
            self.tick();
        }
    }

    /// 판정 한 번(0.2초 분량).
    fn tick(&mut self) {
        self.ticks += 1;
        self.revision += 1;
        if self.team_down() {
            return self.finish(EndReason::TeamDown);
        }
        self.pull_strongholds();
        if self.all_held_by_one_team() {
            return self.finish(EndReason::AllStrongholds);
        }
        if self.ticks >= self.total_ticks() {
            self.finish(EndReason::TimeUp);
        }
    }

    /// 기존 앱 `StrongholdUpdate`. 끌어당기는 로봇 하나하나에 대해 차례로 계산한다.
    fn pull_strongholds(&mut self) {
        let at = self.ticks / TICKS_PER_SEC;
        let Self { robots, strongholds, events, .. } = self;
        for stronghold in strongholds.iter_mut().filter(|s| s.enabled) {
            stronghold.pulling = [0; 2];
            for robot in robots.iter_mut() {
                if !robot.can_capture() || robot.marker != Some(stronghold.marker) {
                    continue;
                }
                stronghold.pulling[robot.team.index()] += 1;
                let at_end = match robot.team {
                    Team::Blue => {
                        if stronghold.progress < MAX_PROGRESS {
                            stronghold.progress += UNIT_PROGRESS;
                        }
                        stronghold.progress >= MAX_PROGRESS
                    }
                    Team::Red => {
                        if stronghold.progress > -MAX_PROGRESS {
                            stronghold.progress -= UNIT_PROGRESS;
                        }
                        stronghold.progress <= -MAX_PROGRESS
                    }
                };
                if !at_end {
                    robot.hold += 2;
                }

                let side = if stronghold.progress > 0.0 { Team::Blue } else { Team::Red };
                match stronghold.owner {
                    None if stronghold.progress.abs() >= MAX_PROGRESS => {
                        stronghold.owner = Some(side);
                        let kind = EventKind::Captured { marker: stronghold.marker, team: side };
                        log(events, at, kind);
                    }
                    Some(owner) if stronghold.progress != 0.0 && owner != side => {
                        stronghold.owner = None;
                        let kind = EventKind::Neutralized { marker: stronghold.marker, from: owner };
                        log(events, at, kind);
                    }
                    _ => {}
                }
                stronghold.progress = stronghold.progress.clamp(-MAX_PROGRESS, MAX_PROGRESS);
            }
        }
    }

    /// 기존 앱 `StrongHoldAllHold`의 판정 부분.
    fn all_held_by_one_team(&self) -> bool {
        let mut enabled = self.strongholds.iter().filter(|s| s.enabled).peekable();
        let Some(first) = enabled.peek().map(|s| s.owner) else {
            return false;
        };
        first.is_some() && enabled.all(|s| s.owner == first)
    }

    /// 기존 앱 `JudgeTeamDead`: 부활이 꺼져 있고 거점이 하나도 없을 때만 본다.
    /// 연결이 끊긴 로봇은 마지막 체력으로 센다(잠깐 끊겼다고 경기가 끝나면 안 된다).
    fn team_down(&self) -> bool {
        if self.config.revive || self.strongholds.iter().any(|s| s.enabled) {
            return false;
        }
        let standing = |team: Team| {
            let mut joined = self.robots.iter().filter(|r| r.team == team && r.link != Link::Never);
            let any = joined.clone().next().is_some();
            (any, joined.any(|r| r.hp > 0))
        };
        let (red_joined, red_up) = standing(Team::Red);
        let (blue_joined, blue_up) = standing(Team::Blue);
        red_joined && blue_joined && (!red_up || !blue_up)
    }

    fn finish(&mut self, reason: EndReason) {
        let strongholds = [self.strongholds_held(Team::Red), self.strongholds_held(Team::Blue)];
        let scores = [self.team_score(Team::Red), self.team_score(Team::Blue)];
        let leader = |red: u64, blue: u64| match red.cmp(&blue) {
            std::cmp::Ordering::Greater => Some(Team::Red),
            std::cmp::Ordering::Less => Some(Team::Blue),
            std::cmp::Ordering::Equal => None,
        };
        let by_strongholds = leader(strongholds[0].into(), strongholds[1].into());
        let by_score = leader(scores[0].into(), scores[1].into());
        let (outcome, decided_by) = match (by_strongholds, by_score) {
            (Some(team), _) => (Outcome::Win(team), DecidedBy::Strongholds),
            (None, Some(team)) => (Outcome::Win(team), DecidedBy::Score),
            (None, None) => (Outcome::Draw, DecidedBy::Nothing),
        };
        self.result = Some(MatchResult { outcome, reason, decided_by, strongholds, scores });
        self.phase = Phase::Finished;
        let at = self.elapsed_secs();
        log(&mut self.events, at, EventKind::Finished);
        self.revision += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNTDOWN: f64 = COUNTDOWN_MS as f64 / 1000.0;

    fn seen(id: u8, marker: Option<MarkerId>) -> RobotReport {
        RobotReport { robot_id: id, hp: 100, max_hp: 100, marker, kills: 0, damage_dealt: 0 }
    }

    /// 시계를 들고 다니며 경기를 진행시키는 시험 도우미.
    struct Table {
        game: Match,
        /// 1/1000초
        now: u64,
        /// 매 걸음마다 다시 보내는 보고(실제 로봇 앱처럼 주기적으로 알려 준다)
        holding: Vec<RobotReport>,
    }

    impl Table {
        fn new(config: MatchConfig) -> Self {
            let mut game = Match::new(config);
            game.advance(0);
            Self { game, now: 0, holding: Vec::new() }
        }

        fn started(config: MatchConfig) -> Self {
            let mut table = Self::new(config);
            assert!(table.game.start());
            table.run(COUNTDOWN);
            assert_eq!(table.game.phase(), Phase::Playing);
            table
        }

        fn hold(&mut self, report: RobotReport) {
            self.holding.retain(|r| r.robot_id != report.robot_id);
            self.holding.push(report);
            self.game.report(self.now, &report);
        }

        fn silence(&mut self, id: u8) {
            self.holding.retain(|r| r.robot_id != id);
        }

        /// 0.1초씩 `secs`만큼 진행한다.
        fn run(&mut self, secs: f64) {
            let steps = (secs * 10.0).round() as u32;
            for _ in 0..steps {
                self.now += 100;
                for report in &self.holding {
                    self.game.report(self.now, report);
                }
                self.game.advance(self.now);
            }
        }

        fn stronghold(&self, marker: MarkerId) -> Stronghold {
            self.game.strongholds()[marker.index()]
        }

        fn robot(&self, id: u8) -> Robot {
            self.game.robots()[usize::from(id) - 1]
        }
    }

    fn only(markers: &[MarkerId]) -> MatchConfig {
        let mut strongholds = [false; STRONGHOLDS];
        for marker in markers {
            strongholds[marker.index()] = true;
        }
        MatchConfig { strongholds, ..MatchConfig::default() }
    }

    #[test]
    fn teams_are_decided_in_one_place() {
        assert_eq!(Team::of_robot(1), Some(Team::Red));
        assert_eq!(Team::of_robot(4), Some(Team::Red));
        assert_eq!(Team::of_robot(5), Some(Team::Blue));
        assert_eq!(Team::of_robot(8), Some(Team::Blue));
        assert_eq!(Team::of_robot(0), None);
        assert_eq!(Team::of_robot(9), None);
        let game = Match::default();
        assert_eq!(game.robots().iter().filter(|r| r.team == Team::Red).count(), TEAM_SIZE);
        assert_eq!(game.robots().iter().filter(|r| r.team == Team::Blue).count(), TEAM_SIZE);
    }

    #[test]
    fn one_robot_takes_a_stronghold_in_ten_seconds() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(5, Some(MarkerId::A)));
        table.run(9.8);
        assert_eq!(table.stronghold(MarkerId::A).progress, 98.0);
        assert_eq!(table.stronghold(MarkerId::A).owner, None);
        table.run(0.2);
        assert_eq!(table.stronghold(MarkerId::A).progress, 100.0);
        assert_eq!(table.stronghold(MarkerId::A).owner, Some(Team::Blue));
        // 끝에 닿은 판정은 기여로 치지 않는다(기존 앱과 같다): 49번 × 2
        assert_eq!(table.robot(5).hold, 98);
        assert_eq!(table.robot(5).score(), 196);
        // 끝에 닿은 뒤에는 더 보고 있어도 점수가 안 는다.
        table.run(5.0);
        assert_eq!(table.robot(5).hold, 98);
        assert_eq!(table.stronghold(MarkerId::A).pulling, [0, 1]);
    }

    #[test]
    fn owner_keeps_the_stronghold_until_the_gauge_crosses_the_middle() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(5, Some(MarkerId::A)));
        table.run(10.0);
        table.hold(seen(5, None));
        table.hold(seen(1, Some(MarkerId::A)));
        table.run(10.0);
        assert_eq!(table.stronghold(MarkerId::A).progress, 0.0);
        assert_eq!(table.stronghold(MarkerId::A).owner, Some(Team::Blue), "가운데까지는 아직 파랑 것");
        table.run(0.2);
        assert_eq!(table.stronghold(MarkerId::A).owner, None);
        table.run(9.8);
        assert_eq!(table.stronghold(MarkerId::A).progress, -100.0);
        assert_eq!(table.stronghold(MarkerId::A).owner, Some(Team::Red));
        let kinds: Vec<_> = table.game.events().map(|e| e.kind).collect();
        assert!(kinds.contains(&EventKind::Captured { marker: MarkerId::A, team: Team::Blue }));
        assert!(kinds.contains(&EventKind::Neutralized { marker: MarkerId::A, from: Team::Blue }));
        assert!(kinds.contains(&EventKind::Captured { marker: MarkerId::A, team: Team::Red }));
    }

    #[test]
    fn equal_pull_holds_the_gauge_and_more_robots_pull_faster() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(1, Some(MarkerId::A)));
        table.hold(seen(5, Some(MarkerId::A)));
        table.run(5.0);
        assert_eq!(table.stronghold(MarkerId::A).progress, 0.0);
        assert_eq!(table.stronghold(MarkerId::A).pulling, [1, 1]);

        table.hold(seen(6, Some(MarkerId::A)));
        table.hold(seen(7, Some(MarkerId::A)));
        // 파랑 3 대 빨강 1 → 판정마다 +4, 1초에 +20
        table.run(2.0);
        assert_eq!(table.stronghold(MarkerId::A).progress, 40.0);
    }

    #[test]
    fn taking_every_stronghold_ends_the_match_at_once() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::C]));
        table.hold(seen(1, Some(MarkerId::A)));
        table.hold(seen(2, Some(MarkerId::C)));
        // 꺼 둔 거점은 봐도 소용없다.
        table.hold(seen(5, Some(MarkerId::B)));
        table.run(10.0);
        assert_eq!(table.game.phase(), Phase::Finished);
        let result = table.game.result().unwrap();
        assert_eq!(result.reason, EndReason::AllStrongholds);
        assert_eq!(result.outcome, Outcome::Win(Team::Red));
        assert_eq!(result.decided_by, DecidedBy::Strongholds);
        assert_eq!(result.strongholds, [2, 0]);
        assert_eq!(table.stronghold(MarkerId::B).progress, 0.0);
        assert_eq!(table.game.remaining_secs(), DEFAULT_DURATION_SECS - 10);
    }

    #[test]
    fn time_up_is_decided_by_strongholds_then_score_then_draw() {
        let short = |markers: &[MarkerId]| MatchConfig { duration_secs: 20, ..only(markers) };

        // 거점 수: 파랑 1, 빨강 0
        let mut table = Table::started(short(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(5, Some(MarkerId::A)));
        table.hold(seen(1, Some(MarkerId::B)));
        table.run(8.0);
        table.hold(seen(1, None));
        table.run(12.0);
        let result = table.game.result().unwrap();
        assert_eq!(result.reason, EndReason::TimeUp);
        assert_eq!((result.outcome, result.decided_by), (Outcome::Win(Team::Blue), DecidedBy::Strongholds));

        // 거점 수가 같으면 점수: 빨강이 더 오래 끌어당겼다.
        let mut table = Table::started(short(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(1, Some(MarkerId::A)));
        table.run(6.0);
        table.hold(seen(5, Some(MarkerId::B)));
        table.run(3.0);
        table.hold(seen(1, None));
        table.hold(seen(5, None));
        table.run(11.0);
        let result = table.game.result().unwrap();
        assert_eq!(result.strongholds, [0, 0]);
        assert!(result.scores[0] > result.scores[1]);
        assert_eq!((result.outcome, result.decided_by), (Outcome::Win(Team::Red), DecidedBy::Score));

        // 아무 일도 없으면 무승부
        let mut table = Table::started(short(&[MarkerId::A]));
        table.run(20.0);
        let result = table.game.result().unwrap();
        assert_eq!((result.outcome, result.decided_by), (Outcome::Draw, DecidedBy::Nothing));
        assert_eq!(table.game.remaining_secs(), 0);
    }

    #[test]
    fn the_clock_counts_time_not_calls() {
        let config = MatchConfig { duration_secs: 60, ..only(&[MarkerId::A, MarkerId::B]) };
        let mut often = Match::new(config);
        let mut rarely = Match::new(config);
        for game in [&mut often, &mut rarely] {
            game.report(0, &seen(5, Some(MarkerId::A)));
            game.advance(0);
            assert!(game.start());
        }
        // 한쪽은 0.01초마다, 다른 쪽은 2초에 한 번 부른다. 보고는 둘 다 1초에 한 번.
        for i in 1..=2000u64 {
            let now = i * 10;
            if i % 100 == 0 {
                often.report(now, &seen(5, Some(MarkerId::A)));
                rarely.report(now, &seen(5, Some(MarkerId::A)));
            }
            often.advance(now);
            if i % 200 == 0 {
                rarely.advance(now);
            }
        }
        // 20초 중 3초는 카운트다운, 17초 경기
        for game in [&often, &rarely] {
            assert_eq!(game.elapsed_secs(), 17);
            assert_eq!(game.remaining_secs(), 43);
            assert_eq!(game.strongholds()[0].progress, 100.0);
            assert_eq!(game.robots()[4].hold, 98);
        }
    }

    #[test]
    fn pause_freezes_the_clock_and_the_gauges() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(5, Some(MarkerId::A)));
        table.run(2.0);
        assert!(table.game.toggle_pause());
        assert_eq!(table.game.phase(), Phase::Paused);
        table.run(30.0);
        assert_eq!(table.game.elapsed_secs(), 2);
        assert_eq!(table.stronghold(MarkerId::A).progress, 20.0);
        assert!(table.game.toggle_pause());
        table.run(1.0);
        assert_eq!(table.game.elapsed_secs(), 3);
        assert_eq!(table.stronghold(MarkerId::A).progress, 30.0);
    }

    #[test]
    fn a_finished_match_does_not_restart_or_keep_scoring() {
        let mut table = Table::started(MatchConfig { duration_secs: 5, ..only(&[MarkerId::A, MarkerId::B]) });
        table.hold(seen(5, Some(MarkerId::A)));
        table.run(5.0);
        assert_eq!(table.game.phase(), Phase::Finished);
        let score = table.game.team_score(Team::Blue);
        assert!(!table.game.start(), "끝난 경기는 새 경기 준비를 해야 다시 시작된다");
        assert!(!table.game.toggle_pause());
        table.run(30.0);
        assert_eq!(table.game.team_score(Team::Blue), score);
        assert_eq!(table.game.remaining_secs(), 0);

        table.game.reset();
        assert_eq!(table.game.phase(), Phase::Lobby);
        assert_eq!(table.game.team_score(Team::Blue), 0);
        assert_eq!(table.stronghold(MarkerId::A).progress, 0.0);
        assert_eq!(table.game.result(), None);
        assert_eq!(table.robot(5).link, Link::Live, "연결된 로봇은 그대로 남는다");
        assert!(table.game.start());
    }

    #[test]
    fn a_silent_robot_is_dropped_from_the_stronghold() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(5, Some(MarkerId::A)));
        table.run(2.0);
        table.silence(5);
        table.run(10.0);
        assert_eq!(table.robot(5).link, Link::Lost);
        assert_eq!(table.robot(5).marker, None);
        // 끊긴 뒤 LINK_LOST_MS 동안만 더 당겨진다.
        let progress = table.stronghold(MarkerId::A).progress;
        let slack = 10.0 * LINK_LOST_MS as f32 / 1000.0 + 2.0;
        assert!((20.0..=20.0 + slack).contains(&progress), "{progress}");
        assert_eq!(table.stronghold(MarkerId::A).pulling, [0, 0]);

        table.hold(seen(5, Some(MarkerId::A)));
        assert_eq!(table.robot(5).link, Link::Live);
        let kinds: Vec<_> = table.game.events().map(|e| e.kind).collect();
        assert!(kinds.contains(&EventKind::LinkLost { robot: 5 }));
        assert!(kinds.contains(&EventKind::LinkBack { robot: 5 }));
    }

    #[test]
    fn a_downed_robot_cannot_pull_and_its_fall_costs_points() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(1, Some(MarkerId::A)));
        table.run(3.0);
        assert_eq!(table.robot(1).score(), 60);
        table.hold(RobotReport { hp: 0, ..seen(1, Some(MarkerId::A)) });
        table.run(3.0);
        assert_eq!(table.stronghold(MarkerId::A).progress, -30.0);
        assert_eq!(table.robot(1).deaths, 1);
        assert_eq!(table.robot(1).score(), 10);
        // 다시 일어나면 또 당길 수 있고, 쓰러짐은 한 번만 센다.
        table.hold(seen(1, Some(MarkerId::A)));
        table.run(1.0);
        assert_eq!(table.stronghold(MarkerId::A).progress, -40.0);
        assert_eq!(table.robot(1).deaths, 1);
        // 점수는 0 밑으로 내려가지 않는다.
        let mut robot = table.robot(2);
        robot.deaths = 3;
        assert_eq!(robot.score(), 0);
    }

    #[test]
    fn falls_and_kills_before_the_match_do_not_count() {
        let mut table = Table::new(only(&[MarkerId::A]));
        table.hold(RobotReport { kills: 4, damage_dealt: 900, ..seen(5, None) });
        table.hold(RobotReport { hp: 0, ..seen(1, None) });
        table.hold(seen(1, None));
        table.run(1.0);
        assert!(table.game.start());
        table.run(COUNTDOWN + 1.0);
        assert_eq!((table.robot(5).kills, table.robot(5).damage_dealt), (0, 0));
        assert_eq!(table.robot(1).deaths, 0);

        table.hold(RobotReport { kills: 5, damage_dealt: 1050, ..seen(5, None) });
        assert_eq!((table.robot(5).kills, table.robot(5).damage_dealt), (1, 150));
        assert_eq!(table.robot(5).score(), 115);
        // 로봇 앱을 다시 켜서 0부터 다시 세도 이미 얻은 점수는 줄지 않는다.
        table.hold(RobotReport { kills: 0, damage_dealt: 0, ..seen(5, None) });
        table.hold(RobotReport { kills: 1, damage_dealt: 40, ..seen(5, None) });
        assert_eq!((table.robot(5).kills, table.robot(5).damage_dealt), (2, 190));
    }

    #[test]
    fn a_wiped_team_ends_the_match_only_without_revive_and_strongholds() {
        let down = |table: &mut Table| {
            table.hold(seen(5, None));
            table.hold(seen(1, None));
            table.run(1.0);
            table.hold(RobotReport { hp: 0, ..seen(1, None) });
            table.run(1.0);
        };

        let mut table = Table::started(MatchConfig { revive: false, ..only(&[]) });
        down(&mut table);
        assert_eq!(table.game.phase(), Phase::Finished);
        assert_eq!(table.game.result().unwrap().reason, EndReason::TeamDown);

        let mut table = Table::started(MatchConfig { revive: true, ..only(&[]) });
        down(&mut table);
        assert_eq!(table.game.phase(), Phase::Playing, "부활이 켜져 있으면 전멸로 끝나지 않는다");

        let mut table = Table::started(MatchConfig { revive: false, ..only(&[MarkerId::A]) });
        down(&mut table);
        assert_eq!(table.game.phase(), Phase::Playing, "거점이 있으면 전멸로 끝나지 않는다");

        // 상대 팀이 한 대도 없으면(혼자 시험할 때) 끝내지 않는다.
        let mut table = Table::started(MatchConfig { revive: false, ..only(&[]) });
        table.hold(RobotReport { hp: 0, ..seen(1, None) });
        table.run(2.0);
        assert_eq!(table.game.phase(), Phase::Playing);
    }

    #[test]
    fn reports_with_a_wrong_number_are_dropped_and_counted() {
        let mut game = Match::default();
        assert!(!game.report(0, &seen(0, None)));
        assert!(!game.report(0, &seen(9, None)));
        assert!(game.report(0, &seen(8, None)));
        assert_eq!(game.rejected(), 2);
        assert_eq!(game.robots().iter().filter(|r| r.link == Link::Live).count(), 1);
    }

    #[test]
    fn odd_health_values_are_made_safe() {
        let mut game = Match::default();
        game.report(0, &RobotReport { hp: 500, ..seen(1, None) });
        assert_eq!((game.robots()[0].hp, game.robots()[0].max_hp), (100, 100));
        game.report(0, &RobotReport { hp: 30, max_hp: 0, ..seen(2, None) });
        assert_eq!((game.robots()[1].hp, game.robots()[1].max_hp), (30, 30));
    }

    #[test]
    fn countdown_comes_first_and_can_be_cancelled() {
        let mut table = Table::new(only(&[MarkerId::A]));
        table.hold(seen(5, Some(MarkerId::A)));
        assert!(table.game.start());
        assert_eq!(table.game.countdown_secs(), 3);
        table.run(1.5);
        assert_eq!((table.game.phase(), table.game.countdown_secs()), (Phase::Countdown, 2));
        assert_eq!(table.stronghold(MarkerId::A).progress, 0.0, "카운트다운 중에는 점령되지 않는다");
        assert!(table.game.toggle_pause());
        assert_eq!(table.game.phase(), Phase::Lobby);

        assert!(table.game.start());
        table.run(COUNTDOWN + 1.0);
        assert_eq!(table.game.phase(), Phase::Playing);
        assert_eq!(table.game.elapsed_secs(), 1);
        assert_eq!(table.game.countdown_secs(), 0);
    }

    #[test]
    fn settings_are_locked_once_the_match_starts() {
        let mut game = Match::default();
        let short = MatchConfig { duration_secs: 60, ..only(&[MarkerId::A]) };
        assert!(game.set_config(short));
        assert_eq!(game.remaining_secs(), 60);
        assert!(!game.strongholds()[1].enabled);
        assert!(game.start());
        assert!(!game.set_config(MatchConfig::default()));
        assert_eq!(game.config(), short);
    }

    #[test]
    fn stopping_early_still_gives_a_result() {
        let mut table = Table::started(only(&[MarkerId::A, MarkerId::B]));
        table.hold(seen(1, Some(MarkerId::A)));
        table.run(10.0);
        assert!(table.game.stop());
        let result = table.game.result().unwrap();
        assert_eq!(result.reason, EndReason::Stopped);
        assert_eq!(result.outcome, Outcome::Win(Team::Red));
        assert!(!table.game.stop());
    }

    #[test]
    fn the_event_log_never_grows_past_its_limit() {
        let mut table = Table::started(only(&[MarkerId::A]));
        for _ in 0..40 {
            table.game.toggle_pause();
        }
        assert_eq!(table.game.events().len(), EVENT_LOG_LEN);
        assert_eq!(table.game.events().last().unwrap().kind, EventKind::Resumed);
    }

    #[test]
    fn the_screen_is_only_told_to_redraw_when_something_changed() {
        let mut table = Table::new(MatchConfig::default());
        table.hold(seen(5, Some(MarkerId::A)));
        let before = table.game.revision();
        // 경기 전, 같은 보고가 계속 와도 바뀐 것이 없다.
        table.run(5.0);
        assert_eq!(table.game.revision(), before);
        table.hold(seen(5, None));
        assert!(table.game.revision() > before);
    }
}
