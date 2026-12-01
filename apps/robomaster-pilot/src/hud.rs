//! 조작 화면 그리기. 상태를 받아서 그리기만 하고, 입력이나 통신은 다루지 않는다.
//!
//! 구조: 카메라 화면이 창 전체를 채우고(`draw_view`), 그 위에 HUD를 겹친다(`draw_overlay`).
//! 실제 영상이 들어오면 `draw_view`만 영상 텍스처로 바꾸면 된다.

use crate::input::{KeyState, SpeedProfile, SENSITIVITIES};
use eframe::egui::{
    pos2, vec2, Align2, Color32, FontFamily, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke,
    StrokeKind, TextureId, Vec2,
};
use robomaster_core::link::{LinkStatus, Telemetry, ARENA_SIZE_M};

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x11);
/// `main.rs`가 등록하는 굵은 글꼴 이름.
pub const BOLD_FAMILY: &str = "bold";

const WHITE: Color32 = Color32::from_rgb(0xf2, 0xf4, 0xf7);
const ACCENT: Color32 = Color32::from_rgb(0x3d, 0xdb, 0xd9);
const RED: Color32 = Color32::from_rgb(0xff, 0x46, 0x55);
const AMBER: Color32 = Color32::from_rgb(0xf5, 0xb8, 0x3d);
const GREEN: Color32 = Color32::from_rgb(0x3e, 0xcf, 0x8e);

const MARGIN: f32 = 18.0;
const CAP: f32 = 38.0;
const CAP_GAP: f32 = 6.0;

/// 받고 있는 카메라 영상의 상태.
pub struct VideoHud<'a> {
    pub addr: &'a str,
    /// 화면에 깔 영상과 그 크기(픽셀). 첫 화면이 오기 전에는 없다.
    pub texture: Option<(TextureId, Vec2)>,
    pub connected: bool,
    /// 연결이 안 되거나 끊긴 이유
    pub reason: Option<&'a str>,
    /// 지난 1초 동안 한꺼번에 도착한 프레임 수의 최댓값(2 이상이면 밀려서 온 것)
    pub backlog: u32,
    /// 화면에 올리지 않고 넘어간 프레임 수(누적)
    pub not_shown: u64,
    /// 새 화면이 한동안 오지 않는 상태
    pub stalled: bool,
    pub fps: f32,
    pub decode_ms: f32,
    /// 데이터를 다 받은 뒤 화면에 올리기까지
    pub wait_ms: f32,
    /// 보낸 뒤 화면에 올리기까지(시험용 영상에서만 잴 수 있다)
    pub sent_to_screen_ms: Option<f32>,
    pub problem: Option<&'a str>,
}

pub struct HudData<'a> {
    /// 영상을 받는 중이면 가상 카메라 대신 그 영상을 깐다.
    pub video: Option<VideoHud<'a>>,
    pub link_name: &'a str,
    pub status: LinkStatus,
    pub telemetry: Telemetry,
    pub keys: KeyState,
    pub profile: SpeedProfile,
    pub profile_index: usize,
    pub sensitivity_index: usize,
    pub focused: bool,
    /// 마우스가 조준에 쓰이는 중인지(창에 고정된 상태)
    pub aiming: bool,
    pub firing_flash: bool,
    pub fps: f32,
    pub work_ms: f32,
}

fn stroke(width: f32, color: Color32) -> Stroke {
    Stroke::new(width, color)
}

fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD_FAMILY.into()))
}

fn shade(alpha: u8) -> Color32 {
    Color32::from_black_alpha(alpha)
}

fn soft_white(alpha: u8) -> Color32 {
    Color32::from_white_alpha(alpha)
}

pub fn draw(painter: &Painter, full: Rect, d: &HudData) {
    draw_view(painter, full, d);
    draw_overlay(painter, full, d);
}

// ───────────────────────── 카메라 화면 ─────────────────────────

const NEAR: f32 = 0.05;
const CAMERA_HEIGHT_M: f32 = 0.3;
const WALL_HEIGHT_M: f32 = 0.5;
const HORIZONTAL_FOV_DEG: f32 = 80.0;
const FADE_DISTANCE_M: f32 = 6.0;

type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// 가상 로봇의 짐벌 카메라. x는 오른쪽, y는 앞(북), z는 위.
struct Camera {
    pos: V3,
    right: V3,
    up: V3,
    forward: V3,
    center: Pos2,
    focal: f32,
}

impl Camera {
    fn new(t: &Telemetry, view: Rect) -> Self {
        let yaw = (t.heading_deg + t.gimbal_yaw_deg).to_radians();
        let pitch = t.gimbal_pitch_deg.to_radians();
        let (sy, cy) = yaw.sin_cos();
        let (sp, cp) = pitch.sin_cos();
        Self {
            pos: [t.x, t.y, CAMERA_HEIGHT_M],
            right: [cy, -sy, 0.0],
            up: [-sy * sp, -cy * sp, cp],
            forward: [sy * cp, cy * cp, sp],
            center: view.center(),
            focal: (view.width() / 2.0) / (HORIZONTAL_FOV_DEG / 2.0).to_radians().tan(),
        }
    }

    /// 카메라 좌표: [오른쪽, 위, 깊이]
    fn to_camera(&self, p: V3) -> V3 {
        let d = [p[0] - self.pos[0], p[1] - self.pos[1], p[2] - self.pos[2]];
        [dot(d, self.right), dot(d, self.up), dot(d, self.forward)]
    }

    fn project(&self, c: V3) -> Pos2 {
        pos2(
            self.center.x + self.focal * c[0] / c[2],
            self.center.y - self.focal * c[1] / c[2],
        )
    }

    /// 선분을 카메라 앞쪽만 남기고 화면 좌표로 바꾼다. 마지막 값은 평균 거리.
    fn segment(&self, a: V3, b: V3) -> Option<(Pos2, Pos2, f32)> {
        let mut ca = self.to_camera(a);
        let mut cb = self.to_camera(b);
        if ca[2] < NEAR && cb[2] < NEAR {
            return None;
        }
        let clip = |inside: V3, outside: V3| -> V3 {
            let k = (NEAR - outside[2]) / (inside[2] - outside[2]);
            [
                outside[0] + (inside[0] - outside[0]) * k,
                outside[1] + (inside[1] - outside[1]) * k,
                NEAR,
            ]
        };
        if ca[2] < NEAR {
            ca = clip(cb, ca);
        } else if cb[2] < NEAR {
            cb = clip(ca, cb);
        }
        Some((self.project(ca), self.project(cb), (ca[2] + cb[2]) / 2.0))
    }

    fn horizon_y(&self, pitch_deg: f32) -> f32 {
        self.center.y + self.focal * pitch_deg.to_radians().tan()
    }
}

fn gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    if rect.height() <= 0.0 {
        return;
    }
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

fn fade(distance: f32) -> f32 {
    (1.0 - distance / FADE_DISTANCE_M).clamp(0.0, 1.0)
}

fn world_line(painter: &Painter, cam: &Camera, a: V3, b: V3, width: f32, color: Color32) {
    if let Some((p, q, depth)) = cam.segment(a, b) {
        let f = fade(depth);
        if f > 0.02 {
            painter.line_segment([p, q], stroke(width, color.gamma_multiply(f)));
        }
    }
}

/// 영상이 창을 빈틈없이 채우도록, 비율이 다르면 넘치는 쪽을 잘라낼 범위를 구한다.
fn cover_uv(image: Vec2, window: Vec2) -> Rect {
    if image.x <= 0.0 || image.y <= 0.0 || window.x <= 0.0 || window.y <= 0.0 {
        return Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    }
    let ratio = (window.x / window.y) / (image.x / image.y);
    let (w, h) = if ratio > 1.0 { (1.0, 1.0 / ratio) } else { (ratio, 1.0) };
    Rect::from_center_size(pos2(0.5, 0.5), vec2(w, h))
}

fn draw_view(painter: &Painter, full: Rect, d: &HudData) {
    if let Some(video) = &d.video {
        painter.rect_filled(full, 0.0, BG);
        if let Some((texture, size)) = video.texture {
            painter.image(texture, full, cover_uv(size, full.size()), Color32::WHITE);
        }
        return;
    }

    let t = &d.telemetry;
    if !t.has_pose {
        // 위치를 모르는 링크(실제 로봇)는 영상이 들어올 때까지 빈 화면.
        painter.rect_filled(full, 0.0, BG);
        return;
    }

    let cam = Camera::new(t, full);
    let horizon = cam.horizon_y(t.gimbal_pitch_deg).clamp(full.top(), full.bottom());
    gradient(
        painter,
        Rect::from_min_max(full.min, pos2(full.right(), horizon)),
        Color32::from_rgb(0x0e, 0x13, 0x1b),
        Color32::from_rgb(0x2c, 0x37, 0x47),
    );
    gradient(
        painter,
        Rect::from_min_max(pos2(full.left(), horizon), full.max),
        Color32::from_rgb(0x2a, 0x2e, 0x35),
        Color32::from_rgb(0x12, 0x14, 0x18),
    );

    let half = ARENA_SIZE_M / 2.0;
    let cells = (ARENA_SIZE_M / 0.5).round() as i32;
    let at = |i: i32| -half + i as f32 * 0.5;

    // 바닥 격자: 0.5m 조각으로 나눠 그려야 멀어질수록 자연스럽게 흐려진다.
    let grid = soft_white(70);
    for i in 0..=cells {
        for j in 0..cells {
            world_line(painter, &cam, [at(i), at(j), 0.0], [at(i), at(j + 1), 0.0], 1.0, grid);
            world_line(painter, &cam, [at(j), at(i), 0.0], [at(j + 1), at(i), 0.0], 1.0, grid);
        }
    }

    // 경기장 벽
    let wall = Color32::from_rgb(0x7f, 0x93, 0xb0);
    let wall_point = |side: usize, i: i32, z: f32| -> V3 {
        match side {
            0 => [at(i), half, z],
            1 => [half, at(i), z],
            2 => [at(i), -half, z],
            _ => [-half, at(i), z],
        }
    };
    for side in 0..4 {
        for i in 0..cells {
            for z in [0.0, WALL_HEIGHT_M] {
                world_line(painter, &cam, wall_point(side, i, z), wall_point(side, i + 1, z), 1.5, wall);
            }
        }
        for i in 0..=cells {
            world_line(
                painter,
                &cam,
                wall_point(side, i, 0.0),
                wall_point(side, i, WALL_HEIGHT_M),
                1.0,
                wall,
            );
        }
    }

    // 벽 가운데의 비전 마커 A·B·C·D
    for (side, label) in ["A", "B", "C", "D"].iter().enumerate() {
        draw_marker(painter, &cam, side, label, half);
    }
}

fn draw_marker(painter: &Painter, cam: &Camera, side: usize, label: &str, half: f32) {
    const SIZE: f32 = 0.3;
    let s = SIZE / 2.0;
    let z0 = CAMERA_HEIGHT_M - s;
    let z1 = CAMERA_HEIGHT_M + s;
    let corners: [V3; 4] = match side {
        0 => [[-s, half, z1], [s, half, z1], [s, half, z0], [-s, half, z0]],
        1 => [[half, s, z1], [half, -s, z1], [half, -s, z0], [half, s, z0]],
        2 => [[s, -half, z1], [-s, -half, z1], [-s, -half, z0], [s, -half, z0]],
        _ => [[-half, -s, z1], [-half, s, z1], [-half, s, z0], [-half, -s, z0]],
    };
    let cam_corners = corners.map(|c| cam.to_camera(c));
    if cam_corners.iter().any(|c| c[2] < NEAR * 4.0) {
        return;
    }
    let depth = cam_corners.iter().map(|c| c[2]).sum::<f32>() / 4.0;
    let f = fade(depth * 0.7);
    if f <= 0.02 {
        return;
    }
    let points: Vec<Pos2> = cam_corners.iter().map(|c| cam.project(*c)).collect();
    let center = pos2(
        points.iter().map(|p| p.x).sum::<f32>() / 4.0,
        points.iter().map(|p| p.y).sum::<f32>() / 4.0,
    );
    painter.add(Shape::convex_polygon(
        points,
        Color32::from_rgb(0x1a, 0x1f, 0x27).gamma_multiply(f),
        stroke(2.0, AMBER.gamma_multiply(f)),
    ));
    let text_size = (cam.focal * SIZE * 0.6 / depth).clamp(8.0, 120.0);
    painter.text(center, Align2::CENTER_CENTER, label, bold(text_size), AMBER.gamma_multiply(f));
}

// ───────────────────────── HUD ─────────────────────────

/// 글자에 반투명 배경을 깔아 어떤 영상 위에서도 읽히게 한다.
fn chip(painter: &Painter, anchor: Pos2, align: Align2, text: String, id: FontId, color: Color32) -> Rect {
    let galley = painter.layout_no_wrap(text, id, color);
    let text_rect = align.anchor_size(anchor, galley.size());
    let rect = text_rect.expand2(vec2(10.0, 6.0));
    painter.rect_filled(rect, 6.0, shade(150));
    painter.galley(text_rect.min, galley, color);
    rect
}

fn draw_overlay(painter: &Painter, full: Rect, d: &HudData) {
    let area = full.shrink(MARGIN);
    draw_status(painter, area, d);
    draw_hp(painter, area, d);
    draw_crosshair(painter, full, d);
    draw_pitch_scale(painter, full, d);
    draw_chassis_indicator(painter, area, d);
    draw_move_keys(painter, area, d);
    draw_aim_hint(painter, area, d);
    if d.telemetry.has_pose {
        draw_minimap(painter, area, d);
    }
    draw_banner(painter, full, d);
}

fn draw_status(painter: &Painter, area: Rect, d: &HudData) {
    let (dot, state) = match d.status {
        LinkStatus::Simulated => (AMBER, "시뮬레이션"),
        LinkStatus::Connecting => (AMBER, "연결 중"),
        LinkStatus::Connected => (GREEN, "연결됨"),
        LinkStatus::Disconnected => (RED, "연결 끊김"),
    };
    // 상태 점과 글자를 한 배경 위에 그린다.
    let galley = painter.layout_no_wrap(format!("{} · {}", d.link_name, state), bold(15.0), WHITE);
    let text_min = area.left_top() + vec2(30.0, 6.0);
    let rect = Rect::from_min_max(
        area.left_top(),
        text_min + galley.size() + vec2(10.0, 6.0),
    );
    painter.rect_filled(rect, 6.0, shade(150));
    painter.circle_filled(pos2(area.left() + 15.0, rect.center().y), 5.0, dot);
    painter.galley(text_min, galley, WHITE);

    let note = match &d.video {
        Some(video) => Some(video_note(video)),
        None if d.status == LinkStatus::Simulated => {
            Some(("가상 카메라 화면 · 영상 없음".to_owned(), soft_white(170)))
        }
        None => None,
    };
    if let Some((text, color)) = note {
        chip(
            painter,
            pos2(area.left() + 10.0, rect.bottom() + 14.0),
            Align2::LEFT_TOP,
            text,
            font(12.0),
            color,
        );
    }

    chip(
        painter,
        area.right_top() + vec2(-10.0, 6.0),
        Align2::RIGHT_TOP,
        format!("{:.0} fps · 처리 {:.2} ms", d.fps, d.work_ms),
        font(13.0),
        soft_white(200),
    );
}

fn video_note(v: &VideoHud) -> (String, Color32) {
    if let Some(problem) = v.problem {
        return (problem.to_owned(), RED);
    }
    if !v.connected {
        let text = match v.reason {
            Some(reason) => format!("영상 연결 안 됨 · {} · {reason}", v.addr),
            None => format!("영상 연결 중 · {}", v.addr),
        };
        return (text, AMBER);
    }
    let Some((_, size)) = v.texture.filter(|_| !v.stalled) else {
        return (format!("영상이 오지 않음 · {}", v.addr), AMBER);
    };
    // 시험용 영상은 보낸 시각을 알 수 있어 전송 구간까지 포함해 잰다.
    let (label, ms) = match v.sent_to_screen_ms {
        Some(ms) => ("전송→화면", ms),
        None => ("수신→화면", v.wait_ms),
    };
    let mut text = format!(
        "영상 {:.0}×{:.0} · {:.0} fps · 디코딩 {:.1} ms · {label} {ms:.0} ms",
        size.x, size.y, v.fps, v.decode_ms
    );
    // 밀리거나 버려진 것을 숨기지 않는다. 0일 때는 글자를 늘리지 않는다.
    if v.not_shown > 0 {
        text += &format!(" · 버림 {}", v.not_shown);
    }
    if v.backlog >= 2 {
        text += &format!(" · 밀림 {}장", v.backlog);
        return (text, AMBER);
    }
    (text, soft_white(220))
}

fn draw_hp(painter: &Painter, area: Rect, d: &HudData) {
    const SEGMENTS: usize = 10;
    const SEG_W: f32 = 26.0;
    const SEG_H: f32 = 12.0;
    const GAP: f32 = 3.0;

    let t = &d.telemetry;
    let ratio = if t.max_hp == 0 { 0.0 } else { t.hp as f32 / t.max_hp as f32 };
    let color = if ratio > 0.5 {
        GREEN
    } else if ratio > 0.2 {
        AMBER
    } else {
        RED
    };

    let bar_w = SEGMENTS as f32 * SEG_W + (SEGMENTS - 1) as f32 * GAP;
    let bar = Rect::from_center_size(pos2(area.center().x, area.top() + 22.0), vec2(bar_w, SEG_H));
    let plate = Rect::from_min_max(bar.min - vec2(46.0, 10.0), bar.max + vec2(58.0, 10.0));
    painter.rect_filled(plate, 8.0, shade(150));
    painter.text(
        pos2(bar.left() - 12.0, bar.center().y),
        Align2::RIGHT_CENTER,
        "HP",
        bold(14.0),
        WHITE,
    );
    let lit = (ratio * SEGMENTS as f32).ceil() as usize;
    for i in 0..SEGMENTS {
        let seg = Rect::from_min_size(
            pos2(bar.left() + i as f32 * (SEG_W + GAP), bar.top()),
            vec2(SEG_W, SEG_H),
        );
        painter.rect_filled(seg, 2.0, if i < lit { color } else { soft_white(35) });
    }
    painter.text(
        pos2(bar.right() + 12.0, bar.center().y),
        Align2::LEFT_CENTER,
        format!("{}", t.hp),
        bold(16.0),
        color,
    );
}

fn draw_crosshair(painter: &Painter, full: Rect, d: &HudData) {
    let c = full.center();
    let (color, radius) = if d.firing_flash { (RED, 22.0) } else { (WHITE, 18.0) };
    // 밝은 영상 위에서도 보이도록 어두운 테두리를 먼저 그린다.
    painter.circle_stroke(c, radius, stroke(3.5, shade(120)));
    painter.circle_stroke(c, radius, stroke(1.5, color));
    for dir in [vec2(1.0, 0.0), vec2(-1.0, 0.0), vec2(0.0, 1.0), vec2(0.0, -1.0)] {
        let a = c + dir * (radius + 5.0);
        let b = c + dir * (radius + 15.0);
        painter.line_segment([a, b], stroke(3.5, shade(120)));
        painter.line_segment([a, b], stroke(1.5, color));
    }
    painter.circle_filled(c, 2.0, color);
}

fn draw_pitch_scale(painter: &Painter, full: Rect, d: &HudData) {
    const MIN: f32 = -20.0;
    const MAX: f32 = 35.0;
    const HEIGHT: f32 = 150.0;

    let x = full.center().x + (full.width() * 0.22).clamp(150.0, 260.0);
    let top = full.center().y - HEIGHT / 2.0;
    let y_of = |deg: f32| top + HEIGHT * (1.0 - (deg - MIN) / (MAX - MIN));

    painter.line_segment([pos2(x, y_of(MAX)), pos2(x, y_of(MIN))], stroke(1.5, soft_white(150)));
    let mut deg = MIN;
    while deg <= MAX {
        let long = deg == 0.0;
        let len = if long { 12.0 } else { 6.0 };
        painter.line_segment(
            [pos2(x, y_of(deg)), pos2(x + len, y_of(deg))],
            stroke(1.5, soft_white(if long { 230 } else { 150 })),
        );
        deg += 5.0;
    }
    let pitch = d.telemetry.gimbal_pitch_deg.clamp(MIN, MAX);
    let y = y_of(pitch);
    painter.add(Shape::convex_polygon(
        vec![pos2(x - 3.0, y), pos2(x - 13.0, y - 6.0), pos2(x - 13.0, y + 6.0)],
        ACCENT,
        Stroke::NONE,
    ));
    chip(
        painter,
        pos2(x + 22.0, y),
        Align2::LEFT_CENTER,
        format!("{:+.0}°", d.telemetry.gimbal_pitch_deg),
        bold(13.0),
        WHITE,
    );
}

/// 화면 위쪽을 "지금 보는 방향"으로 두고 섀시가 어느 쪽을 향하는지 보여준다.
fn draw_chassis_indicator(painter: &Painter, area: Rect, d: &HudData) {
    const R: f32 = 40.0;
    let t = &d.telemetry;
    let c = pos2(area.center().x, area.bottom() - R - 26.0);

    painter.circle_filled(c, R, shade(150));
    painter.circle_stroke(c, R, stroke(1.5, soft_white(70)));
    painter.add(Shape::convex_polygon(
        vec![c + vec2(0.0, -R - 9.0), c + vec2(-6.0, -R + 1.0), c + vec2(6.0, -R + 1.0)],
        WHITE,
        Stroke::NONE,
    ));

    let a = (-t.gimbal_yaw_deg).to_radians();
    let forward = vec2(a.sin(), -a.cos());
    let right = vec2(a.cos(), a.sin());
    let corner = |f: f32, r: f32| -> Pos2 { c + forward * f + right * r };
    let body = vec![corner(19.0, -14.0), corner(19.0, 14.0), corner(-19.0, 14.0), corner(-19.0, -14.0)];
    painter.add(Shape::convex_polygon(body, Color32::TRANSPARENT, stroke(2.0, ACCENT)));
    painter.line_segment([corner(19.0, -14.0), corner(19.0, 14.0)], stroke(5.0, ACCENT));

    let speed = (t.vx * t.vx + t.vy * t.vy).sqrt();
    chip(
        painter,
        c + vec2(-R - 22.0, 0.0),
        Align2::RIGHT_CENTER,
        format!("{:.2} m/s", speed),
        bold(18.0),
        WHITE,
    );
    chip(
        painter,
        c + vec2(R + 22.0, 0.0),
        Align2::LEFT_CENTER,
        format!("속도 {} · {}", d.profile_index + 1, d.profile.label),
        bold(14.0),
        WHITE,
    );
    painter.text(
        pos2(c.x, area.bottom() + 4.0),
        Align2::CENTER_BOTTOM,
        "1·2·3 속도   [ ] 감도   Esc 마우스 해제   H 피격   R 수리   Home 초기화",
        font(11.0),
        soft_white(130),
    );
}

fn key_cap(painter: &Painter, min: Pos2, label: &str, pressed: bool) {
    let rect = Rect::from_min_size(min, Vec2::splat(CAP));
    if pressed {
        painter.rect_filled(rect, 7.0, ACCENT);
    } else {
        painter.rect_filled(rect, 7.0, shade(150));
        painter.rect_stroke(rect, 7.0, stroke(1.0, soft_white(60)), StrokeKind::Inside);
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        bold(15.0),
        if pressed { BG } else { soft_white(210) },
    );
}

fn draw_move_keys(painter: &Painter, area: Rect, d: &HudData) {
    let k = &d.keys;
    let step = CAP + CAP_GAP;
    let x = area.left();
    let y = area.bottom() - 2.0 * CAP - CAP_GAP;
    key_cap(painter, pos2(x + step, y), "W", k.forward);
    key_cap(painter, pos2(x, y + step), "A", k.left);
    key_cap(painter, pos2(x + step, y + step), "S", k.back);
    key_cap(painter, pos2(x + 2.0 * step, y + step), "D", k.right);
    painter.text(
        pos2(x + 2.0, y + step - 8.0),
        Align2::LEFT_BOTTOM,
        "이동",
        font(12.0),
        soft_white(170),
    );
}

/// 오른쪽 아래: 마우스 조준 안내와 발사 버튼.
fn draw_aim_hint(painter: &Painter, area: Rect, d: &HudData) {
    const FIRE_R: f32 = 36.0;
    const MOUSE_W: f32 = 36.0;
    const MOUSE_H: f32 = 56.0;
    let k = &d.keys;

    // 맨 오른쪽: 발사 버튼
    let fire = pos2(area.right() - FIRE_R, area.bottom() - FIRE_R);
    if k.fire {
        painter.circle_filled(fire, FIRE_R, RED);
    } else {
        painter.circle_filled(fire, FIRE_R, shade(150));
        painter.circle_stroke(fire, FIRE_R, stroke(1.5, RED));
    }
    painter.text(
        fire + vec2(0.0, -7.0),
        Align2::CENTER_CENTER,
        "발사",
        bold(15.0),
        if k.fire { BG } else { WHITE },
    );
    painter.text(
        fire + vec2(0.0, 11.0),
        Align2::CENTER_CENTER,
        "좌클릭",
        font(11.0),
        if k.fire { BG } else { soft_white(170) },
    );
    painter.text(
        pos2(fire.x, fire.y - FIRE_R - 8.0),
        Align2::CENTER_BOTTOM,
        format!("{} 발", d.telemetry.shots_fired),
        bold(13.0),
        WHITE,
    );

    // 그 왼쪽: 마우스 그림. 조준 중이면 강조색, 좌클릭 중이면 왼쪽 버튼이 켜진다.
    let body = Rect::from_min_size(
        pos2(fire.x - FIRE_R - 26.0 - MOUSE_W, area.bottom() - MOUSE_H),
        vec2(MOUSE_W, MOUSE_H),
    );
    let outline = if d.aiming { ACCENT } else { soft_white(90) };
    let split_y = body.top() + MOUSE_H * 0.42;
    painter.rect_filled(body, MOUSE_W / 2.0, shade(150));
    if k.fire {
        let left_button = Rect::from_min_max(body.min, pos2(body.center().x, split_y));
        painter
            .with_clip_rect(left_button)
            .rect_filled(body, MOUSE_W / 2.0, RED);
    }
    painter.rect_stroke(body, MOUSE_W / 2.0, stroke(1.5, outline), StrokeKind::Inside);
    painter.line_segment(
        [pos2(body.left(), split_y), pos2(body.right(), split_y)],
        stroke(1.5, outline),
    );
    painter.line_segment(
        [pos2(body.center().x, body.top()), pos2(body.center().x, split_y)],
        stroke(1.5, outline),
    );
    painter.text(
        pos2(body.left() - 12.0, body.center().y - 9.0),
        Align2::RIGHT_CENTER,
        "마우스 조준",
        bold(13.0),
        if d.aiming { WHITE } else { soft_white(150) },
    );
    painter.text(
        pos2(body.left() - 12.0, body.center().y + 10.0),
        Align2::RIGHT_CENTER,
        format!("감도 {}/{}", d.sensitivity_index + 1, SENSITIVITIES.len()),
        font(12.0),
        soft_white(170),
    );
}

fn draw_minimap(painter: &Painter, area: Rect, d: &HudData) {
    const SIZE: f32 = 120.0;
    let t = &d.telemetry;
    let rect = Rect::from_min_size(pos2(area.right() - SIZE, area.top() + 52.0), Vec2::splat(SIZE));
    painter.rect_filled(rect, 6.0, shade(150));
    painter.rect_stroke(rect, 6.0, stroke(1.0, soft_white(60)), StrokeKind::Inside);

    let scale = (SIZE - 16.0) / ARENA_SIZE_M;
    let to_map = |x: f32, y: f32| pos2(rect.center().x + x * scale, rect.center().y - y * scale);
    let p = to_map(t.x, t.y);

    // 보는 방향(짐벌)은 흰 선, 섀시 방향은 강조색 삼각형.
    let aim = (t.heading_deg + t.gimbal_yaw_deg).to_radians();
    painter.line_segment([p, p + vec2(aim.sin(), -aim.cos()) * 20.0], stroke(1.5, WHITE));
    let h = t.heading_deg.to_radians();
    let f = vec2(h.sin(), -h.cos());
    let r = vec2(h.cos(), h.sin());
    painter.add(Shape::convex_polygon(
        vec![p + f * 8.0, p - f * 5.0 + r * 5.0, p - f * 5.0 - r * 5.0],
        ACCENT,
        Stroke::NONE,
    ));
}

fn draw_banner(painter: &Painter, full: Rect, d: &HudData) {
    let (text, color) = if !d.telemetry.is_alive {
        painter.rect_filled(full, 0.0, RED.gamma_multiply(0.18));
        ("파괴됨 — R 키로 수리", RED)
    } else if !d.focused {
        ("창이 비활성 상태 — 정지 중", AMBER)
    } else if !d.aiming {
        ("화면을 클릭하면 마우스 조준 시작 · Esc로 해제", ACCENT)
    } else {
        return;
    };
    let rect = chip(
        painter,
        full.center() + vec2(0.0, -90.0),
        Align2::CENTER_CENTER,
        text.to_owned(),
        bold(16.0),
        color,
    );
    painter.rect_stroke(rect, 6.0, stroke(1.0, color), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playing() -> VideoHud<'static> {
        VideoHud {
            addr: "192.168.2.1:40921",
            texture: Some((TextureId::default(), vec2(1280.0, 720.0))),
            connected: true,
            reason: None,
            backlog: 1,
            not_shown: 0,
            stalled: false,
            fps: 30.0,
            decode_ms: 5.0,
            wait_ms: 8.0,
            sent_to_screen_ms: None,
            problem: None,
        }
    }

    #[test]
    fn smooth_video_shows_no_backlog_words() {
        let (text, color) = video_note(&playing());
        assert!(!text.contains("밀림") && !text.contains("버림"), "{text}");
        assert_ne!(color, AMBER);
    }

    #[test]
    fn backlog_and_dropped_frames_are_shown() {
        let (text, color) = video_note(&VideoHud { backlog: 14, not_shown: 44, ..playing() });
        assert!(text.contains("밀림 14장") && text.contains("버림 44"), "{text}");
        assert_eq!(color, AMBER);
    }

    #[test]
    fn connection_failure_shows_the_reason() {
        let waiting = VideoHud { connected: false, ..playing() };
        assert!(video_note(&waiting).0.starts_with("영상 연결 중"));
        let failed = VideoHud { reason: Some("응답 없음"), ..waiting };
        let (text, _) = video_note(&failed);
        assert!(text.contains("192.168.2.1:40921") && text.contains("응답 없음"), "{text}");
    }
}
