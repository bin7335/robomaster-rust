//! 심판실: 보고를 받고 시계를 돌려 경기를 진행한다. 화면은 여기서 내놓는 사본만 본다.
//!
//! 일하는 줄은 둘이다. 하나는 UDP 보고를 기다렸다가 넘기기만 하고, 다른 하나(심판)가 그 보고와
//! 화면에서 온 명령을 차례로 처리하며 시계를 돌린다. 화면은 내용이 바뀔 때만 깨운다.

use crate::demo;
use robomaster_core::battle::{Match, MatchConfig, Phase, JUDGE_TICK_MS, LINK_LOST_MS, MAX_ROBOTS};
use robomaster_core::protocol::RobotReport;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// 아직 처리하지 못한 보고를 쌓아 두는 한도. 넘치면 버리고 센다.
const INBOX: usize = 256;
/// 보고 하나는 100바이트 남짓이다. 이보다 큰 것은 보고가 아니다.
const MAX_REPORT_BYTES: usize = 512;
/// 번호가 겹쳤다는 표시를 마지막으로 겹친 뒤 이만큼 더 보여 준다.
const CLASH_SHOWN_MS: u64 = 3_000;
/// 받은 보고 수 같은 숫자만 바뀌었을 때 화면을 고치는 간격
const COUNTERS_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Start,
    TogglePause,
    Stop,
    Reset,
    Configure(MatchConfig),
}

/// 보고가 어디서 오는지
pub enum Source {
    /// 로봇 없이 대본으로. `speed`배 빠르게 돌린다.
    Demo { speed: u32 },
    Udp(SocketAddr),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listen {
    Demo,
    Bound(SocketAddr),
    /// 포트를 열지 못했다. 보고를 받을 수 없으니 화면에 크게 알린다.
    Failed { addr: SocketAddr, why: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetStatus {
    pub listen: Listen,
    pub packets: u64,
    /// 보고로 읽히지 않은 것
    pub unreadable: u64,
    /// 밀려서 버린 것
    pub dropped: u64,
    /// 같은 번호의 보고가 두 곳에서 오고 있다.
    pub clash: [bool; MAX_ROBOTS],
}

/// 화면에 넘기는 사본
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub game: Match,
    pub net: NetStatus,
}

enum Msg {
    Command(Command),
    Report(SocketAddr, RobotReport),
    Unreadable,
}

pub fn parse(bytes: &[u8]) -> Option<RobotReport> {
    serde_json::from_slice(bytes).ok()
}

/// 심판 책상. 시계와 통신 없이 "무엇이 들어오면 어떻게 되는가"만 다룬다.
struct Desk {
    game: Match,
    /// 번호마다 마지막으로 보고를 보낸 곳과 그 시각
    senders: [Option<(SocketAddr, u64)>; MAX_ROBOTS],
    clash_at: [Option<u64>; MAX_ROBOTS],
    packets: u64,
    unreadable: u64,
}

impl Desk {
    fn new(config: MatchConfig) -> Self {
        Self {
            game: Match::new(config),
            senders: [None; MAX_ROBOTS],
            clash_at: [None; MAX_ROBOTS],
            packets: 0,
            unreadable: 0,
        }
    }

    fn handle(&mut self, now: u64, msg: Msg) {
        match msg {
            Msg::Command(command) => self.command(command),
            Msg::Report(from, report) => self.report(now, from, &report),
            Msg::Unreadable => self.unreadable += 1,
        }
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Start => {
                self.game.start();
            }
            Command::TogglePause => {
                self.game.toggle_pause();
            }
            Command::Stop => {
                self.game.stop();
            }
            Command::Reset => self.game.reset(),
            Command::Configure(config) => {
                self.game.set_config(config);
            }
        }
    }

    fn report(&mut self, now: u64, from: SocketAddr, report: &RobotReport) {
        self.packets += 1;
        if !self.game.report(now, report) {
            return;
        }
        let slot = usize::from(report.robot_id) - 1;
        if let Some((before, at)) = self.senders[slot] {
            if before != from && now.saturating_sub(at) <= LINK_LOST_MS {
                self.clash_at[slot] = Some(now);
            }
        }
        self.senders[slot] = Some((from, now));
    }

    fn clash(&self, now: u64) -> [bool; MAX_ROBOTS] {
        self.clash_at.map(|at| at.is_some_and(|at| now.saturating_sub(at) < CLASH_SHOWN_MS))
    }
}

fn lock(shared: &Mutex<Snapshot>) -> MutexGuard<'_, Snapshot> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 화면이 쥐고 있는 손잡이
pub struct Judge {
    shared: Arc<Mutex<Snapshot>>,
    tx: SyncSender<Msg>,
}

impl Judge {
    /// `wake`는 화면에 보일 것이 바뀔 때마다 불린다.
    pub fn spawn(source: Source, config: MatchConfig, wake: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = sync_channel(INBOX);
        let dropped = Arc::new(AtomicU64::new(0));
        let (listen, demo_speed) = match source {
            Source::Demo { speed } => (Listen::Demo, Some(speed.max(1))),
            Source::Udp(addr) => match UdpSocket::bind(addr) {
                Ok(socket) => {
                    let bound = socket.local_addr().unwrap_or(addr);
                    let (tx, dropped) = (tx.clone(), dropped.clone());
                    std::thread::Builder::new()
                        .name("reports".into())
                        .spawn(move || receive(&socket, &tx, &dropped))
                        .expect("보고 받는 줄을 만들 수 있어야 한다");
                    (Listen::Bound(bound), None)
                }
                Err(e) => (Listen::Failed { addr, why: e.to_string() }, None),
            },
        };

        let desk = Desk::new(config);
        let net =
            NetStatus { listen, packets: 0, unreadable: 0, dropped: 0, clash: [false; MAX_ROBOTS] };
        let shared = Arc::new(Mutex::new(Snapshot { game: desk.game.clone(), net: net.clone() }));
        let room = Room { desk, rx, shared: shared.clone(), net, dropped, wake: Box::new(wake) };
        std::thread::Builder::new()
            .name("judge".into())
            .spawn(move || room.run(demo_speed))
            .expect("심판 줄을 만들 수 있어야 한다");
        Self { shared, tx }
    }

    pub fn snapshot(&self) -> Snapshot {
        lock(&self.shared).clone()
    }

    /// 심판의 명령은 버리면 안 되므로 자리가 날 때까지 기다린다(심판 줄은 곧바로 비운다).
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Command(command));
    }
}

fn receive(socket: &UdpSocket, tx: &SyncSender<Msg>, dropped: &AtomicU64) {
    let mut buf = [0u8; MAX_REPORT_BYTES];
    loop {
        let msg = match socket.recv_from(&mut buf) {
            Ok((len, from)) => match parse(&buf[..len]) {
                Some(report) => Msg::Report(from, report),
                None => Msg::Unreadable,
            },
            Err(_) => {
                // 너무 큰 묶음 등. 같은 오류가 이어져도 CPU를 태우지 않게 잠깐 쉰다.
                std::thread::sleep(Duration::from_millis(10));
                Msg::Unreadable
            }
        };
        match tx.try_send(msg) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

/// 대본으로 돌릴 때의 시계. 실제 시간이 멈췄다 뛰어도(절전 등) 한 번에 조금씩만 간다.
struct DemoClock {
    speed: u32,
    /// 대본 세계의 지금(1/1000초)
    now: u64,
    /// 대본이 0초로 삼는 때
    origin: u64,
    auto_started: bool,
    last_step: Instant,
}

impl DemoClock {
    /// 실제로 흐른 시간만큼 대본을 진행하며 로봇들의 보고를 책상에 올린다.
    fn step(&mut self, desk: &mut Desk) {
        let sender = SocketAddr::from(([127, 0, 0, 1], 0));
        let real = self.last_step.elapsed().min(Duration::from_millis(250));
        self.last_step = Instant::now();
        let target = self.now + real.as_millis() as u64 * u64::from(self.speed);
        while self.now < target {
            self.now += (target - self.now).min(JUDGE_TICK_MS);
            let t = self.now - self.origin;
            if !self.auto_started && t >= demo::AUTO_START_MS {
                self.auto_started = true;
                desk.game.start();
            }
            for id in 1..=MAX_ROBOTS as u8 {
                if let Some(report) = demo::report(id, t) {
                    desk.report(self.now, sender, &report);
                }
            }
            desk.game.advance(self.now);
        }
    }

    /// 심판이 경기를 다시 시작하면 대본도 처음부터.
    fn restart(&mut self) {
        self.origin = self.now.saturating_sub(demo::AUTO_START_MS);
        self.auto_started = true;
    }
}

struct Room {
    desk: Desk,
    rx: Receiver<Msg>,
    shared: Arc<Mutex<Snapshot>>,
    /// 마지막으로 화면에 넘긴 통신 상태
    net: NetStatus,
    dropped: Arc<AtomicU64>,
    wake: Box<dyn Fn() + Send>,
}

impl Room {
    fn run(mut self, demo_speed: Option<u32>) {
        let opened = Instant::now();
        let mut demo = demo_speed.map(|speed| DemoClock {
            speed,
            now: 0,
            origin: 0,
            auto_started: false,
            last_step: opened,
        });
        let mut shown_revision = self.desk.game.revision();
        let mut counters_shown = Instant::now();

        loop {
            let wait = match (&demo, self.desk.game.phase()) {
                (Some(_), _) => Duration::from_millis(20),
                (None, Phase::Countdown | Phase::Playing) => Duration::from_millis(50),
                (None, _) => Duration::from_millis(250),
            };
            let mut next = match self.rx.recv_timeout(wait) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };

            let mut now = match &demo {
                Some(clock) => clock.now,
                None => opened.elapsed().as_millis() as u64,
            };
            // 보고가 쏟아져도 시계는 가야 하므로 한 번에 받는 줄 길이만큼만 처리한다.
            for _ in 0..INBOX {
                let Some(msg) = next.take().or_else(|| self.rx.try_recv().ok()) else {
                    break;
                };
                if let (Some(clock), Msg::Command(Command::Start)) = (&mut demo, &msg) {
                    clock.restart();
                }
                self.desk.handle(now, msg);
            }
            match &mut demo {
                Some(clock) => {
                    clock.step(&mut self.desk);
                    now = clock.now;
                }
                None => self.desk.game.advance(now),
            }

            let net = NetStatus {
                listen: self.net.listen.clone(),
                packets: self.desk.packets,
                unreadable: self.desk.unreadable,
                dropped: self.dropped.load(Ordering::Relaxed),
                clash: self.desk.clash(now),
            };
            let revision = self.desk.game.revision();
            let urgent = revision != shown_revision || net.clash != self.net.clash;
            let counters = net != self.net && counters_shown.elapsed() >= COUNTERS_EVERY;
            if urgent || counters {
                shown_revision = revision;
                counters_shown = Instant::now();
                self.net = net.clone();
                *lock(&self.shared) = Snapshot { game: self.desk.game.clone(), net };
                (self.wake)();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use robomaster_core::battle::{Link, MarkerId};

    fn pc(last: u8) -> SocketAddr {
        SocketAddr::from(([192, 168, 2, last], 50_000))
    }

    fn healthy(id: u8) -> RobotReport {
        RobotReport { robot_id: id, hp: 100, max_hp: 100, marker: None, kills: 0, damage_dealt: 0 }
    }

    #[test]
    fn a_report_off_the_wire_reaches_the_board() {
        let wire = br#"{"robot_id":6,"hp":70,"max_hp":100,"marker":"C","kills":0,"damage_dealt":0}"#;
        let report = parse(wire).expect("읽혀야 한다");
        let mut desk = Desk::new(MatchConfig::default());
        desk.handle(10, Msg::Report(pc(16), report));

        let robot = desk.game.robots()[5];
        assert_eq!((robot.link, robot.hp, robot.marker), (Link::Live, 70, Some(MarkerId::C)));
        assert_eq!(desk.packets, 1);
    }

    #[test]
    fn junk_is_counted_not_trusted() {
        assert_eq!(parse(b"hello"), None);
        assert_eq!(parse(b""), None);
        assert_eq!(parse(br#"{"robot_id":"six"}"#), None);

        let mut desk = Desk::new(MatchConfig::default());
        desk.handle(0, Msg::Unreadable);
        desk.handle(0, Msg::Report(pc(11), healthy(9)));
        assert_eq!(desk.unreadable, 1);
        assert_eq!(desk.game.rejected(), 1);
        assert!(desk.game.robots().iter().all(|r| r.link == Link::Never));
    }

    #[test]
    fn the_same_number_from_two_pcs_is_flagged_then_forgotten() {
        let mut desk = Desk::new(MatchConfig::default());
        desk.report(0, pc(11), &healthy(3));
        desk.report(1_000, pc(11), &healthy(3));
        assert_eq!(desk.clash(1_000), [false; MAX_ROBOTS]);

        desk.report(1_200, pc(12), &healthy(3));
        assert!(desk.clash(1_200)[2]);
        assert_eq!(desk.clash(1_200).iter().filter(|c| **c).count(), 1);

        // 한쪽이 번호를 고치면 조금 뒤 표시도 사라진다.
        desk.report(2_000, pc(12), &healthy(3));
        assert!(desk.clash(2_000)[2]);
        assert!(!desk.clash(1_200 + CLASH_SHOWN_MS)[2]);
    }

    #[test]
    fn a_pc_that_comes_back_later_from_another_address_is_not_a_clash() {
        let mut desk = Desk::new(MatchConfig::default());
        desk.report(0, pc(11), &healthy(3));
        desk.report(LINK_LOST_MS + 1, pc(12), &healthy(3));
        assert_eq!(desk.clash(LINK_LOST_MS + 1), [false; MAX_ROBOTS]);
    }

    #[test]
    fn commands_only_do_what_the_phase_allows() {
        let mut desk = Desk::new(MatchConfig::default());
        let shorter = MatchConfig { duration_secs: 60, ..MatchConfig::default() };
        desk.command(Command::Configure(shorter));
        assert_eq!(desk.game.config().duration_secs, 60);

        desk.command(Command::Start);
        assert_eq!(desk.game.phase(), Phase::Countdown);
        desk.command(Command::Configure(MatchConfig::default()));
        assert_eq!(desk.game.config().duration_secs, 60, "시작한 뒤에는 설정이 바뀌지 않는다");

        desk.command(Command::TogglePause);
        assert_eq!(desk.game.phase(), Phase::Lobby, "카운트다운 중에는 시작 취소");
    }
}
