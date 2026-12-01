//! RoboMaster 점령전 심판 화면.
//!
//! 조종 PC들이 보내는 보고(UDP)를 받아 기존 앱과 같은 규칙으로 판정하고, 점수판을 보여 준다.
//! 경기 시작·일시정지·끝내기는 이 창에서만 할 수 있다.
//!
//! 사용법: robomaster-referee [--demo] [--speed <배>] [--minutes <분>] [--listen <주소:포트>]
//!                            [--board] [--screenshot <파일.png>] [--after <초>]
//!   --demo        로봇 없이 대본으로 한 경기를 돌려 본다(통신을 열지 않는다).
//!   --speed       --demo를 몇 배 빠르게 돌릴지. 기본 1.
//!   --minutes     경기 시간(1-10분). 기본 3.
//!   --listen      보고를 받을 주소. 기본 0.0.0.0:47100.
//!   --board       조작 줄 없이 점수판만 보이게 시작한다(F2로 바꿀 수 있다).
//!   --screenshot  --after 초(기본 2) 뒤에 화면 한 장을 PNG로 저장하고 종료한다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod board;
mod demo;
mod judge;

use eframe::egui::{self, vec2, Color32, RichText};
use judge::{Command, Judge, Listen, Snapshot, Source};
use robomaster_core::battle::{MarkerId, MatchConfig, Phase, DEFAULT_DURATION_SECS};
use robomaster_core::protocol::REFEREE_PORT;
use robomaster_ui::{bold, soft_white, ACCENT, AMBER, BG, PANEL, RED, WHITE};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MIN_MINUTES: u32 = 1;
const MAX_MINUTES: u32 = 10;
/// 되돌릴 수 없는 단추는 이 시간 안에 한 번 더 눌러야 실행된다.
const CONFIRM_WINDOW: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq)]
struct Options {
    demo: bool,
    speed: u32,
    minutes: u32,
    listen: SocketAddr,
    board_only: bool,
    screenshot: Option<PathBuf>,
    after: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            demo: false,
            speed: 1,
            minutes: DEFAULT_DURATION_SECS / 60,
            listen: SocketAddr::from(([0, 0, 0, 0], REFEREE_PORT)),
            board_only: false,
            screenshot: None,
            after: 2.0,
        }
    }
}

/// 잘못 쓴 옵션은 무시하되, 무엇을 무시했는지 돌려준다(창 아래에 보여 준다).
fn parse_args(args: impl IntoIterator<Item = String>) -> (Options, Vec<String>) {
    let mut opts = Options::default();
    let mut ignored = Vec::new();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let mut value = |what: &str, ignored: &mut Vec<String>| {
            let value = args.next();
            if value.is_none() {
                ignored.push(format!("{arg} 뒤에 {what}이(가) 없습니다"));
            }
            value
        };
        match arg.as_str() {
            "--demo" => opts.demo = true,
            "--board" => opts.board_only = true,
            "--speed" => {
                if let Some(text) = value("배수", &mut ignored) {
                    match text.parse() {
                        Ok(speed @ 1..=120) => opts.speed = speed,
                        _ => ignored.push(format!("--speed는 1-120 사이 숫자여야 합니다: {text}")),
                    }
                }
            }
            "--minutes" => {
                if let Some(text) = value("분", &mut ignored) {
                    match text.parse() {
                        Ok(minutes @ MIN_MINUTES..=MAX_MINUTES) => opts.minutes = minutes,
                        _ => ignored.push(format!(
                            "--minutes는 {MIN_MINUTES}-{MAX_MINUTES} 사이 숫자여야 합니다: {text}"
                        )),
                    }
                }
            }
            "--listen" => {
                if let Some(text) = value("주소:포트", &mut ignored) {
                    match text.parse() {
                        Ok(addr) => opts.listen = addr,
                        Err(_) => ignored.push(format!("--listen은 주소:포트 꼴이어야 합니다: {text}")),
                    }
                }
            }
            "--screenshot" => opts.screenshot = value("파일 이름", &mut ignored).map(PathBuf::from),
            "--after" => {
                if let Some(text) = value("초", &mut ignored) {
                    match text.parse::<f32>() {
                        Ok(secs) if (0.0..=600.0).contains(&secs) => opts.after = secs,
                        _ => ignored.push(format!("--after는 0-600 사이 숫자여야 합니다: {text}")),
                    }
                }
            }
            other => ignored.push(format!("알 수 없는 옵션: {other}")),
        }
    }
    (opts, ignored)
}

fn main() -> eframe::Result {
    let (opts, ignored) = parse_args(std::env::args().skip(1));
    for line in &ignored {
        eprintln!("{line}");
    }
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RoboMaster 심판")
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([1040.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "RoboMaster 심판",
        native,
        Box::new(move |cc| {
            robomaster_ui::setup_fonts(&cc.egui_ctx);
            style(&cc.egui_ctx);
            Ok(Box::new(RefereeApp::new(opts, ignored, &cc.egui_ctx)))
        }),
    )
}

fn style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        style.spacing.button_padding = vec2(14.0, 8.0);
        style.spacing.item_spacing = vec2(10.0, 8.0);
        style.spacing.interact_size.y = 34.0;
        style.visuals.panel_fill = BG;
        for (text_style, id) in style.text_styles.iter_mut() {
            id.size = match text_style {
                egui::TextStyle::Button | egui::TextStyle::Body => 16.0,
                egui::TextStyle::Small => 13.0,
                _ => id.size,
            };
        }
    });
}

/// 지금 단계에서 가장 먼저 누를 단추(Space로도 눌린다).
fn primary(phase: Phase) -> Option<(&'static str, Command)> {
    match phase {
        Phase::Lobby => Some(("경기 시작", Command::Start)),
        Phase::Countdown => Some(("시작 취소", Command::TogglePause)),
        Phase::Playing => Some(("일시정지", Command::TogglePause)),
        Phase::Paused => Some(("계속", Command::TogglePause)),
        Phase::Finished => None,
    }
}

/// 창 아래 한 줄: 보고가 제대로 들어오는지.
fn status_line(snap: &Snapshot) -> (String, Color32) {
    let net = &snap.net;
    let clashing: Vec<String> = net
        .clash
        .iter()
        .enumerate()
        .filter(|(_, clash)| **clash)
        .map(|(i, _)| format!("{}번", i + 1))
        .collect();
    if !clashing.is_empty() {
        let text = format!(
            "같은 번호의 보고가 두 곳에서 옵니다: {}. 조종 PC의 로봇 번호를 확인하세요.",
            clashing.join(", ")
        );
        return (text, AMBER);
    }
    match &net.listen {
        Listen::Demo => ("시연 중 — 로봇 없이 대본으로 움직입니다.".to_owned(), AMBER),
        Listen::Failed { addr, why } => (
            format!(
                "보고를 받을 수 없습니다 — {}번 포트를 열지 못했습니다. 심판 앱이 이미 켜져 있는지 확인하세요. ({why})",
                addr.port()
            ),
            RED,
        ),
        Listen::Bound(addr) => {
            let scope = if addr.ip().is_loopback() { "이 PC 안에서만 " } else { "" };
            let mut text =
                format!("{}번 포트(UDP)에서 {scope}보고를 받는 중 · 받은 보고 {}", addr.port(), net.packets);
            for (count, what) in [
                (net.unreadable, "읽지 못한 것"),
                (snap.game.rejected(), "번호가 1-8이 아닌 것"),
                (net.dropped, "밀려서 버린 것"),
            ] {
                if count > 0 {
                    text += &format!(" · {what} {count}");
                }
            }
            (text, soft_white(150))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Stop,
    Reset,
}

struct RefereeApp {
    judge: Judge,
    opts: Options,
    /// 시작할 때 무시한 옵션
    ignored: Vec<String>,
    board_only: bool,
    fullscreen: bool,
    /// 한 번 눌러 둔, 확인을 기다리는 단추
    confirm: Option<(Confirm, Instant)>,
    opened: Instant,
    shot_requested: bool,
}

impl RefereeApp {
    fn new(opts: Options, ignored: Vec<String>, ctx: &egui::Context) -> Self {
        let source = if opts.demo { Source::Demo { speed: opts.speed } } else { Source::Udp(opts.listen) };
        let config = MatchConfig { duration_secs: opts.minutes * 60, ..MatchConfig::default() };
        let wake = ctx.clone();
        let judge = Judge::spawn(source, config, move || wake.request_repaint());
        Self {
            judge,
            board_only: opts.board_only,
            opts,
            ignored,
            fullscreen: false,
            confirm: None,
            opened: Instant::now(),
            shot_requested: false,
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context, phase: Phase) {
        let (space, f2, f11, escape) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::F2),
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
            )
        });
        if f2 {
            self.board_only = !self.board_only;
        }
        if f11 || (escape && self.fullscreen) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }
        // 단추에 글쇠 초점이 있으면 Space는 그 단추의 것이다.
        if space && ctx.memory(|m| m.focused().is_none()) {
            if let Some((_, command)) = primary(phase) {
                self.judge.send(command);
            }
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, snap: &Snapshot) {
        let phase = snap.game.phase();
        ui.horizontal(|ui| {
            if let Some((label, command)) = primary(phase) {
                let text = RichText::new(label).font(bold(17.0)).color(BG);
                let button = egui::Button::new(text).fill(ACCENT).min_size(vec2(170.0, 42.0));
                if ui.add(button).on_hover_text("Space").clicked() {
                    self.judge.send(command);
                }
            }
            match phase {
                Phase::Playing | Phase::Paused => self.confirm_button(
                    ui,
                    Confirm::Stop,
                    "경기 끝내기",
                    "한 번 더 누르면 끝납니다",
                    Command::Stop,
                ),
                Phase::Finished => self.confirm_button(
                    ui,
                    Confirm::Reset,
                    "새 경기 준비",
                    "한 번 더 누르면 결과를 지웁니다",
                    Command::Reset,
                ),
                Phase::Lobby | Phase::Countdown => {}
            }
            ui.add_space(18.0);
            ui.add_enabled_ui(phase == Phase::Lobby, |ui| self.settings(ui, snap.game.config()));
        });
        ui.horizontal(|ui| {
            let (text, color) = status_line(snap);
            ui.label(RichText::new(text).size(13.5).color(color));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let keys = "Space 시작·일시정지   F2 점수판만   F11 전체 화면";
                ui.label(RichText::new(keys).size(13.0).color(soft_white(110)));
            });
        });
        for line in &self.ignored {
            ui.label(RichText::new(line).size(13.0).color(AMBER));
        }
    }

    /// 되돌릴 수 없는 일은 두 번 눌러야 한다.
    fn confirm_button(
        &mut self,
        ui: &mut egui::Ui,
        which: Confirm,
        label: &str,
        armed_label: &str,
        command: Command,
    ) {
        let armed = self.confirm.is_some_and(|(pending, _)| pending == which);
        let text = RichText::new(if armed { armed_label } else { label }).font(bold(16.0));
        let mut button =
            egui::Button::new(if armed { text.color(WHITE) } else { text }).min_size(vec2(250.0, 42.0));
        if armed {
            button = button.fill(RED);
        }
        if ui.add(button).clicked() {
            if armed {
                self.judge.send(command);
                self.confirm = None;
            } else {
                self.confirm = Some((which, Instant::now()));
            }
        }
    }

    /// 경기 설정. 경기 전에만 바꿀 수 있다.
    fn settings(&self, ui: &mut egui::Ui, config: MatchConfig) {
        let mut next = config;
        let minutes = config.duration_secs / 60;
        ui.label("경기 시간");
        if ui.add_enabled(minutes > MIN_MINUTES, egui::Button::new("-")).clicked() {
            next.duration_secs = (minutes - 1) * 60;
        }
        ui.label(RichText::new(format!("{minutes}분")).font(bold(17.0)).color(WHITE));
        if ui.add_enabled(minutes < MAX_MINUTES, egui::Button::new("+")).clicked() {
            next.duration_secs = (minutes + 1) * 60;
        }
        ui.add_space(14.0);
        ui.label("거점");
        for marker in MarkerId::ALL {
            let on = &mut next.strongholds[marker.index()];
            if ui.selectable_label(*on, marker.letter().to_string()).clicked() {
                *on = !*on;
            }
        }
        ui.add_space(14.0);
        ui.checkbox(&mut next.revive, "부활").on_hover_text(
            "끄면, 거점을 하나도 쓰지 않을 때 한 팀이 모두 쓰러지는 순간 경기가 끝납니다.",
        );
        if next != config {
            self.judge.send(Command::Configure(next));
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.opts.screenshot.clone() else {
            return;
        };
        if !self.shot_requested && self.opened.elapsed().as_secs_f32() >= self.opts.after {
            self.shot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        ctx.request_repaint_after(Duration::from_millis(50));

        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            let [w, h] = img.size;
            let saved = image::RgbaImage::from_raw(w as u32, h as u32, img.as_raw().to_vec())
                .ok_or_else(|| "화면 크기가 맞지 않음".to_owned())
                .and_then(|buf| buf.save(&path).map_err(|e| e.to_string()));
            match saved {
                Ok(()) => println!("screenshot={}", path.display()),
                Err(e) => eprintln!("화면 저장 실패: {e}"),
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl eframe::App for RefereeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let snap = self.judge.snapshot();
        self.handle_keys(ctx, snap.game.phase());

        if let Some((_, at)) = self.confirm {
            match CONFIRM_WINDOW.checked_sub(at.elapsed()) {
                Some(left) => ctx.request_repaint_after(left),
                None => self.confirm = None,
            }
        }

        if !self.board_only {
            let frame = egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(16, 12));
            egui::TopBottomPanel::bottom("controls")
                .frame(frame)
                .show_separator_line(false)
                .show(ctx, |ui| self.controls(ui, &snap));
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ctx, |ui| {
            let rect = ui.max_rect();
            board::draw(&ui.painter_at(rect), rect, &snap);
        });

        self.handle_screenshot(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use judge::NetStatus;
    use robomaster_core::battle::{Match, MAX_ROBOTS};

    fn args(line: &str) -> (Options, Vec<String>) {
        parse_args(line.split_whitespace().map(str::to_owned))
    }

    #[test]
    fn no_arguments_means_a_three_minute_match_on_the_referee_port() {
        let (opts, ignored) = args("");
        assert_eq!(opts, Options::default());
        assert_eq!((opts.minutes, opts.listen.port()), (3, REFEREE_PORT));
        assert!(ignored.is_empty());
    }

    #[test]
    fn options_are_read() {
        let (opts, ignored) =
            args("--demo --speed 20 --minutes 5 --listen 127.0.0.1:47100 --board --screenshot a.png --after 4.5");
        assert!(ignored.is_empty(), "{ignored:?}");
        assert!(opts.demo && opts.board_only);
        assert_eq!((opts.speed, opts.minutes, opts.after), (20, 5, 4.5));
        assert!(opts.listen.ip().is_loopback());
        assert_eq!(opts.screenshot, Some(PathBuf::from("a.png")));
    }

    #[test]
    fn a_wrong_option_is_reported_and_the_default_is_kept() {
        let (opts, ignored) = args("--minutes 0 --speed fast --listen here --what --after");
        assert_eq!(opts, Options::default());
        assert_eq!(ignored.len(), 5, "{ignored:?}");
    }

    #[test]
    fn space_does_the_obvious_thing_in_every_phase() {
        assert_eq!(primary(Phase::Lobby).map(|p| p.1), Some(Command::Start));
        assert_eq!(primary(Phase::Playing).map(|p| p.1), Some(Command::TogglePause));
        assert_eq!(primary(Phase::Paused).map(|p| p.0), Some("계속"));
        // 끝난 경기를 글쇠 하나로 지울 수는 없다.
        assert_eq!(primary(Phase::Finished), None);
    }

    fn snapshot(listen: Listen) -> Snapshot {
        let net =
            NetStatus { listen, packets: 0, unreadable: 0, dropped: 0, clash: [false; MAX_ROBOTS] };
        Snapshot { game: Match::default(), net }
    }

    #[test]
    fn the_status_line_makes_a_dead_port_impossible_to_miss() {
        let addr = SocketAddr::from(([0, 0, 0, 0], REFEREE_PORT));
        let (text, color) = status_line(&snapshot(Listen::Failed { addr, why: "사용 중".into() }));
        assert!(text.starts_with("보고를 받을 수 없습니다"), "{text}");
        assert!(text.contains("47100"));
        assert_eq!(color, RED);
    }

    #[test]
    fn the_status_line_counts_what_came_in() {
        let addr = SocketAddr::from(([0, 0, 0, 0], REFEREE_PORT));
        let mut snap = snapshot(Listen::Bound(addr));
        snap.net.packets = 12;
        assert_eq!(status_line(&snap).0, "47100번 포트(UDP)에서 보고를 받는 중 · 받은 보고 12");

        snap.net.unreadable = 2;
        assert!(status_line(&snap).0.ends_with("읽지 못한 것 2"));

        snap.net.clash[2] = true;
        snap.net.clash[5] = true;
        let (text, color) = status_line(&snap);
        assert!(text.contains("3번, 6번"), "{text}");
        assert_eq!(color, AMBER);
    }
}
