//! 로봇 없이 화면을 확인하기 위한 대본. 시간만 넣으면 그때 각 로봇이 보낼 보고가 나온다.

use robomaster_core::battle::{MarkerId, COUNTDOWN_MS};
use robomaster_core::protocol::RobotReport;

/// 대본이 시작되고 이만큼 지나면 경기를 시작한다.
pub const AUTO_START_MS: u64 = 1_000;
/// 카운트다운이 끝나 경기가 실제로 시작되는 때
pub const MATCH_BEGINS_MS: u64 = AUTO_START_MS + COUNTDOWN_MS;

/// (로봇, 거점, 시작, 끝): 경기 시작 뒤 그 시간(초) 동안 로봇이 그 거점을 보고 있다.
///
/// 줄거리: 빨강이 A·B, 파랑이 C·D를 차지한다. 8번이 A를 빼앗지만 1번이 되찾고,
/// 2번이 D를 노리다 5번에게 막히며, 막판에 3번이 C를 중립으로 돌려 빨강이 2:1로 이긴다.
const WATCH: [(u8, MarkerId, u64, u64); 12] = {
    use MarkerId::{A, B, C, D};
    [
        (1, A, 2, 14),
        (1, A, 100, 122),
        (2, B, 4, 30),
        (2, D, 55, 68),
        (3, C, 150, 165),
        (4, B, 15, 25),
        (5, D, 2, 14),
        (5, D, 58, 76),
        (6, C, 5, 20),
        (7, B, 3, 12),
        (8, A, 60, 82),
        (8, B, 130, 133),
    ]
};

/// `t`는 대본이 시작되고 흐른 시간(1/1000초). 아직 접속하지 않았거나 끊긴 로봇은 `None`.
///
/// 거점 말고도 7번은 30-45초에 쓰러졌다 일어나고, 4번은 40-55초에 연결이 끊기며,
/// 8번은 늦게 들어온다.
pub fn report(id: u8, t: u64) -> Option<RobotReport> {
    let joined_at = match id {
        1..=7 => u64::from(id) * 120,
        8 => 24_000,
        _ => return None,
    };
    if t < joined_at {
        return None;
    }
    let playing = t >= MATCH_BEGINS_MS;
    // 경기가 시작되고 흐른 시간(초)
    let m = t.saturating_sub(MATCH_BEGINS_MS) / 1_000;
    if id == 4 && (40..55).contains(&m) {
        return None;
    }

    let down = id == 7 && (30..45).contains(&m);
    let marker = WATCH
        .iter()
        .find(|(robot, _, from, until)| *robot == id && (*from..*until).contains(&m))
        .map(|(_, marker, ..)| *marker)
        .filter(|_| playing && !down);

    // 10초마다 잃는 체력. 7번은 일어난 뒤 다시 100에서 시작한다.
    let wear = [2, 4, 1, 3, 2, 5, 3, 1][usize::from(id) - 1];
    let since_fresh = if id == 7 && m >= 45 { m - 45 } else { m };
    let hp = if down { 0 } else { 100 - (since_fresh * wear / 10).min(70) as u16 };

    Some(RobotReport {
        robot_id: id,
        hp,
        max_hp: 100,
        marker,
        kills: u16::from(id == 2 && m >= 30),
        damage_dealt: (m * (2 + u64::from(id) % 3)) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use robomaster_core::battle::{DecidedBy, EndReason, EventKind, Link, Match, Outcome, Phase, Team};

    #[test]
    fn every_line_of_the_script_is_a_report_the_referee_accepts() {
        for t in (0..260_000).step_by(100) {
            for id in 1..=8 {
                if let Some(report) = report(id, t) {
                    assert_eq!(report.robot_id, id);
                    assert!(report.hp <= report.max_hp, "{id}번 {t}: {}", report.hp);
                }
            }
        }
        assert_eq!(report(0, 5_000), None);
        assert_eq!(report(9, 5_000), None);
    }

    #[test]
    fn the_script_plays_a_whole_match() {
        let mut game = Match::default();
        game.advance(0);
        let mut started = false;
        let mut lost_a = false;
        let mut t = 0;
        while game.phase() != Phase::Finished && t < 400_000 {
            t += 100;
            if !started && t >= AUTO_START_MS {
                started = game.start();
            }
            for id in 1..=8 {
                if let Some(report) = report(id, t) {
                    game.report(t, &report);
                }
            }
            game.advance(t);
            let red_lost_a = EventKind::Neutralized { marker: MarkerId::A, from: Team::Red };
            lost_a |= game.events().any(|e| e.kind == red_lost_a);

            if t == MATCH_BEGINS_MS + 35_000 {
                assert_eq!(game.robots()[6].hp, 0, "7번은 쓰러져 있어야 한다");
                assert_eq!(game.robots()[6].deaths, 1);
            }
            if t == MATCH_BEGINS_MS + 50_000 {
                assert_eq!(game.robots()[3].link, Link::Lost, "4번은 끊겨 있어야 한다");
            }
        }

        let result = game.result().expect("경기가 끝나야 한다");
        assert_eq!(result.reason, EndReason::TimeUp);
        assert_eq!(result.strongholds, [2, 1]);
        assert_eq!((result.outcome, result.decided_by), (Outcome::Win(Team::Red), DecidedBy::Strongholds));
        let owners: Vec<_> = game.strongholds().iter().map(|s| s.owner).collect();
        assert_eq!(owners, [Some(Team::Red), Some(Team::Red), None, Some(Team::Blue)]);
        assert!(lost_a, "빨강은 A를 한 번 빼앗겼다 되찾는다");
        // 로봇이 거점에 눌러앉아 점수만 쌓는 대본이 되지 않게 한다.
        assert!(result.scores.iter().all(|score| *score < 2_000), "{:?}", result.scores);
        assert_eq!(game.robots()[1].kills, 1);
        assert!(game.robots().iter().all(|r| r.link == Link::Live));
    }
}
