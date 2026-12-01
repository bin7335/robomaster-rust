//! RoboMaster S1 조작 화면.
//!
//! 조작: WASD 이동, 마우스 조준(화면을 클릭하면 시작, Esc로 해제), 좌클릭 발사.
//!
//! 사용법: robomaster-pilot [--video <호스트:포트>] [--video-test] [--demo] [--screenshot <파일.png>]
//!   --video       그 주소에서 H.264 영상을 받아 화면에 깐다(로봇은 192.168.2.1:40921).
//!   --video-test  로봇 없이 시험한다. 옆에 있는 가짜 카메라를 띄워 그 영상을 받는다.
//!   --demo        정해진 입력을 자동으로 넣는다(화면 확인용).
//!   --screenshot  화면 한 장을 PNG로 저장하고 종료한다.
//!   환경 변수 PILOT_INFO를 주면 그래픽 장치와 fps를 콘솔에 찍는다.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod control;
mod hud;
mod input;
mod video;

use eframe::egui;
use input::{
    map_keys, mouse_degrees, KeyState, MouseDelta, DEFAULT_SENSITIVITY_INDEX, SENSITIVITIES,
    SPEED_PROFILES,
};
use robomaster_core::link::{DebugAction, SimLink};
use robomaster_core::teststamp;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FLASH_SECS: f32 = 0.08;
const SCREENSHOT_FRAME: u64 = 90;
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
const TEST_VIDEO_ADDR: &str = "127.0.0.1:40921";
/// 이만큼 새 화면이 없으면 영상이 멈춘 것으로 표시한다.
const VIDEO_STALL: Duration = Duration::from_secs(1);

struct Options {
    demo: bool,
    screenshot: Option<PathBuf>,
    video: Option<String>,
    video_test: bool,
}

fn parse_args() -> Options {
    let mut opts = Options { demo: false, screenshot: None, video: None, video_test: false };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--demo" => opts.demo = true,
            "--screenshot" => opts.screenshot = args.next().map(PathBuf::from),
            "--video" => opts.video = args.next(),
            "--video-test" => opts.video_test = true,
            other => eprintln!("알 수 없는 인자: {other}"),
        }
    }
    opts
}

fn main() -> eframe::Result {
    let opts = parse_args();
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RoboMaster Pilot")
            // 로봇 카메라와 같은 16:9
            .with_inner_size([1280.0, 720.0])
            .with_min_inner_size([860.0, 640.0]),
        // 수직 동기화 대기에 기대지 않고 FRAME_INTERVAL로 직접 60fps에 맞춘다.
        vsync: false,
        ..Default::default()
    };
    eframe::run_native(
        "RoboMaster Pilot",
        native,
        Box::new(|cc| {
            setup_fonts(&cc.egui_ctx);
            if std::env::var_os("PILOT_INFO").is_some() {
                if let Some(gl) = &cc.gl {
                    use eframe::glow::HasContext;
                    let (vendor, renderer) = unsafe {
                        (
                            gl.get_parameter_string(eframe::glow::VENDOR),
                            gl.get_parameter_string(eframe::glow::RENDERER),
                        )
                    };
                    println!("gl_vendor={vendor} gl_renderer={renderer}");
                }
            }
            Ok(Box::new(PilotApp::new(opts, &cc.egui_ctx)))
        }),
    )
}

/// egui 기본 폰트에는 한글이 없어서 Windows의 맑은 고딕을 읽어 쓴다.
fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    match std::fs::read("C:/Windows/Fonts/malgun.ttf") {
        Ok(bytes) => {
            fonts
                .font_data
                .insert("malgun".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "malgun".to_owned());
        }
        Err(_) => eprintln!("맑은 고딕을 찾지 못해 한글이 깨질 수 있습니다."),
    }

    // 굵은 글꼴 묶음은 HUD가 항상 쓰므로, 굵은 파일이 없어도 반드시 등록한다.
    let mut bold = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Ok(bytes) = std::fs::read("C:/Windows/Fonts/malgunbd.ttf") {
        fonts
            .font_data
            .insert("malgun-bold".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
        bold.insert(0, "malgun-bold".to_owned());
    }
    fonts
        .families
        .insert(egui::FontFamily::Name(hud::BOLD_FAMILY.into()), bold);
    ctx.set_fonts(fonts);
}

/// 시험용 가짜 카메라 프로세스. 앱을 닫으면 같이 끝낸다.
struct FakeCamera(std::process::Child);

impl Drop for FakeCamera {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_fake_camera() -> std::io::Result<FakeCamera> {
    use std::process::{Command, Stdio};
    let exe = std::env::current_exe()?.with_file_name("robomaster-fakecam.exe");
    let mut command = Command::new(exe);
    command
        .arg("--once")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: 검은 콘솔 창이 따로 뜨지 않게 한다.
        command.creation_flags(0x0800_0000);
    }
    command.spawn().map(FakeCamera)
}

fn smooth(first: bool, old: f32, new: f32) -> f32 {
    if first {
        new
    } else {
        old + (new - old) * 0.1
    }
}

/// 받은 영상을 화면용 텍스처로 올리고 수치를 모은다.
struct VideoView {
    addr: String,
    receiver: video::VideoReceiver,
    texture: Option<egui::TextureHandle>,
    last_frame: Option<Instant>,
    frames_shown: u64,
    fps: f32,
    counted: u32,
    counted_since: Instant,
    decode_ms: f32,
    wait_ms: f32,
    sent_to_screen_ms: Option<f32>,
    connected: bool,
    /// 연결이 안 되거나 끊긴 이유(영상 스레드가 알려 준다)
    trouble: Option<Arc<str>>,
    counters: video::VideoCounters,
    /// 지난 1초 동안 한꺼번에 도착한 프레임 수의 최댓값. 2 이상이면 영상이 밀려서 온 것이다.
    backlog: u32,
    backlog_counting: u32,
    problem: Option<String>,
    _camera: Option<FakeCamera>,
}

impl VideoView {
    fn start(opts: &Options, ctx: &egui::Context) -> Option<Self> {
        let (addr, camera, problem) = if opts.video_test {
            match spawn_fake_camera() {
                Ok(camera) => (TEST_VIDEO_ADDR.to_owned(), Some(camera), None),
                Err(e) => (
                    TEST_VIDEO_ADDR.to_owned(),
                    None,
                    Some(format!("가짜 카메라(robomaster-fakecam.exe)를 띄우지 못함: {e}")),
                ),
            }
        } else {
            (opts.video.clone()?, None, None)
        };
        Some(Self {
            receiver: video::VideoReceiver::spawn(addr.clone(), ctx.clone()),
            addr,
            texture: None,
            last_frame: None,
            frames_shown: 0,
            fps: 0.0,
            counted: 0,
            counted_since: Instant::now(),
            decode_ms: 0.0,
            wait_ms: 0.0,
            sent_to_screen_ms: None,
            connected: false,
            trouble: None,
            counters: video::VideoCounters::default(),
            backlog: 0,
            backlog_counting: 0,
            problem,
            _camera: camera,
        })
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let update = self.receiver.poll();
        self.connected = update.connected;
        self.trouble = update.trouble;
        self.backlog_counting = self.backlog_counting.max(update.counters.peak_batch);
        self.counters = update.counters;
        if let Some(frame) = update.frame {
            let first = self.frames_shown == 0;
            self.decode_ms = smooth(first, self.decode_ms, frame.decode_ms);
            let waited = now.duration_since(frame.received).as_secs_f32() * 1000.0;
            self.wait_ms = smooth(first, self.wait_ms, waited);
            self.sent_to_screen_ms = frame.sent_at_ms.map(|sent| {
                let ms = teststamp::now_millis().saturating_sub(sent) as f32;
                smooth(self.sent_to_screen_ms.is_none(), self.sent_to_screen_ms.unwrap_or(ms), ms)
            });
            let options = egui::TextureOptions::LINEAR;
            match &mut self.texture {
                Some(texture) => texture.set(frame.image, options),
                None => self.texture = Some(ctx.load_texture("camera", frame.image, options)),
            }
            self.last_frame = Some(now);
            self.frames_shown += 1;
            self.counted += 1;
        }
        let window = now.duration_since(self.counted_since).as_secs_f32();
        if window >= 1.0 {
            self.fps = self.counted as f32 / window;
            self.counted = 0;
            self.counted_since = now;
            self.backlog = std::mem::take(&mut self.backlog_counting);
        }
    }

    fn hud(&self) -> hud::VideoHud<'_> {
        hud::VideoHud {
            addr: &self.addr,
            texture: self.texture.as_ref().map(|t| (t.id(), t.size_vec2())),
            connected: self.connected,
            reason: self.trouble.as_deref(),
            backlog: self.backlog,
            not_shown: self.counters.not_shown,
            stalled: self.last_frame.is_none_or(|t| t.elapsed() > VIDEO_STALL),
            fps: self.fps,
            decode_ms: self.decode_ms,
            wait_ms: self.wait_ms,
            sent_to_screen_ms: self.sent_to_screen_ms,
            problem: self.problem.as_deref(),
        }
    }

    fn stats_line(&self) -> String {
        format!(
            "video frames={} fps={:.1} decode_ms={:.2} wait_ms={:.1} sent_to_screen_ms={:?} \
             backlog={} not_shown={} skipped={} resyncs={} connected={} trouble={:?}",
            self.frames_shown,
            self.fps,
            self.decode_ms,
            self.wait_ms,
            self.sent_to_screen_ms,
            self.backlog,
            self.counters.not_shown,
            self.counters.skipped,
            self.counters.resyncs,
            self.connected,
            self.trouble.as_deref(),
        )
    }
}

struct PilotApp {
    opts: Options,
    /// 로봇 명령은 화면과 따로 도는 조종 흐름이 보낸다.
    control: control::ControlLoop,
    /// 발사 섬광을 띄우려고 기억해 두는, 마지막으로 본 발사 횟수
    shots_seen: u32,
    video: Option<VideoView>,
    screenshot_requested: bool,
    profile_index: usize,
    sensitivity_index: usize,
    /// 마우스가 창에 고정돼 조준에 쓰이는 중인지
    mouse_captured: bool,
    flash_left: f32,
    fps: f32,
    fps_counted: u32,
    fps_since: Instant,
    work_ms: f32,
    frame_no: u64,
    last_frame: Instant,
}

impl PilotApp {
    fn new(opts: Options, ctx: &egui::Context) -> Self {
        Self {
            video: VideoView::start(&opts, ctx),
            screenshot_requested: false,
            opts,
            control: control::ControlLoop::spawn(Box::new(SimLink::new())),
            shots_seen: 0,
            profile_index: 1,
            sensitivity_index: DEFAULT_SENSITIVITY_INDEX,
            mouse_captured: false,
            flash_left: 0.0,
            fps: 60.0,
            fps_counted: 0,
            fps_since: Instant::now(),
            work_ms: 0.0,
            frame_no: 0,
            last_frame: Instant::now(),
        }
    }

    fn set_mouse_capture(&mut self, ctx: &egui::Context, on: bool) {
        self.mouse_captured = on;
        let grab = if on { egui::CursorGrab::Locked } else { egui::CursorGrab::None };
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorGrab(grab));
        ctx.send_viewport_cmd(egui::ViewportCommand::CursorVisible(!on));
    }

    /// 클릭으로 조준 시작, Esc나 창 비활성으로 해제. 방금 시작했으면 true.
    fn update_mouse_capture(&mut self, ctx: &egui::Context, focused: bool) -> bool {
        let (clicked, escape) = ctx.input(|i| {
            (i.pointer.primary_clicked(), i.key_pressed(egui::Key::Escape))
        });
        if self.mouse_captured {
            if !focused || escape {
                self.set_mouse_capture(ctx, false);
            }
            false
        } else if focused && clicked {
            self.set_mouse_capture(ctx, true);
            true
        } else {
            false
        }
    }

    fn read_input(&self, ctx: &egui::Context, just_captured: bool) -> (KeyState, MouseDelta) {
        if self.opts.demo {
            return demo_input(self.frame_no);
        }
        let aiming = self.mouse_captured;
        ctx.input(|i| {
            use egui::Key;
            let keys = KeyState {
                forward: i.key_down(Key::W),
                back: i.key_down(Key::S),
                left: i.key_down(Key::A),
                right: i.key_down(Key::D),
                aim_up: i.key_down(Key::ArrowUp),
                aim_down: i.key_down(Key::ArrowDown),
                aim_left: i.key_down(Key::ArrowLeft),
                aim_right: i.key_down(Key::ArrowRight),
                // 조준을 시작한 그 클릭으로는 쏘지 않는다.
                fire: i.key_down(Key::Space)
                    || (aiming && !just_captured && i.pointer.primary_down()),
            };
            let mut mouse = MouseDelta::default();
            if aiming {
                for event in &i.events {
                    if let egui::Event::MouseMoved(delta) = event {
                        mouse.dx += delta.x;
                        mouse.dy += delta.y;
                    }
                }
            }
            (keys, mouse)
        })
    }

    fn handle_one_shot_keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        let (speed, sens_down, sens_up, hit, repair, reset) = ctx.input(|i| {
            let speed = [Key::Num1, Key::Num2, Key::Num3]
                .iter()
                .position(|k| i.key_pressed(*k));
            (
                speed,
                i.key_pressed(Key::OpenBracket),
                i.key_pressed(Key::CloseBracket),
                i.key_pressed(Key::H),
                i.key_pressed(Key::R),
                i.key_pressed(Key::Home),
            )
        });
        if let Some(index) = speed {
            self.profile_index = index;
        }
        if sens_down {
            self.sensitivity_index = self.sensitivity_index.saturating_sub(1);
        }
        if sens_up {
            self.sensitivity_index = (self.sensitivity_index + 1).min(SENSITIVITIES.len() - 1);
        }
        if hit {
            self.control.debug_action(DebugAction::Hit);
        }
        if repair {
            self.control.debug_action(DebugAction::Repair);
        }
        if reset {
            self.control.debug_action(DebugAction::ResetPose);
        }
    }

    fn handle_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.opts.screenshot.clone() else {
            return;
        };
        // 영상을 받는 중이면 영상이 충분히 나온 뒤에 찍는다(안 오면 15초쯤 뒤 그냥 찍는다).
        let video_ready = self
            .video
            .as_ref()
            .is_none_or(|v| v.frames_shown >= 90 || self.frame_no >= 900);
        if self.frame_no >= SCREENSHOT_FRAME && video_ready && !self.screenshot_requested {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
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
                Ok(()) => println!(
                    "screenshot={} fps={:.0} work_ms={:.3}",
                    path.display(),
                    self.fps,
                    self.work_ms
                ),
                Err(e) => eprintln!("화면 저장 실패: {e}"),
            }
            if let Some(video) = &self.video {
                println!("{}", video.stats_line());
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// 화면 확인용 자동 입력: 전진 → 전진하며 마우스를 오른쪽 위로 움직이고 발사.
/// 실제 마우스는 건드리지 않는다.
fn demo_input(frame: u64) -> (KeyState, MouseDelta) {
    match frame {
        0..=44 => (
            KeyState { forward: true, ..Default::default() },
            MouseDelta::default(),
        ),
        45..=140 => (
            KeyState { forward: true, right: true, fire: true, ..Default::default() },
            MouseDelta { dx: 9.0, dy: -1.0 },
        ),
        _ => (KeyState::default(), MouseDelta::default()),
    }
}

impl eframe::App for PilotApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let started = Instant::now();
        // egui의 dt는 예약 재그리기에서 추정값이 되므로 실제 경과 시간을 직접 잰다.
        let dt = started.duration_since(self.last_frame).as_secs_f32().clamp(0.0, 0.05);
        self.last_frame = started;

        // 데모는 창이 뒤에 있어도 돌아가야 하고, 사용자의 마우스를 잡으면 안 된다.
        let demo = self.opts.demo;
        let focused = demo || ctx.input(|i| i.focused);
        let just_captured = !demo && self.update_mouse_capture(ctx, focused);
        let aiming = demo || self.mouse_captured;

        self.handle_one_shot_keys(ctx);
        let (keys, mouse) = self.read_input(ctx, just_captured);
        let profile = SPEED_PROFILES[self.profile_index];
        let sensitivity = SENSITIVITIES[self.sensitivity_index];

        // 화면은 누르고 있는 것과 마우스로 돌린 각도만 넘긴다. 명령을 보내는 것은 조종 흐름이다.
        let (aim_yaw, aim_pitch) = mouse_degrees(mouse, sensitivity);
        self.control
            .submit(map_keys(&keys, &profile, focused), aim_yaw, aim_pitch);
        let robot = self.control.snapshot();
        self.flash_left = (self.flash_left - dt).max(0.0);
        if robot.telemetry.shots_fired != self.shots_seen {
            self.shots_seen = robot.telemetry.shots_fired;
            self.flash_left = FLASH_SECS;
        }

        if let Some(video) = &mut self.video {
            video.poll(ctx);
        }

        let data = hud::HudData {
            video: self.video.as_ref().map(VideoView::hud),
            link_name: self.control.name(),
            status: robot.status,
            telemetry: robot.telemetry,
            keys: if focused { keys } else { KeyState::default() },
            profile,
            profile_index: self.profile_index,
            sensitivity_index: self.sensitivity_index,
            focused,
            aiming,
            firing_flash: self.flash_left > 0.0,
            fps: self.fps,
            work_ms: self.work_ms,
        };
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(hud::BG))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                hud::draw(&ui.painter_at(rect), rect, &data);
            });

        self.handle_screenshot(ctx);

        // 1초 동안 실제로 그린 횟수를 센다.
        self.fps_counted += 1;
        let window = started.duration_since(self.fps_since).as_secs_f32();
        if window >= 1.0 {
            self.fps = self.fps_counted as f32 / window;
            self.fps_counted = 0;
            self.fps_since = started;
        }
        let work = started.elapsed().as_secs_f32() * 1000.0;
        self.work_ms += (work - self.work_ms) * 0.1;
        self.frame_no += 1;
        if self.frame_no % 120 == 0 && std::env::var_os("PILOT_INFO").is_some() {
            println!("frame={} fps={:.1} work_ms={:.3}", self.frame_no, self.fps, self.work_ms);
            println!(
                "control hz={:.1} sends_per_sec={:.1} worst_late_ms={:.2} input_stale={}",
                robot.stats.hz,
                robot.stats.sends_per_sec,
                robot.stats.worst_late_ms,
                robot.stats.input_stale
            );
            if let Some(video) = &self.video {
                println!("{}", video.stats_line());
            }
        }

        // 입력을 놓치지 않도록 계속 다시 그리되, 초당 60번으로 제한한다.
        // 제한이 없으면 CPU 코어 하나를 다 쓴다.
        // egui는 요청한 지연에서 예상 프레임 시간을 빼므로 그만큼 더해서 요청한다.
        let predicted = Duration::from_secs_f32(ctx.input(|i| i.predicted_dt).max(0.0));
        let remaining = FRAME_INTERVAL.saturating_sub(started.elapsed());
        ctx.request_repaint_after(remaining + predicted);
    }
}
