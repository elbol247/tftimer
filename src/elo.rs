use crate::models::{MatchRating, MatchRatings, EloRating, EloStats, Player};
use rusqlite::{Connection, Result};
use std::collections::HashMap;

pub const INITIAL_RATING: f64 = 1200.0;

// Base K-factor. Because the margin-of-victory multiplier below can amplify
// per-match swings (especially for upset wins), K is kept lower than a plain
// Elo K so a single blowout can't produce runaway rating changes.
const K_FACTOR: f64 = 12.0;

// Margin-of-victory bonus. The standard Elo update `K * (actual - expected)`
// already gives expected results a small swing (a heavy favourite winning
// gains little; an underdog losing loses little). This factor only *modestly*
// rewards winning by a large margin and does NOT depend on who was favoured,
// so an expected win stays small no matter how lopsided the score is.
//
// `MOV_COEF` controls how fast the bonus grows with the score gap; `MOV_CAP`
// is a hard ceiling so extreme blowouts can't explode ratings.
const MOV_COEF: f64 = 0.6;
const MOV_CAP: f64 = 2.5;

/// Recompute every rating from the full match history, in its own transaction.
pub fn recalculate_and_save_ratings(conn: &mut Connection) -> Result<Vec<EloRating>> {
    let tx = conn.transaction()?;
    let ratings = recalculate_in(&tx)?;
    tx.commit()?;
    Ok(ratings)
}

/// Recompute every rating from the full match history on the given connection.
///
/// Does not manage a transaction itself: callers pass a `Transaction` so the
/// wipe + rebuild of `match_ratings` (and usually the match write that
/// triggered it) is atomic, and so the thousands of inserts commit once
/// instead of once per row.
pub fn recalculate_in(conn: &Connection) -> Result<Vec<EloRating>> {
    conn.execute("DELETE FROM match_ratings", [])?;

    let matches = load_replay_matches(conn, None)?;
    // Stored snapshots are rounded to 2 decimals; the running value is not.
    let mut snapshots: Vec<(i64, i64, f64)> = Vec::new();
    let finals = replay(&matches, |match_id, player_id, rating| {
        snapshots.push((match_id, player_id, (rating * 100.0).round() / 100.0));
    });

    let mut insert = conn.prepare(
        "INSERT OR REPLACE INTO match_ratings (match_id, player_id, rating) VALUES (?1, ?2, ?3)",
    )?;
    for snap in snapshots {
        insert.execute(snap)?;
    }

    // Every player is returned, unrated ones at the initial rating.
    let mut ratings: Vec<EloRating> = crate::models::list_players(conn)?
        .into_iter()
        .map(|p| {
            let (rating, matches) = finals.get(&p.id).copied().unwrap_or((INITIAL_RATING, 0));
            EloRating { player: p, rating, matches }
        })
        .collect();
    ratings.sort_by(|a, b| b.rating.total_cmp(&a.rating));
    Ok(ratings)
}

/// One match as the Elo replay sees it.
pub struct ReplayMatch {
    pub id: i64,
    pub team1: Vec<i64>,
    pub team2: Vec<i64>,
    pub team1_score: Option<i64>,
    pub team2_score: Option<i64>,
    pub winner: Option<i64>,
}

/// Load matches (with rosters) in replay order, i.e. by match id.
/// `session_ids = None` loads every match; `Some(ids)` only those sessions'.
pub fn load_replay_matches(conn: &Connection, session_ids: Option<&[i64]>) -> Result<Vec<ReplayMatch>> {
    // Session ids are integers from the database, so inlining them is safe.
    let filter = match session_ids {
        None => String::new(),
        Some(ids) => {
            let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
            format!("WHERE m.session_id IN ({list})")
        }
    };

    let mut rosters: HashMap<i64, (Vec<i64>, Vec<i64>)> = HashMap::new();
    {
        let mut stmt = conn.prepare(&format!(
            "SELECT mp.match_id, mp.player_id, mp.team FROM match_players mp
             JOIN matches m ON m.id = mp.match_id {filter}
             ORDER BY mp.match_id, mp.player_id"
        ))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?;
        for row in rows {
            let (match_id, player_id, team) = row?;
            let entry = rosters.entry(match_id).or_default();
            match team {
                1 => entry.0.push(player_id),
                2 => entry.1.push(player_id),
                _ => {}
            }
        }
    }

    conn.prepare(&format!(
        "SELECT m.id, m.team1_score, m.team2_score, m.winner FROM matches m {filter} ORDER BY m.id ASC"
    ))?
    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
    .map(|row| {
        let (id, team1_score, team2_score, winner) = row?;
        let (team1, team2) = rosters.remove(&id).unwrap_or_default();
        Ok(ReplayMatch { id, team1, team2, team1_score, team2_score, winner })
    })
    .collect()
}

/// Replay matches in the given order from the initial rating.
///
/// Calls `on_snapshot(match_id, player_id, rating)` with each player's
/// unrounded rating after every match, and returns each player's final
/// (unrounded rating, matches played). Matches with an empty team are skipped.
pub fn replay(
    matches: &[ReplayMatch],
    mut on_snapshot: impl FnMut(i64, i64, f64),
) -> HashMap<i64, (f64, u32)> {
    let mut state: HashMap<i64, (f64, u32)> = HashMap::new();

    for m in matches {
        if m.team1.is_empty() || m.team2.is_empty() {
            continue;
        }

        let team_avg = |team: &[i64], state: &HashMap<i64, (f64, u32)>| {
            team.iter()
                .map(|id| state.get(id).map_or(INITIAL_RATING, |s| s.0))
                .sum::<f64>()
                / team.len() as f64
        };
        let team1_expected = expected_score(team_avg(&m.team1, &state), team_avg(&m.team2, &state));
        let team2_expected = 1.0 - team1_expected;

        let (team1_actual, team2_actual) = match m.winner {
            Some(1) => (1.0, 0.0),
            Some(2) => (0.0, 1.0),
            _ => (0.5, 0.5),
        };

        // Margin-of-victory factor: starts at exactly 1.0 for a 1-goal game
        // (so a close result equals plain Elo) and grows slowly with the score
        // gap, capped at `MOV_CAP`. It multiplies the standard Elo update, so
        // an expected win (favourite beats a much weaker team) stays small,
        // while a dominant win is worth somewhat more. The factor depends only
        // on the score margin, not on the pre-match ratings — that part is
        // already handled by `(actual - expected)`.
        //
        //   MOV_factor = 1 + MOV_COEF * (ln(|pd| + 1) - ln(2))
        //
        // Examples (pd = final score difference):
        //   pd=1  -> 1.00   (plain Elo)
        //   pd=2  -> 1.16
        //   pd=5  -> 1.44
        //   pd=8  -> 1.90
        //   pd=10 -> 2.02
        let mov_factor = match (m.winner, m.team1_score, m.team2_score) {
            (Some(_), Some(s1), Some(s2)) => {
                let pd = ((s1 - s2).abs() as f64) + 1.0;
                let f = 1.0 + MOV_COEF * (pd.ln() - 2.0_f64.ln());
                f.clamp(1.0, MOV_CAP)
            }
            _ => 1.0,
        };

        // Expectations above were computed before any update, so team order
        // doesn't leak into the result.
        for (team, actual, expected) in [
            (&m.team1, team1_actual, team1_expected),
            (&m.team2, team2_actual, team2_expected),
        ] {
            for &player_id in team {
                let s = state.entry(player_id).or_insert((INITIAL_RATING, 0));
                s.0 += K_FACTOR * mov_factor * (actual - expected);
                s.1 += 1;
                on_snapshot(m.id, player_id, s.0);
            }
        }
    }
    state
}

/// Elo computed only from the given sessions' matches, everyone starting at
/// the initial rating. Ratings are rounded to 2 decimals; only players with at
/// least one match are returned, sorted by rating desc, then name.
pub fn competition_ratings(conn: &Connection, session_ids: &[i64]) -> Result<Vec<EloRating>> {
    if session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let finals = replay(&load_replay_matches(conn, Some(session_ids))?, |_, _, _| {});
    let mut out: Vec<EloRating> = crate::models::list_players(conn)?
        .into_iter()
        .filter_map(|p| {
            finals.get(&p.id).map(|&(rating, matches)| EloRating {
                player: p,
                rating: (rating * 100.0).round() / 100.0,
                matches,
            })
        })
        .collect();
    out.sort_by(|a, b| b.rating.total_cmp(&a.rating).then_with(|| a.player.name.cmp(&b.player.name)));
    Ok(out)
}

/// Team 1's pre-match win probability for every rated match in a session,
/// keyed by match id: the Elo expected score of team 1's average
/// `rating_before` against team 2's, the same formula the replay uses.
/// Stored snapshots are rounded to 2 decimals, so this can differ from the
/// replay's own expectation in the far decimals only. Unrated matches (one
/// side empty) are absent.
pub fn session_win_probabilities(conn: &Connection, session_id: i64) -> Result<HashMap<i64, f64>> {
    let ratings = get_match_ratings_for_session(conn, session_id)?;
    let mut stmt = conn.prepare(
        "SELECT mp.match_id, mp.player_id, mp.team FROM match_players mp
         JOIN matches m ON m.id = mp.match_id WHERE m.session_id = ?1",
    )?;
    // match_id -> (team1 player ids, team2 player ids)
    let mut rosters: HashMap<i64, (Vec<i64>, Vec<i64>)> = HashMap::new();
    for row in stmt.query_map([session_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))? {
        let (match_id, player_id, team) = row?;
        let entry = rosters.entry(match_id).or_default();
        match team {
            1 => entry.0.push(player_id),
            2 => entry.1.push(player_id),
            _ => {}
        }
    }

    let mut out = HashMap::new();
    for (match_id, (team1, team2)) in rosters {
        let Some(snaps) = ratings.get(&match_id) else { continue };
        let team_avg = |team: &[i64]| -> Option<f64> {
            if team.is_empty() {
                return None;
            }
            let sum = team
                .iter()
                .map(|id| snaps.iter().find(|s| s.player.id == *id).map(|s| s.rating_before))
                .sum::<Option<f64>>()?;
            Some(sum / team.len() as f64)
        };
        if let (Some(a), Some(b)) = (team_avg(&team1), team_avg(&team2)) {
            out.insert(match_id, expected_score(a, b));
        }
    }
    Ok(out)
}

/// Standard Elo expected score of a team rated `a` against a team rated `b`.
fn expected_score(a: f64, b: f64) -> f64 {
    1.0 / (1.0 + 10.0f64.powf((b - a) / 400.0))
}

/// Get current Elo ratings (from database, or calculate if not saved)
pub fn get_elo_ratings(conn: &Connection) -> Result<Vec<EloRating>> {
    // A player's current rating is the snapshot from their most recent match.
    // Players who have not played any rated match start at the initial rating.
    // `matches` counts how many rated matches the player has participated in.
    let initial: f64 = INITIAL_RATING;
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name,
                COALESCE(latest.rating, ?1) AS rating,
                COALESCE(cnt.matches, 0) AS matches
         FROM players p
         LEFT JOIN (
             SELECT mr.player_id, mr.rating
             FROM match_ratings mr
             WHERE mr.match_id = (
                 SELECT MAX(mr2.match_id) FROM match_ratings mr2 WHERE mr2.player_id = mr.player_id
             )
         ) latest ON latest.player_id = p.id
         LEFT JOIN (
             SELECT player_id, COUNT(*) AS matches FROM match_ratings GROUP BY player_id
         ) cnt ON cnt.player_id = p.id
         ORDER BY p.id"
    )?;
    let ratings = stmt
        .query_map([initial], |row| {
            Ok(EloRating {
                player: crate::models::Player { id: row.get(0)?, name: row.get(1)? },
                rating: row.get(2)?,
                matches: row.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;
    let mut result: Vec<EloRating> = ratings;
    result.sort_by(|a, b| b.rating.total_cmp(&a.rating));
    Ok(result)
}

/// Get Elo stats with full information
pub fn get_elo_stats(conn: &Connection) -> Result<EloStats> {
    let ratings = get_elo_ratings(conn)?;
    Ok(EloStats {
        k_factor: K_FACTOR,
        initial_rating: INITIAL_RATING,
        ratings,
    })
}

/// Outcome of [`predict_match`].
pub enum Prediction {
    /// (win_prob_team1, win_prob_team2)
    Probabilities(f64, f64),
    /// A team was empty or referenced player ids that don't exist.
    Invalid(String),
}

/// Predict match outcome based on current ratings.
pub fn predict_match(
    conn: &Connection,
    team1_players: &[i64],
    team2_players: &[i64],
) -> Result<Prediction> {
    if team1_players.is_empty() || team2_players.is_empty() {
        return Ok(Prediction::Invalid("Both teams must have at least one player".into()));
    }

    // get_elo_ratings lists every player (unrated ones at the initial rating),
    // so an id missing from this map is not a player at all.
    let rating_map: HashMap<i64, f64> = get_elo_ratings(conn)?
        .iter()
        .map(|r| (r.player.id, r.rating))
        .collect();

    let mut unknown: Vec<i64> = team1_players
        .iter()
        .chain(team2_players)
        .copied()
        .filter(|id| !rating_map.contains_key(id))
        .collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        unknown.dedup();
        return Ok(Prediction::Invalid(format!("Unknown player id(s): {unknown:?}")));
    }

    let avg = |team: &[i64]| team.iter().map(|id| rating_map[id]).sum::<f64>() / team.len() as f64;
    let p1 = expected_score(avg(team1_players), avg(team2_players));
    Ok(Prediction::Probabilities(p1, 1.0 - p1))
}

/// Get rating snapshots for a specific match, including each player's rating
/// at the *start* of the match (`rating_before`) so the per-match Elo change
/// can be displayed. `rating_before` is derived with SQL `LAG` over a player's
/// entire match history (across sessions); it equals the initial rating for a
/// player's very first match. The CTE computes the window over all rows before
/// the `match_id` filter is applied, otherwise the first match in view would
/// lose the carried-over rating from earlier sessions.
pub fn get_match_rating_snapshots(conn: &Connection, match_id: i64) -> Result<Vec<MatchRating>> {
    let mut stmt = conn.prepare(
        "WITH rated AS (
             SELECT player_id, match_id, rating,
                    LAG(rating) OVER (PARTITION BY player_id ORDER BY match_id) AS rating_before
             FROM match_ratings
         )
         SELECT p.id, p.name, r.rating, r.rating_before
         FROM rated r
         JOIN players p ON p.id = r.player_id
         WHERE r.match_id = ?1
         ORDER BY p.id",
    )?;
    let rows = stmt
        .query_map([match_id], |row| {
            Ok((
                Player { id: row.get(0)?, name: row.get(1)? },
                row.get::<_, f64>(2)?,
                row.get::<_, Option<f64>>(3)?,
            ))
        })?
        .collect::<Result<Vec<(Player, f64, Option<f64>)>>>()?;

    Ok(rows
        .into_iter()
        .map(|(player, rating, before)| MatchRating {
            match_id,
            player,
            rating,
            rating_before: before.unwrap_or(INITIAL_RATING),
        })
        .collect())
}

/// Get all match ratings for a session
/// Returns a map of match_id -> Vec<MatchRating>.
///
/// Each `MatchRating` also carries `rating_before` (the player's rating at the
/// start of that match) so the UI can display the per-match Elo change. The
/// start-of-match rating is recovered with SQL `LAG` over the player's *entire*
/// match history (across sessions), via a CTE, before the session filter is
/// applied — otherwise the first match of a session would lose the
/// carried-over rating from earlier sessions.
pub fn get_match_ratings_for_session(conn: &Connection, session_id: i64) -> Result<MatchRatings> {
    let mut stmt = conn.prepare(
        "WITH rated AS (
             SELECT player_id, match_id, rating,
                    LAG(rating) OVER (PARTITION BY player_id ORDER BY match_id) AS rating_before
             FROM match_ratings
         )
         SELECT r.match_id, p.id, p.name, r.rating, r.rating_before
         FROM rated r
         JOIN players p ON p.id = r.player_id
         WHERE r.match_id IN (SELECT id FROM matches WHERE session_id = ?1)
         ORDER BY r.match_id, p.id",
    )?;
    let rows = stmt
        .query_map([session_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                Player { id: row.get(1)?, name: row.get(2)? },
                row.get::<_, f64>(3)?,
                row.get::<_, Option<f64>>(4)?,
            ))
        })?
        .collect::<Result<Vec<(i64, Player, f64, Option<f64>)>>>()?;

    let mut ratings: std::collections::HashMap<i64, Vec<MatchRating>> = std::collections::HashMap::new();
    for (match_id, player, rating, before) in rows {
        ratings.entry(match_id).or_default().push(MatchRating {
            match_id,
            player,
            rating,
            rating_before: before.unwrap_or(INITIAL_RATING),
        });
    }

    Ok(ratings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;

    fn seed_1v1(conn: &Connection, matches: &[(i64, i64, Option<i64>)]) {
        conn.execute_batch(
            "INSERT INTO players (name) VALUES ('Alice'), ('Bob');
             INSERT INTO sessions (started_at, duration_s) VALUES ('2026-01-01 00:00:00', 3600);",
        ).unwrap();
        for (i, &(s1, s2, w)) in matches.iter().enumerate() {
            let id = i as i64 + 1;
            conn.execute(
                "INSERT INTO matches (id, session_id, team1_score, team2_score, winner) VALUES (?1, 1, ?2, ?3, ?4)",
                (id, s1, s2, w),
            ).unwrap();
            conn.execute("INSERT INTO match_players VALUES (?1, 1, 1), (?1, 2, 2)", [id]).unwrap();
        }
    }

    fn rating_of(ratings: &[EloRating], id: i64) -> f64 {
        ratings.iter().find(|r| r.player.id == id).unwrap().rating
    }

    #[test]
    fn test_recalculate_ratings_empty_db() {
        let (path, mut conn) = db::open_temp("elo_empty");
        let ratings = recalculate_and_save_ratings(&mut conn).unwrap();
        assert!(ratings.is_empty());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_one_goal_win_is_plain_elo() {
        let (path, mut conn) = db::open_temp("elo_plain");
        seed_1v1(&conn, &[(10, 9, Some(1))]);
        let r = recalculate_and_save_ratings(&mut conn).unwrap();
        // Equal ratings, 1-goal margin: +/- K * 0.5 exactly.
        assert_eq!(rating_of(&r, 1), INITIAL_RATING + K_FACTOR / 2.0);
        assert_eq!(rating_of(&r, 2), INITIAL_RATING - K_FACTOR / 2.0);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_margin_of_victory_increases_swing() {
        let (path, mut conn) = db::open_temp("elo_mov");
        seed_1v1(&conn, &[(10, 0, Some(1))]);
        let r = recalculate_and_save_ratings(&mut conn).unwrap();
        let gain = rating_of(&r, 1) - INITIAL_RATING;
        assert!(gain > K_FACTOR / 2.0, "blowout should gain more than a 1-goal win, got {gain}");
        assert!(gain <= K_FACTOR / 2.0 * MOV_CAP);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_draw_between_equals_changes_nothing() {
        let (path, mut conn) = db::open_temp("elo_draw");
        seed_1v1(&conn, &[(5, 5, None)]);
        let r = recalculate_and_save_ratings(&mut conn).unwrap();
        assert_eq!(rating_of(&r, 1), INITIAL_RATING);
        assert_eq!(rating_of(&r, 2), INITIAL_RATING);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_snapshots_and_rating_before() {
        let (path, mut conn) = db::open_temp("elo_snap");
        seed_1v1(&conn, &[(10, 9, Some(1)), (10, 9, Some(1))]);
        recalculate_and_save_ratings(&mut conn).unwrap();
        let snaps = get_match_rating_snapshots(&conn, 2).unwrap();
        let alice = snaps.iter().find(|s| s.player.id == 1).unwrap();
        assert_eq!(alice.rating_before, INITIAL_RATING + K_FACTOR / 2.0);
        assert!(alice.rating > alice.rating_before);
        // get_elo_ratings agrees with the latest snapshot.
        let current = get_elo_ratings(&conn).unwrap();
        assert_eq!(rating_of(&current, 1), alice.rating);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_predict_match() {
        let (path, mut conn) = db::open_temp("elo_predict");
        seed_1v1(&conn, &[(10, 9, Some(1))]);
        recalculate_and_save_ratings(&mut conn).unwrap();
        match predict_match(&conn, &[1], &[2]).unwrap() {
            Prediction::Probabilities(p1, p2) => {
                assert!(p1 > 0.5);
                assert!((p1 + p2 - 1.0).abs() < 1e-12);
            }
            Prediction::Invalid(m) => panic!("unexpected: {m}"),
        }
        assert!(matches!(predict_match(&conn, &[1], &[42]).unwrap(), Prediction::Invalid(_)));
        assert!(matches!(predict_match(&conn, &[], &[2]).unwrap(), Prediction::Invalid(_)));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_dropped_transaction_rolls_back() {
        let (path, mut conn) = db::open_temp("elo_rollback");
        seed_1v1(&conn, &[(10, 9, Some(1))]);
        recalculate_and_save_ratings(&mut conn).unwrap();
        let count = |c: &Connection| -> i64 {
            c.query_row("SELECT COUNT(*) FROM match_ratings", [], |r| r.get(0)).unwrap()
        };
        let before = count(&conn);

        // Simulate an error path: work inside a transaction that is never committed.
        {
            let tx = conn.transaction().unwrap();
            recalculate_in(&tx).unwrap();
            tx.execute("DELETE FROM match_ratings", []).unwrap();
        }
        assert_eq!(count(&conn), before);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    fn all_session_ids(conn: &Connection) -> Vec<i64> {
        conn.prepare("SELECT id FROM sessions ORDER BY id").unwrap()
            .query_map([], |r| r.get(0)).unwrap()
            .collect::<Result<_>>().unwrap()
    }

    #[test]
    fn competition_ratings_match_global_over_everything() {
        let (path, mut conn) = db::open_temp("elo_comp_all");
        seed_1v1(&conn, &[(10, 9, Some(1)), (3, 10, Some(2)), (10, 0, Some(1))]);
        recalculate_and_save_ratings(&mut conn).unwrap();

        let global: Vec<(i64, f64, u32)> = get_elo_ratings(&conn).unwrap().into_iter()
            .filter(|r| r.matches > 0)
            .map(|r| (r.player.id, r.rating, r.matches)).collect();
        let comp: Vec<(i64, f64, u32)> = competition_ratings(&conn, &all_session_ids(&conn)).unwrap()
            .into_iter().map(|r| (r.player.id, r.rating, r.matches)).collect();
        assert_eq!(comp, global);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn competition_ratings_start_fresh() {
        let (path, conn) = db::open_temp("elo_comp_fresh");
        // Session 1: Alice wins twice. Session 2: Alice wins once, 10-9.
        seed_1v1(&conn, &[(10, 0, Some(1)), (10, 0, Some(1))]);
        conn.execute("INSERT INTO sessions (started_at, duration_s) VALUES ('2026-02-01 00:00:00', 600)", []).unwrap();
        conn.execute("INSERT INTO matches (id, session_id, team1_score, team2_score, winner) VALUES (3, 2, 10, 9, 1)", []).unwrap();
        conn.execute("INSERT INTO match_players VALUES (3, 1, 1), (3, 2, 2)", []).unwrap();

        let r = competition_ratings(&conn, &[2]).unwrap();
        assert_eq!(rating_of(&r, 1), INITIAL_RATING + K_FACTOR / 2.0);
        assert_eq!(rating_of(&r, 2), INITIAL_RATING - K_FACTOR / 2.0);
        assert!(r.iter().all(|e| e.matches == 1));
        assert_eq!(r[0].player.name, "Alice", "sorted by rating desc");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn competition_ratings_empty() {
        let (path, conn) = db::open_temp("elo_comp_empty");
        seed_1v1(&conn, &[]);
        assert!(competition_ratings(&conn, &[]).unwrap().is_empty());
        assert!(competition_ratings(&conn, &[1]).unwrap().is_empty(), "session with no matches");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn test_session_win_probabilities() {
        let (path, mut conn) = db::open_temp("elo_win_prob");
        // Match 1: Alice beats Bob; match 2: rematch; match 3: Bob alone (no opponent).
        seed_1v1(&conn, &[(10, 5, Some(1)), (10, 8, Some(1))]);
        conn.execute("INSERT INTO matches (id, session_id) VALUES (3, 1)", []).unwrap();
        conn.execute("INSERT INTO match_players VALUES (3, 2, 1)", []).unwrap();
        recalculate_and_save_ratings(&mut conn).unwrap();

        let probs = session_win_probabilities(&conn, 1).unwrap();
        // Both start at the initial rating: a coin flip.
        assert!((probs[&1] - 0.5).abs() < 1e-9);
        // Before the rematch Alice is ahead, so team 1 is the favourite, and the
        // value is the standard Elo expectation of the pre-match ratings.
        let r = &get_match_ratings_for_session(&conn, 1).unwrap()[&2];
        let before = |id: i64| r.iter().find(|m| m.player.id == id).unwrap().rating_before;
        assert!((probs[&2] - expected_score(before(1), before(2))).abs() < 1e-9);
        assert!(probs[&2] > 0.5);
        // A match with an empty side is not rated, so it has no probability.
        assert!(!probs.contains_key(&3));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
