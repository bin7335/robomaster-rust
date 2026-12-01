//! 점수판 그리기. 심판실이 내놓은 사본을 받아 그리기만 한다.
//!
//! 배치는 기존 앱의 심판 화면을 따른다: 가운데 위에 남은 시간, 가운데에 거점 게이지,
//! 왼쪽에 빨강 로봇, 오른쪽에 파랑 로봇, 아래에 경기 기록.

use crate::judge::Snapshot;
use eframe::egui::text::LayoutJob;
use eframe::egui::{
    pos2, vec2, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, StrokeKind, TextFormat,
};
use robomaster_core::battle::{
    DecidedBy, EndReason, EventKind, Link, Match, MatchResult, Outcome, Phase, Robot, Stronghold,
    Team, MAX_PROGRESS, STRONGHOLDS,
};
use robomaster_ui::{
    bold, faded, font, soft_white, stroke, ACCENT, AMBER, BG, BLUE, GREEN, PANEL, RED, WHITE,
};

/// 이 크기의 화면을 기준으로 그리고, 창 크기에 맞춰 통째로 늘이거나 줄인다.
const DESIGN_WIDTH: f32 = 1280.0;
const DESIGN_HEIGHT: f32 = 600.0;
/// 남은 시간이 이만큼 이하면 빨갛게 보인다(기존 앱은 10초부터 깜박였다).
const LAST_SECONDS: u32 = 10;

pub fn draw(painter: &Painter, full: Rect, snap: &Snapshot) {
    let game = &snap.game;
    painter.rect_filled(full, 0.0, BG);

    let u = (full.width() / DESIGN_WIDTH).min(full.height() / DESIGN_HEIGHT).clamp(0.6, 3.0);
    let pad = 16.0 * u;
    let area = full.shrink(pad);
    let top = Rect::from_min_max(area.min, pos2(area.right(), area.top() + 128.0 * u));
    let body = Rect::from_min_max(pos2(area.left(), top.bottom() + pad), area.max);
    let side = (area.width() * 0.26).clamp(250.0 * u, 380.0 * u);
    let red = Rect::from_min_max(body.min, pos2(body.left() + side, body.bottom()));
    let blue = Rect::from_min_max(pos2(body.right() - side, body.top()), body.max);
    let center = Rect::from_min_max(
        pos2(red.right() + pad * 1.5, body.top()),
        pos2(blue.left() - pad * 1.5, body.bottom()),
    );

    draw_top(painter, top, game, u);
    draw_team(painter, red, snap, Team::Red, u);
    draw_team(painter, blue, snap, Team::Blue, u);
    draw_center(painter, center, game, u);
}

pub fn clock(secs: u32) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn team_name(team: Team) -> &'static str {
    match team {
        Team::Red => "빨강",
        Team::Blue => "파랑",
    }
}

fn team_color(team: Team) -> Color32 {
    match team {
        Team::Red => RED,
        Team::Blue => BLUE,
    }
}

fn phase_label(phase: Phase) -> (&'static str, Color32) {
    match phase {
        Phase::Lobby => ("경기 전", soft_white(170)),
        Phase::Countdown => ("곧 시작", ACCENT),
        Phase::Playing => ("경기 중", GREEN),
        Phase::Paused => ("일시정지", AMBER),
        Phase::Finished => ("경기 끝", WHITE),
    }
}

/// 가운데를 기준으로 놓는 알약 모양 이름표
fn chip(painter: &Painter, center: Pos2, text: &str, color: Color32, u: f32) {
    let galley = painter.layout_no_wrap(text.to_owned(), bold(15.0 * u), BG);
    let rect = Rect::from_center_size(center, galley.size() + vec2(26.0 * u, 10.0 * u));
    painter.rect_filled(rect, rect.height() / 2.0, color);
    painter.galley(rect.center() - galley.size() / 2.0, galley, BG);
}

fn draw_top(painter: &Painter, rect: Rect, game: &Match, u: f32) {
    let cx = rect.center().x;
    let phase = game.phase();
    let remaining = game.remaining_secs();
    let timer_color = match phase {
        Phase::Lobby | Phase::Countdown => soft_white(150),
        Phase::Playing if remaining <= LAST_SECONDS => RED,
        Phase::Paused => AMBER,
        Phase::Playing | Phase::Finished => WHITE,
    };
    painter.text(
        pos2(cx, rect.top() + 48.0 * u),
        Align2::CENTER_CENTER,
        clock(remaining),
        bold(76.0 * u),
        timer_color,
    );
    let (label, color) = phase_label(phase);
    chip(painter, pos2(cx, rect.top() + 108.0 * u), label, color, u);

    let gap = 150.0 * u;
    let red = Rect::from_min_max(rect.min, pos2(cx - gap, rect.bottom()));
    let blue = Rect::from_min_max(pos2(cx + gap, rect.top()), rect.max);
    draw_team_total(painter, red, game, Team::Red, u);
    draw_team_total(painter, blue, game, Team::Blue, u);
}

/// 팀 이름·점수는 바깥쪽에, 차지한 거점 수는 시계 쪽에 크게.
fn draw_team_total(painter: &Painter, rect: Rect, game: &Match, team: Team, u: f32) {
    let color = team_color(team);
    painter.rect_filled(rect, 10.0 * u, PANEL);
    let won = matches!(game.result(), Some(r) if r.outcome == Outcome::Win(team));
    if won {
        painter.rect_stroke(rect, 10.0 * u, stroke(3.0 * u, color), StrokeKind::Inside);
    }

    let outer_is_left = team == Team::Red;
    let (outer, inner, outer_align, inner_align) = if outer_is_left {
        (rect.left() + 28.0 * u, rect.right() - 26.0 * u, Align2::LEFT_CENTER, Align2::RIGHT_CENTER)
    } else {
        (rect.right() - 28.0 * u, rect.left() + 26.0 * u, Align2::RIGHT_CENTER, Align2::LEFT_CENTER)
    };
    let bar_x = if outer_is_left { rect.left() + 10.0 * u } else { rect.right() - 15.0 * u };
    let bar = Rect::from_min_max(
        pos2(bar_x, rect.top() + 14.0 * u),
        pos2(bar_x + 5.0 * u, rect.bottom() - 14.0 * u),
    );
    painter.rect_filled(bar, 2.5 * u, color);

    let title = if won { format!("{} 팀 승리", team_name(team)) } else { format!("{} 팀", team_name(team)) };
    painter.text(pos2(outer, rect.top() + 34.0 * u), outer_align, title, bold(28.0 * u), color);
    painter.text(
        pos2(outer, rect.top() + 72.0 * u),
        outer_align,
        format!("점수 {}", game.team_score(team)),
        font(20.0 * u),
        WHITE,
    );
    let live = game.robots().iter().filter(|r| r.team == team && r.link == Link::Live).count();
    painter.text(
        pos2(outer, rect.top() + 102.0 * u),
        outer_align,
        format!("연결된 로봇 {live}대"),
        font(14.0 * u),
        soft_white(130),
    );

    painter.text(
        pos2(inner, rect.top() + 50.0 * u),
        inner_align,
        game.strongholds_held(team).to_string(),
        bold(78.0 * u),
        WHITE,
    );
    painter.text(
        pos2(inner, rect.top() + 106.0 * u),
        inner_align,
        "차지한 거점",
        font(14.0 * u),
        soft_white(130),
    );
}

fn draw_team(painter: &Painter, rect: Rect, snap: &Snapshot, team: Team, u: f32) {
    let gap = 10.0 * u;
    let card_height = ((rect.height() - gap * 3.0) / 4.0).min(150.0 * u);
    let robots = snap.game.robots().iter().filter(|r| r.team == team);
    for (row, robot) in robots.enumerate() {
        let top = rect.top() + row as f32 * (card_height + gap);
        let card = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), card_height));
        let clash = snap.net.clash[usize::from(robot.id) - 1];
        draw_card(painter, card, robot, &snap.game, clash, u);
    }
}

/// 로봇 카드에 적는 한마디와 그 색
pub fn robot_state(robot: &Robot, game: &Match, clash: bool) -> (String, Color32) {
    if clash {
        return ("번호가 겹침".to_owned(), AMBER);
    }
    match robot.link {
        Link::Never => ("미접속".to_owned(), soft_white(110)),
        Link::Lost => ("연결 끊김".to_owned(), AMBER),
        Link::Live if robot.hp == 0 => ("쓰러짐".to_owned(), RED),
        Link::Live => match robot.marker.filter(|m| game.strongholds()[m.index()].enabled) {
            Some(marker) if game.phase() == Phase::Playing => {
                (format!("{} 거점 점령 중", marker.letter()), ACCENT)
            }
            // 경기 전에 표식이 잘 잡히는지 확인할 수 있게 보여 준다.
            Some(marker) => (format!("{} 거점 보는 중", marker.letter()), soft_white(200)),
            None => ("연결됨".to_owned(), soft_white(200)),
        },
    }
}

fn health_color(ratio: f32) -> Color32 {
    if ratio > 0.5 {
        GREEN
    } else if ratio > 0.25 {
        AMBER
    } else {
        RED
    }
}

fn draw_card(painter: &Painter, card: Rect, robot: &Robot, game: &Match, clash: bool, u: f32) {
    let color = team_color(robot.team);
    let absent = robot.link == Link::Never;
    painter.rect_filled(card, 8.0 * u, if absent { faded(PANEL, 110) } else { PANEL });
    if clash {
        painter.rect_stroke(card, 8.0 * u, stroke(2.0 * u, AMBER), StrokeKind::Inside);
    }

    let badge = pos2(card.left() + 36.0 * u, card.top() + 36.0 * u);
    painter.circle_filled(badge, 21.0 * u, if absent { faded(color, 60) } else { color });
    painter.text(
        badge,
        Align2::CENTER_CENTER,
        robot.id.to_string(),
        bold(22.0 * u),
        if absent { soft_white(120) } else { WHITE },
    );

    let left = card.left() + 72.0 * u;
    let right = card.right() - 16.0 * u;
    let (state, tone) = robot_state(robot, game, clash);
    painter.text(pos2(left, card.top() + 26.0 * u), Align2::LEFT_CENTER, state, bold(17.0 * u), tone);
    if absent {
        return;
    }
    painter.text(
        pos2(right, card.top() + 26.0 * u),
        Align2::RIGHT_CENTER,
        format!("{}점", robot.score()),
        bold(20.0 * u),
        WHITE,
    );

    let bar =
        Rect::from_min_max(pos2(left, card.top() + 46.0 * u), pos2(right, card.top() + 58.0 * u));
    painter.rect_filled(bar, 6.0 * u, soft_white(26));
    let ratio = if robot.max_hp == 0 {
        0.0
    } else {
        (f32::from(robot.hp) / f32::from(robot.max_hp)).clamp(0.0, 1.0)
    };
    if ratio > 0.0 {
        let filled = Rect::from_min_max(bar.min, pos2(bar.left() + bar.width() * ratio, bar.bottom()));
        let live = robot.link == Link::Live;
        painter.rect_filled(filled, 6.0 * u, faded(health_color(ratio), if live { 255 } else { 90 }));
    }
    let small = font(14.0 * u);
    let dim = soft_white(165);
    painter.text(
        pos2(left, card.top() + 78.0 * u),
        Align2::LEFT_CENTER,
        format!("체력 {} / {}", robot.hp, robot.max_hp),
        small.clone(),
        dim,
    );
    painter.text(
        pos2(right, card.top() + 78.0 * u),
        Align2::RIGHT_CENTER,
        format!("처치 {} · 쓰러짐 {}", robot.kills, robot.deaths),
        small,
        dim,
    );
}

fn draw_center(painter: &Painter, rect: Rect, game: &Match, u: f32) {
    let row_height = (rect.height() * 0.6 / STRONGHOLDS as f32).min(90.0 * u);
    for (row, stronghold) in game.strongholds().iter().enumerate() {
        let top = rect.top() + row as f32 * row_height;
        let row = Rect::from_min_size(pos2(rect.left(), top), vec2(rect.width(), row_height));
        draw_stronghold(painter, row, stronghold, u);
    }
    let gauges =
        Rect::from_min_size(rect.min, vec2(rect.width(), row_height * STRONGHOLDS as f32));
    let below = Rect::from_min_max(pos2(rect.left(), gauges.bottom() + 10.0 * u), rect.max);
    match game.result() {
        Some(result) => draw_result(painter, below, &result, u),
        None => draw_events(painter, below, game, u),
    }

    if game.phase() == Phase::Countdown {
        painter.rect_filled(gauges, 10.0 * u, faded(BG, 225));
        painter.text(
            gauges.center(),
            Align2::CENTER_CENTER,
            game.countdown_secs().to_string(),
            bold(170.0 * u),
            ACCENT,
        );
    }
}

/// 거점 한 줄의 오른쪽에 적는 말과 색
pub fn stronghold_state(stronghold: &Stronghold) -> (String, Color32) {
    if let Some(owner) = stronghold.owner {
        return (format!("{} 차지", team_name(owner)), team_color(owner));
    }
    if stronghold.pulling[0] > 0 && stronghold.pulling[1] > 0 {
        ("다투는 중".to_owned(), AMBER)
    } else if stronghold.progress != 0.0 {
        ("점령 중".to_owned(), soft_white(200))
    } else {
        ("비어 있음".to_owned(), soft_white(110))
    }
}

/// 게이지는 가운데에서 시작해 빨강은 왼쪽으로, 파랑은 오른쪽으로 찬다.
fn draw_stronghold(painter: &Painter, row: Rect, stronghold: &Stronghold, u: f32) {
    let cy = row.center().y;
    let badge = Rect::from_center_size(pos2(row.left() + 24.0 * u, cy), vec2(46.0 * u, 46.0 * u));
    let owner_color = stronghold.owner.map(team_color);
    let enabled = stronghold.enabled;
    painter.rect_filled(badge, 9.0 * u, owner_color.filter(|_| enabled).unwrap_or(PANEL));
    painter.text(
        badge.center(),
        Align2::CENTER_CENTER,
        stronghold.marker.letter(),
        bold(25.0 * u),
        if enabled { WHITE } else { soft_white(70) },
    );

    let radius = 7.0 * u;
    let gauge = Rect::from_min_max(
        pos2(badge.right() + 14.0 * u, cy - 15.0 * u),
        pos2(row.right() - 98.0 * u, cy + 15.0 * u),
    );
    painter.rect_filled(gauge, radius, if enabled { PANEL } else { faded(PANEL, 110) });
    if !enabled {
        painter.text(gauge.center(), Align2::CENTER_CENTER, "사용 안 함", font(14.0 * u), soft_white(80));
        return;
    }

    let mid = gauge.center().x;
    let half = gauge.width() / 2.0;
    let reach = half * (stronghold.progress.abs() / MAX_PROGRESS).clamp(0.0, 1.0);
    if reach > 0.0 {
        // 끝까지 찼을 때만 바깥쪽 모서리를 바탕과 같게 둥글린다.
        let round = if reach > half - radius { radius.round() as u8 } else { 0 };
        let (filled, corners, color) = if stronghold.progress < 0.0 {
            let filled = Rect::from_min_max(pos2(mid - reach, gauge.top()), pos2(mid, gauge.bottom()));
            (filled, CornerRadius { nw: round, sw: round, ne: 0, se: 0 }, RED)
        } else {
            let filled = Rect::from_min_max(pos2(mid, gauge.top()), pos2(mid + reach, gauge.bottom()));
            (filled, CornerRadius { nw: 0, sw: 0, ne: round, se: round }, BLUE)
        };
        painter.rect_filled(filled, corners, color);
    }
    if let Some(color) = owner_color {
        painter.rect_stroke(gauge, radius, stroke(2.0 * u, color), StrokeKind::Outside);
    }
    painter.line_segment(
        [pos2(mid, gauge.top() - 5.0 * u), pos2(mid, gauge.bottom() + 5.0 * u)],
        stroke(2.0 * u, soft_white(170)),
    );

    let percent = stronghold.progress.abs().round() as u32;
    if percent > 0 {
        let (x, align) = if stronghold.progress < 0.0 {
            (mid - 9.0 * u, Align2::RIGHT_CENTER)
        } else {
            (mid + 9.0 * u, Align2::LEFT_CENTER)
        };
        painter.text(pos2(x, cy), align, percent.to_string(), bold(14.0 * u), WHITE);
    }
    // 지금 이 거점을 끌어당기는 로봇 수
    let pulling = |count: u8, x: f32, align: Align2| {
        if count > 0 {
            painter.text(pos2(x, cy), align, format!("{count}대"), bold(14.0 * u), WHITE);
        }
    };
    pulling(stronghold.pulling[0], gauge.left() + 10.0 * u, Align2::LEFT_CENTER);
    pulling(stronghold.pulling[1], gauge.right() - 10.0 * u, Align2::RIGHT_CENTER);

    let (state, tone) = stronghold_state(stronghold);
    painter.text(pos2(gauge.right() + 14.0 * u, cy), Align2::LEFT_CENTER, state, bold(15.0 * u), tone);
}

pub fn event_text(kind: EventKind) -> String {
    match kind {
        EventKind::Started => "경기 시작".to_owned(),
        EventKind::Paused => "일시정지".to_owned(),
        EventKind::Resumed => "경기 계속".to_owned(),
        EventKind::Finished => "경기 끝".to_owned(),
        EventKind::Captured { marker, team } => {
            format!("{} 거점을 {} 팀이 차지", marker.letter(), team_name(team))
        }
        EventKind::Neutralized { marker, from } => {
            format!("{} 거점을 {} 팀이 잃음", marker.letter(), team_name(from))
        }
        EventKind::Down { robot } => format!("{robot}번 쓰러짐"),
        EventKind::Revived { robot } => format!("{robot}번 다시 일어남"),
        EventKind::Joined { robot } => format!("{robot}번 접속"),
        EventKind::LinkLost { robot } => format!("{robot}번 연결 끊김"),
        EventKind::LinkBack { robot } => format!("{robot}번 다시 연결"),
    }
}

/// 기록 앞에 찍는 점의 색: 관련된 팀의 색, 팀과 무관하면 흰색.
fn event_color(kind: EventKind) -> Color32 {
    let team = match kind {
        EventKind::Captured { team, .. } | EventKind::Neutralized { from: team, .. } => Some(team),
        EventKind::Down { robot }
        | EventKind::Revived { robot }
        | EventKind::Joined { robot }
        | EventKind::LinkLost { robot }
        | EventKind::LinkBack { robot } => Team::of_robot(robot),
        EventKind::Started | EventKind::Paused | EventKind::Resumed | EventKind::Finished => None,
    };
    team.map_or(soft_white(200), team_color)
}

fn draw_events(painter: &Painter, rect: Rect, game: &Match, u: f32) {
    painter.text(
        pos2(rect.left() + 2.0 * u, rect.top() + 10.0 * u),
        Align2::LEFT_CENTER,
        "경기 기록",
        bold(13.0 * u),
        soft_white(110),
    );
    let line_height = 25.0 * u;
    let first = rect.top() + 36.0 * u;
    let room = ((rect.bottom() - first) / line_height).floor().max(0.0) as usize + 1;
    if game.events().len() == 0 {
        painter.text(
            pos2(rect.left() + 2.0 * u, first),
            Align2::LEFT_CENTER,
            "아직 기록이 없습니다.",
            font(15.0 * u),
            soft_white(90),
        );
    }
    // 최근 것이 위에. 오래될수록 흐리게.
    for (line, event) in game.events().rev().take(room).enumerate() {
        let y = first + line as f32 * line_height;
        let alpha = 235u8.saturating_sub(line as u8 * 30).max(100);
        painter.text(
            pos2(rect.left() + 2.0 * u, y),
            Align2::LEFT_CENTER,
            clock(event.at_secs),
            font(14.0 * u),
            soft_white(alpha / 2),
        );
        painter.circle_filled(pos2(rect.left() + 62.0 * u, y), 4.0 * u, event_color(event.kind));
        painter.text(
            pos2(rect.left() + 76.0 * u, y),
            Align2::LEFT_CENTER,
            event_text(event.kind),
            font(15.5 * u),
            soft_white(alpha),
        );
    }
}

pub fn result_title(result: &MatchResult) -> (String, Color32) {
    match result.outcome {
        Outcome::Win(team) => (format!("{} 팀 승리", team_name(team)), team_color(team)),
        Outcome::Draw => ("무승부".to_owned(), WHITE),
    }
}

/// 왜 끝났고 무엇으로 승패가 갈렸는지 한 줄로.
pub fn result_reason(result: &MatchResult) -> String {
    let ended = match result.reason {
        EndReason::TimeUp => "시간 종료",
        EndReason::AllStrongholds => "거점을 모두 차지",
        EndReason::TeamDown => "한 팀이 모두 쓰러짐",
        EndReason::Stopped => "심판이 끝냄",
    };
    let decided = match result.decided_by {
        DecidedBy::Strongholds => "거점 수로 결정",
        DecidedBy::Score => "거점 수가 같아 점수로 결정",
        DecidedBy::Nothing => "거점 수와 점수가 모두 같음",
    };
    format!("{ended} · {decided}")
}

fn draw_result(painter: &Painter, rect: Rect, result: &MatchResult, u: f32) {
    let (title, color) = result_title(result);
    painter.rect_filled(rect, 10.0 * u, PANEL);
    painter.rect_stroke(rect, 10.0 * u, stroke(2.0 * u, color), StrokeKind::Inside);
    let cx = rect.center().x;
    let height = rect.height();
    painter.text(
        pos2(cx, rect.top() + height * 0.27),
        Align2::CENTER_CENTER,
        title,
        bold((40.0 * u).min(height * 0.3)),
        color,
    );

    let number = (26.0 * u).min(height * 0.2);
    let mut job = LayoutJob::default();
    let mut add = |text: String, id: FontId, color: Color32| {
        job.append(&text, 0.0, TextFormat::simple(id, color));
    };
    let dim = soft_white(150);
    for (label, [red, blue]) in [
        ("거점  ", result.strongholds.map(u32::from)),
        ("        점수  ", result.scores),
    ] {
        add(label.to_owned(), font(number * 0.7), dim);
        add(red.to_string(), bold(number), RED);
        add("  :  ".to_owned(), bold(number), dim);
        add(blue.to_string(), bold(number), BLUE);
    }
    let galley = painter.layout_job(job);
    let at = pos2(cx - galley.size().x / 2.0, rect.top() + height * 0.6 - galley.size().y / 2.0);
    painter.galley(at, galley, WHITE);

    painter.text(
        pos2(cx, rect.top() + height * 0.86),
        Align2::CENTER_CENTER,
        result_reason(result),
        font((15.0 * u).min(height * 0.13)),
        soft_white(150),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use robomaster_core::battle::{MarkerId, MatchConfig, COUNTDOWN_MS};
    use robomaster_core::protocol::RobotReport;

    fn seen(id: u8, hp: u16, marker: Option<MarkerId>) -> RobotReport {
        RobotReport { robot_id: id, hp, max_hp: 100, marker, kills: 0, damage_dealt: 0 }
    }

    #[test]
    fn the_clock_reads_like_a_scoreboard() {
        assert_eq!(clock(180), "03:00");
        assert_eq!(clock(9), "00:09");
        assert_eq!(clock(0), "00:00");
        assert_eq!(clock(600), "10:00");
    }

    #[test]
    fn a_robot_card_says_what_the_referee_needs_to_know() {
        let mut game = Match::default();
        game.advance(0);
        assert_eq!(robot_state(&game.robots()[0], &game, false).0, "미접속");

        game.report(0, &seen(1, 100, Some(MarkerId::A)));
        game.report(0, &seen(2, 0, None));
        game.report(0, &seen(3, 100, None));
        assert_eq!(robot_state(&game.robots()[0], &game, false).0, "A 거점 보는 중");
        assert_eq!(robot_state(&game.robots()[1], &game, false), ("쓰러짐".to_owned(), RED));
        assert_eq!(robot_state(&game.robots()[2], &game, false).0, "연결됨");
        assert_eq!(robot_state(&game.robots()[2], &game, true), ("번호가 겹침".to_owned(), AMBER));

        game.start();
        game.report(COUNTDOWN_MS, &seen(1, 100, Some(MarkerId::A)));
        game.advance(COUNTDOWN_MS);
        assert_eq!(game.phase(), Phase::Playing);
        assert_eq!(robot_state(&game.robots()[0], &game, false).0, "A 거점 점령 중");

        // 2·3번은 그동안 보고가 없었다.
        assert_eq!(robot_state(&game.robots()[2], &game, false).0, "연결 끊김");
    }

    #[test]
    fn a_marker_of_a_stronghold_that_is_switched_off_is_not_shown_as_capturing() {
        let config =
            MatchConfig { strongholds: [false, true, true, true], ..MatchConfig::default() };
        let mut game = Match::new(config);
        game.advance(0);
        game.report(0, &seen(1, 100, Some(MarkerId::A)));
        assert_eq!(robot_state(&game.robots()[0], &game, false).0, "연결됨");
    }

    #[test]
    fn a_stronghold_row_names_its_state() {
        let mut game = Match::default();
        game.advance(0);
        assert_eq!(stronghold_state(&game.strongholds()[0]).0, "비어 있음");

        game.start();
        let mut now = COUNTDOWN_MS;
        let mut play = |game: &mut Match, reports: &[RobotReport], millis: u64| {
            for _ in 0..millis / 100 {
                now += 100;
                for report in reports {
                    game.report(now, report);
                }
                game.advance(now);
            }
        };
        let red = seen(1, 100, Some(MarkerId::A));
        let blue = seen(5, 100, Some(MarkerId::A));
        play(&mut game, &[red], 1_000);
        assert_eq!(stronghold_state(&game.strongholds()[0]).0, "점령 중");
        play(&mut game, &[red, blue], 1_000);
        assert_eq!(stronghold_state(&game.strongholds()[0]), ("다투는 중".to_owned(), AMBER));
        play(&mut game, &[red], 12_000);
        assert_eq!(stronghold_state(&game.strongholds()[0]), ("빨강 차지".to_owned(), RED));
    }

    #[test]
    fn events_read_as_plain_sentences() {
        let captured = EventKind::Captured { marker: MarkerId::C, team: Team::Blue };
        assert_eq!(event_text(captured), "C 거점을 파랑 팀이 차지");
        assert_eq!(event_color(captured), BLUE);
        let lost = EventKind::Neutralized { marker: MarkerId::B, from: Team::Red };
        assert_eq!(event_text(lost), "B 거점을 빨강 팀이 잃음");
        assert_eq!(event_text(EventKind::Down { robot: 7 }), "7번 쓰러짐");
        assert_eq!(event_color(EventKind::Down { robot: 7 }), BLUE);
        assert_eq!(event_color(EventKind::Joined { robot: 2 }), RED);
    }

    #[test]
    fn the_result_says_who_won_and_why() {
        let result = MatchResult {
            outcome: Outcome::Win(Team::Blue),
            reason: EndReason::TimeUp,
            decided_by: DecidedBy::Score,
            strongholds: [2, 2],
            scores: [340, 420],
        };
        assert_eq!(result_title(&result), ("파랑 팀 승리".to_owned(), BLUE));
        assert_eq!(result_reason(&result), "시간 종료 · 거점 수가 같아 점수로 결정");

        let draw = MatchResult {
            outcome: Outcome::Draw,
            reason: EndReason::Stopped,
            decided_by: DecidedBy::Nothing,
            strongholds: [0, 0],
            scores: [0, 0],
        };
        assert_eq!(result_title(&draw).0, "무승부");
        assert_eq!(result_reason(&draw), "심판이 끝냄 · 거점 수와 점수가 모두 같음");
    }
}
