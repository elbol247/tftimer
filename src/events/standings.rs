//! Round-robin standings table.

use serde::Serialize;

/// A played round-robin fixture: `a` goals for `team_a`, `b` for `team_b`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RrResult {
    pub team_a: i64,
    pub team_b: i64,
    pub a: i64,
    pub b: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StandingRow {
    pub team: i64,
    pub played: u32,
    pub won: u32,
    pub drawn: u32,
    pub lost: u32,
    pub goals_for: i64,
    pub goals_against: i64,
}

pub fn table(teams: &[i64], results: &[RrResult]) -> Vec<StandingRow> {
    let mut rows: Vec<StandingRow> = teams
        .iter()
        .map(|&team| StandingRow { team, played: 0, won: 0, drawn: 0, lost: 0, goals_for: 0, goals_against: 0 })
        .collect();
    for res in results {
        for (team, gf, ga) in [(res.team_a, res.a, res.b), (res.team_b, res.b, res.a)] {
            if let Some(row) = rows.iter_mut().find(|r| r.team == team) {
                row.played += 1;
                row.goals_for += gf;
                row.goals_against += ga;
                match gf.cmp(&ga) {
                    std::cmp::Ordering::Greater => row.won += 1,
                    std::cmp::Ordering::Equal => row.drawn += 1,
                    std::cmp::Ordering::Less => row.lost += 1,
                }
            }
        }
    }

    // Most wins, then goal difference; equal runs are broken further below.
    let key = |r: &StandingRow| (std::cmp::Reverse(r.won), std::cmp::Reverse(r.goals_for - r.goals_against));
    rows.sort_by_key(|r| (key(r), r.team));

    let mut out = Vec::with_capacity(rows.len());
    let mut i = 0;
    while i < rows.len() {
        let mut j = i + 1;
        while j < rows.len() && key(&rows[j]) == key(&rows[i]) {
            j += 1;
        }
        let mut group = rows[i..j].to_vec();
        // Goals for, then lower team number (the sort above already ordered by number).
        group.sort_by_key(|r| (std::cmp::Reverse(r.goals_for), r.team));
        // Head-to-head only decides a tie between exactly two teams.
        if group.len() == 2 {
            let (x, y) = (group[0].team, group[1].team);
            if head_to_head_winner(results, x, y) == Some(y) {
                group.swap(0, 1);
            }
        }
        out.extend(group);
        i = j;
    }
    out
}

/// The team that won their match, or None if they drew or never met.
fn head_to_head_winner(results: &[RrResult], x: i64, y: i64) -> Option<i64> {
    let res = results
        .iter()
        .find(|r| (r.team_a, r.team_b) == (x, y) || (r.team_a, r.team_b) == (y, x))?;
    match res.a.cmp(&res.b) {
        std::cmp::Ordering::Greater => Some(res.team_a),
        std::cmp::Ordering::Less => Some(res.team_b),
        std::cmp::Ordering::Equal => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(team_a: i64, team_b: i64, a: i64, b: i64) -> RrResult {
        RrResult { team_a, team_b, a, b }
    }

    fn order(rows: &[StandingRow]) -> Vec<i64> {
        rows.iter().map(|x| x.team).collect()
    }

    #[test]
    fn ranks_by_wins_then_difference() {
        // 1 and 2 each win once and draw once; 1 has the better goal difference.
        let res = [r(1, 3, 10, 0), r(2, 3, 10, 9), r(1, 2, 5, 5)];
        assert_eq!(order(&table(&[3, 2, 1], &res)), vec![1, 2, 3]);
    }

    #[test]
    fn head_to_head_breaks_two_way_tie() {
        // 1 and 2: one win, one loss, difference 0, goals for 18; 2 beat 1.
        let res = [r(2, 1, 10, 8), r(1, 3, 10, 8), r(2, 4, 8, 10)];
        let rows = table(&[1, 2, 3, 4], &res);
        assert_eq!(order(&rows), vec![4, 2, 1, 3]);
    }

    #[test]
    fn head_to_head_draw_falls_through_to_goals_for() {
        // 1 and 2 drew; equal wins and difference; 2 scored more overall.
        let res = [r(1, 2, 5, 5), r(1, 3, 10, 8), r(2, 4, 10, 8), r(3, 1, 8, 10), r(4, 2, 8, 10)];
        let rows = table(&[1, 2, 3, 4], &res);
        assert_eq!(order(&rows)[..2], [1, 2]);
        let res = [r(1, 2, 5, 5), r(1, 3, 10, 8), r(2, 4, 12, 10)];
        assert_eq!(order(&table(&[1, 2, 3, 4], &res))[..2], [2, 1]);
    }

    #[test]
    fn three_way_tie_skips_head_to_head() {
        // Everyone 1 win, 1 loss, difference 0, 15 goals for: lower number first.
        let res = [r(1, 2, 10, 5), r(2, 3, 10, 5), r(3, 1, 10, 5)];
        assert_eq!(order(&table(&[3, 2, 1], &res)), vec![1, 2, 3]);
        // Goals for decides before the number: 3 and 1 score 17, 2 scores 15.
        let res = [r(1, 2, 10, 5), r(2, 3, 10, 5), r(3, 1, 12, 7)];
        assert_eq!(order(&table(&[1, 2, 3], &res)), vec![1, 3, 2]);
    }

    #[test]
    fn draws_counted() {
        let rows = table(&[1, 2], &[r(1, 2, 7, 7)]);
        for row in &rows {
            assert_eq!((row.played, row.won, row.drawn, row.lost), (1, 0, 1, 0));
            assert_eq!((row.goals_for, row.goals_against), (7, 7));
        }
        assert_eq!(order(&rows), vec![1, 2]);
    }

    #[test]
    fn team_with_no_matches_listed() {
        let rows = table(&[1, 2, 3], &[r(2, 3, 5, 5)]);
        assert_eq!(order(&rows), vec![2, 3, 1]);
        assert_eq!(rows[2].played, 0);
    }

    #[test]
    fn kapustnica_2026() {
        let res = [
            r(1, 2, 10, 8), r(1, 4, 10, 4), r(2, 3, 5, 10), r(1, 6, 4, 10), r(1, 3, 3, 10),
            r(2, 4, 4, 10), r(3, 6, 10, 3), r(1, 5, 10, 2), r(2, 6, 6, 10), r(4, 5, 10, 4),
            r(5, 6, 4, 10), r(3, 4, 10, 4), r(2, 5, 10, 4), r(4, 6, 3, 10), r(3, 5, 10, 0),
            r(7, 1, 3, 10), r(7, 4, 4, 10), r(7, 3, 8, 10), r(7, 6, 4, 10), r(7, 2, 4, 10),
            r(7, 5, 3, 10),
        ];
        let rows = table(&[1, 2, 3, 4, 5, 6, 7], &res);
        assert_eq!(order(&rows), vec![3, 6, 1, 4, 2, 5, 7]);
        let t3 = &rows[0];
        assert_eq!((t3.won, t3.lost, t3.goals_for, t3.goals_against), (6, 0, 60, 23));
        let t7 = &rows[6];
        assert_eq!((t7.won, t7.lost, t7.goals_for, t7.goals_against), (0, 6, 26, 60));
    }
}
