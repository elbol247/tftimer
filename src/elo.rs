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

    let players = crate::models::list_players(conn)?;
    let mut player_map: HashMap<i64, EloRating> = players
        .iter()
        .map(|p| (p.id, EloRating { player: p.clone(), rating: INITIAL_RATING, matches: 0 }))
        .collect();

    // All rosters in one query: match_id -> (team1 ids, team2 ids).
    let mut rosters: HashMap<i64, (Vec<i64>, Vec<i64>)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT match_id, player_id, team FROM match_players ORDER BY match_id, player_id",
        )?;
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

    // Matches in chronological order (ids are assigned in insertion order).
    let matches: Vec<(i64, Option<i64>, Option<i64>, Option<i64>)> = conn
        .prepare("SELECT id, team1_score, team2_score, winner FROM matches ORDER BY id ASC")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?
        .collect::<Result<Vec<_>>>()?;

    let mut insert = conn.prepare(
        "INSERT OR REPLACE INTO match_ratings (match_id, player_id, rating) VALUES (?1, ?2, ?3)",
    )?;

    for (match_id, t1_score, t2_score, winner) in matches {
        let Some((team1, team2)) = rosters.get(&match_id) else { continue };
        if team1.is_empty() || team2.is_empty() {
            continue;
        }

        let team_avg = |team: &[i64], map: &HashMap<i64, EloRating>| {
            team.iter()
                .map(|id| map.get(id).map_or(INITIAL_RATING, |r| r.rating))
                .sum::<f64>()
                / team.len() as f64
        };
        let team1_rating = team_avg(team1, &player_map);
        let team2_rating = team_avg(team2, &player_map);

        let team1_expected = expected_score(team1_rating, team2_rating);
        let team2_expected = 1.0 - team1_expected;

        let (team1_actual, team2_actual) = match winner {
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
        let mov_factor = match (winner, t1_score, t2_score) {
            (Some(_), Some(s1), Some(s2)) => {
                let pd = ((s1 - s2).abs() as f64) + 1.0;
                let f = 1.0 + MOV_COEF * (pd.ln() - 2.0_f64.ln());
                f.max(1.0).min(MOV_CAP)
            }
            _ => 1.0,
        };

        for (team, actual, expected) in [
            (team1, team1_actual, team1_expected),
            (team2, team2_actual, team2_expected),
        ] {
            for &player_id in team {
                let rating = player_map.entry(player_id).or_insert_with(|| EloRating {
                    player: Player { id: player_id, name: String::new() },
                    rating: INITIAL_RATING,
                    matches: 0,
                });
                rating.rating += K_FACTOR * mov_factor * (actual - expected);
                rating.matches += 1;
                // Stored snapshot is rounded to 2 decimals; the running value is not.
                let rounded = (rating.rating * 100.0).round() / 100.0;
                insert.execute((match_id, player_id, rounded))?;
            }
        }
    }

    let mut ratings: Vec<EloRating> = player_map.into_values().collect();
    ratings.sort_by(|a, b| b.rating.total_cmp(&a.rating));
    Ok(ratings)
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
}
