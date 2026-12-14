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
///
/// Each team's total Elo change is split between its players by their
/// individual odds against the opposing average (see [`split_team_change`]);
/// all ratings used for a match are the pre-match ones.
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

        let team1_actual = match m.winner {
            Some(1) => 1.0,
            Some(2) => 0.0,
            _ => 0.5,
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

        // Everything below is computed from the pre-match `state`, so team
        // order doesn't leak into the result. Team 1's total change is
        // `n_avg * K * mov * (actual - E_team1)` with `n_avg` the average team
        // size, and team 2's total is its negation, so every match is
        // zero-sum (even with uneven team sizes) and equals the plain Elo
        // update for equal-size teams. Each total is then split between the
        // teammates by their individual odds (see `split_team_change`), so
        // the weaker teammate gains more from a win and the stronger one
        // loses more from a defeat.
        let n_avg = (m.team1.len() + m.team2.len()) as f64 / 2.0;
        let team1_total = n_avg * K_FACTOR * mov_factor * (team1_actual - team1_expected);
        let totals = [team1_total, -team1_total];
        let opp_avg = [team_avg(&m.team2, &state), team_avg(&m.team1, &state)];
        let mut shares: Vec<Vec<f64>> = Vec::with_capacity(2);
        for (i, team) in [&m.team1, &m.team2].into_iter().enumerate() {
            let ratings: Vec<f64> = team
                .iter()
                .map(|id| state.get(id).map_or(INITIAL_RATING, |s| s.0))
                .collect();
            let total = totals[i];
            shares.push(split_team_change(&ratings, opp_avg[i], total));
        }

        for (team, team_shares) in [&m.team1, &m.team2].into_iter().zip(&shares) {
            for (&player_id, share) in team.iter().zip(team_shares) {
                let s = state.entry(player_id).or_insert((INITIAL_RATING, 0));
                s.0 += share;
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
/// keyed by match id, from the Elo the session shows ([`session_match_ratings`]):
/// the Elo expected score of team 1's average
/// `rating_before` against team 2's, the same formula the replay uses.
/// Stored snapshots are rounded to 2 decimals, so this can differ from the
/// replay's own expectation in the far decimals only. Unrated matches (one
/// side empty) are absent.
pub fn session_win_probabilities(conn: &Connection, session_id: i64) -> Result<HashMap<i64, f64>> {
    let ratings = session_match_ratings(conn, session_id)?;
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

/// Split a team's total Elo change `team_total` between its players.
///
/// Each player's individual expectation against the opposing team's average is
/// `e_i = expected_score(r_i, opp_avg)`. For a gain the weight is `1 - e_i`
/// (the weaker player gains more); for a loss it is `e_i` (the stronger player
/// loses more). Shares are `team_total * w_i / sum(w)`, so they always sum to
/// `team_total`. A zero total gives all zeros; a degenerate weight sum falls
/// back to an equal split. Equal-rated teammates (and 1v1) split equally.
pub fn split_team_change(team_ratings: &[f64], opp_avg: f64, team_total: f64) -> Vec<f64> {
    let n = team_ratings.len();
    if team_total == 0.0 {
        return vec![0.0; n];
    }
    let weights: Vec<f64> = team_ratings
        .iter()
        .map(|&r| {
            let e = expected_score(r, opp_avg);
            if team_total > 0.0 { 1.0 - e } else { e }
        })
        .collect();
    let sum: f64 = weights.iter().sum();
    if sum <= 0.0 {
        return vec![team_total / n as f64; n];
    }
    weights.iter().map(|w| team_total * w / sum).collect()
}

/// SQL for a `rated` CTE: every `match_ratings` row with the player's rating
/// before that match (`rating_before`, NULL for their first rated match).
/// Use as `WITH {RATED_WITH_BEFORE_CTE} SELECT ... FROM rated ...`.
pub(crate) const RATED_WITH_BEFORE_CTE: &str = "rated AS (
    SELECT player_id, match_id, rating,
           LAG(rating) OVER (PARTITION BY player_id ORDER BY match_id) AS rating_before
    FROM match_ratings
)";

/// Standard Elo expected score of a team rated `a` against a team rated `b`.
pub(crate) fn expected_score(a: f64, b: f64) -> f64 {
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
                COALESCE(latest.matches, 0) AS matches
         FROM players p
         LEFT JOIN (
             -- One pass over (player_id, match_id): each player's newest
             -- snapshot and their number of rated matches.
             SELECT player_id, rating, matches FROM (
                 SELECT player_id, rating,
                        ROW_NUMBER() OVER (PARTITION BY player_id ORDER BY match_id DESC) AS rn,
                        COUNT(*) OVER (PARTITION BY player_id) AS matches
                 FROM match_ratings
             ) WHERE rn = 1
         ) latest ON latest.player_id = p.id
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

/// Predict match outcome based on current global ratings.
pub fn predict_match(conn: &Connection, team1_players: &[i64], team2_players: &[i64]) -> Result<Prediction> {
    predict_with(conn, team1_players, team2_players, None)
}

/// Predict a match played in `session_id`, with the Elo that session shows
/// (see [`session_elo_season`]): the season's current ratings, or global ones
/// for a session before the first season.
pub fn predict_for_session(
    conn: &Connection,
    session_id: i64,
    team1_players: &[i64],
    team2_players: &[i64],
) -> Result<Prediction> {
    let Some(season) = session_elo_season(conn, session_id)? else {
        return predict_match(conn, team1_players, team2_players);
    };
    let ids = crate::competitions::session_ids(conn, &season)?;
    let scoped: HashMap<i64, f64> =
        competition_ratings(conn, &ids)?.into_iter().map(|r| (r.player.id, r.rating)).collect();
    predict_with(conn, team1_players, team2_players, Some(&scoped))
}

fn predict_with(
    conn: &Connection,
    team1_players: &[i64],
    team2_players: &[i64],
    scoped: Option<&HashMap<i64, f64>>,
) -> Result<Prediction> {
    if team1_players.is_empty() || team2_players.is_empty() {
        return Ok(Prediction::Invalid("Both teams must have at least one player".into()));
    }

    // get_elo_ratings lists every player (unrated ones at the initial rating),
    // so an id missing from this map is not a player at all.
    let mut rating_map: HashMap<i64, f64> = get_elo_ratings(conn)?
        .iter()
        .map(|r| (r.player.id, r.rating))
        .collect();
    // Scoped ratings replace the global ones; a player without a match in the
    // scope is at the initial rating there.
    if let Some(scoped) = scoped {
        for (id, r) in rating_map.iter_mut() {
            *r = scoped.get(id).copied().unwrap_or(INITIAL_RATING);
        }
    }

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
        &format!(
            "WITH {RATED_WITH_BEFORE_CTE}
         SELECT r.match_id, p.id, p.name, r.rating, r.rating_before
         FROM rated r
         JOIN players p ON p.id = r.player_id
         WHERE r.match_id IN (SELECT id FROM matches WHERE session_id = ?1)
         ORDER BY r.match_id, p.id"
        ),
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

/// The season whose Elo a session shows: the one it falls in (the latest
/// season starting at or before the session). `None` for a session before
/// the first season (or an unknown one); those show global Elo.
pub fn session_elo_season(conn: &Connection, session_id: i64) -> Result<Option<crate::competitions::Competition>> {
    crate::competitions::season_of_session(conn, session_id, &crate::competitions::now_string())
}

/// Per-match ratings (before/after) for a session, in the Elo the session
/// shows: its season's Elo, replayed on demand from that season's matches
/// with everyone starting at the initial rating, or the stored global
/// snapshots ([`get_match_ratings_for_session`]) for a session before the
/// first season. Rounded to 2 decimals like the stored snapshots.
pub fn session_match_ratings(conn: &Connection, session_id: i64) -> Result<MatchRatings> {
    let Some(season) = session_elo_season(conn, session_id)? else {
        return get_match_ratings_for_session(conn, session_id);
    };
    let ids = crate::competitions::session_ids(conn, &season)?;
    let matches = load_replay_matches(conn, Some(&ids))?;
    let wanted: std::collections::HashSet<i64> = conn
        .prepare("SELECT id FROM matches WHERE session_id = ?1")?
        .query_map([session_id], |r| r.get(0))?
        .collect::<Result<_>>()?;
    let players: HashMap<i64, Player> =
        crate::models::list_players(conn)?.into_iter().map(|p| (p.id, p)).collect();
    let round2 = |r: f64| (r * 100.0).round() / 100.0;

    let mut last: HashMap<i64, f64> = HashMap::new();
    let mut out: MatchRatings = HashMap::new();
    replay(&matches, |match_id, player_id, rating| {
        let before = last.insert(player_id, rating).unwrap_or(INITIAL_RATING);
        if !wanted.contains(&match_id) {
            return;
        }
        if let Some(player) = players.get(&player_id) {
            out.entry(match_id).or_default().push(MatchRating {
                match_id,
                player: player.clone(),
                rating: round2(rating),
                rating_before: round2(before),
            });
        }
    });
    for v in out.values_mut() {
        v.sort_by_key(|r| r.player.id);
    }
    Ok(out)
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
            conn.execute("INSERT INTO match_players (match_id, player_id, team) VALUES (?1, 1, 1), (?1, 2, 2)", [id]).unwrap();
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
        let snaps = get_match_ratings_for_session(&conn, 1).unwrap().remove(&2).unwrap();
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
        conn.execute("INSERT INTO match_players (match_id, player_id, team) VALUES (3, 1, 1), (3, 2, 2)", []).unwrap();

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
        conn.execute("INSERT INTO match_players (match_id, player_id, team) VALUES (3, 2, 1)", []).unwrap();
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

    /// Sessions 1 (Jan, two Alice wins) and 2 (Feb, one 10-9 Alice win), with
    /// a season starting between them. Global ratings are recalculated.
    fn seed_with_season(conn: &mut Connection) {
        seed_1v1(conn, &[(10, 0, Some(1)), (10, 0, Some(1))]);
        conn.execute("INSERT INTO sessions (started_at, duration_s) VALUES ('2026-02-01 00:00:00', 600)", []).unwrap();
        conn.execute("INSERT INTO matches (id, session_id, team1_score, team2_score, winner) VALUES (3, 2, 10, 9, 1)", []).unwrap();
        conn.execute("INSERT INTO match_players (match_id, player_id, team) VALUES (3, 1, 1), (3, 2, 2)", []).unwrap();
        crate::competitions::create(conn, crate::competitions::Kind::Season, "S1", "2026-01-15").unwrap();
        recalculate_and_save_ratings(conn).unwrap();
    }

    #[test]
    fn session_ratings_use_the_sessions_season() {
        let (path, mut conn) = db::open_temp("elo_session_season");
        seed_with_season(&mut conn);

        let r = &session_match_ratings(&conn, 2).unwrap()[&3];
        let alice = r.iter().find(|m| m.player.id == 1).unwrap();
        assert_eq!(alice.rating_before, INITIAL_RATING, "season Elo starts fresh");
        assert_eq!(alice.rating, INITIAL_RATING + K_FACTOR / 2.0);
        assert!((session_win_probabilities(&conn, 2).unwrap()[&3] - 0.5).abs() < 1e-12);
        match predict_for_session(&conn, 2, &[1], &[2]).unwrap() {
            Prediction::Probabilities(p1, _) => assert!(p1 > 0.5, "season Elo after match 3 favours Alice"),
            Prediction::Invalid(m) => panic!("unexpected: {m}"),
        }

        // Global snapshots are untouched: Alice entered match 3 well above 1200.
        let g = &get_match_ratings_for_session(&conn, 2).unwrap()[&3];
        assert!(g.iter().find(|m| m.player.id == 1).unwrap().rating_before > INITIAL_RATING + K_FACTOR);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn session_before_first_season_keeps_global_ratings() {
        let (path, mut conn) = db::open_temp("elo_session_preseason");
        seed_with_season(&mut conn);
        let key = |m: &MatchRatings| {
            let mut v: Vec<(i64, i64, f64, f64)> = m.values().flatten()
                .map(|r| (r.match_id, r.player.id, r.rating, r.rating_before)).collect();
            v.sort_by_key(|a| (a.0, a.1));
            v
        };
        assert_eq!(key(&session_match_ratings(&conn, 1).unwrap()), key(&get_match_ratings_for_session(&conn, 1).unwrap()));
        assert!(session_elo_season(&conn, 1).unwrap().is_none());
        assert_eq!(session_elo_season(&conn, 2).unwrap().map(|c| c.name), Some("S1".to_string()));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    fn rm(id: i64, t1: &[i64], t2: &[i64], winner: Option<i64>, sc: Option<(i64, i64)>) -> ReplayMatch {
        ReplayMatch {
            id,
            team1: t1.to_vec(),
            team2: t2.to_vec(),
            team1_score: sc.map(|s| s.0),
            team2_score: sc.map(|s| s.1),
            winner,
        }
    }

    fn assert_close(actual: &[f64], expected: &[f64], tol: f64) {
        assert_eq!(actual.len(), expected.len());
        for (a, e) in actual.iter().zip(expected) {
            assert!((a - e).abs() < tol, "{actual:?} vs {expected:?}");
        }
    }

    #[test]
    fn split_win_example() {
        // team2 (1300, 1000) beats team1 (1200, 1200), mov 1.
        let total = 2.0 * K_FACTOR * (1.0 - expected_score(1150.0, 1200.0));
        assert!((total - 13.7151).abs() < 1e-3);
        let s = split_team_change(&[1300.0, 1000.0], 1200.0, total);
        assert_close(&s, &[4.4089, 9.3062], 1e-3);
        assert!((s.iter().sum::<f64>() - total).abs() < 1e-9);
    }

    #[test]
    fn split_loss_example() {
        let total = 2.0 * K_FACTOR * (0.0 - expected_score(1150.0, 1200.0));
        assert!((total + 10.2849).abs() < 1e-3);
        let s = split_team_change(&[1300.0, 1000.0], 1200.0, total);
        assert_close(&s, &[-7.4780, -2.8069], 1e-3);
        assert!((s.iter().sum::<f64>() - total).abs() < 1e-9);
    }

    #[test]
    fn split_draw_example() {
        // Draw (mov 1): team1 (1200, 1200) vs team2 (1300, 1000).
        let e2 = expected_score(1150.0, 1200.0);
        let t2 = 2.0 * K_FACTOR * (0.5 - e2);
        let t1 = 2.0 * K_FACTOR * (0.5 - (1.0 - e2));
        assert!((t2 - 1.7151).abs() < 1e-3);
        assert_close(&split_team_change(&[1300.0, 1000.0], 1200.0, t2), &[0.5513, 1.1638], 1e-3);
        assert_close(&split_team_change(&[1200.0, 1200.0], 1150.0, t1), &[-0.8576, -0.8576], 1e-3);
    }

    #[test]
    fn split_zero_total_is_all_zero() {
        assert_eq!(split_team_change(&[1300.0, 1000.0], 1200.0, 0.0), vec![0.0, 0.0]);
    }

    #[test]
    fn equal_teammates_and_1v1_match_old_rule() {
        let matches = vec![
            rm(1, &[1], &[2], Some(1), Some((10, 3))),
            rm(2, &[1], &[2], Some(2), Some((8, 10))),
            rm(3, &[1], &[2], None, None),
            rm(4, &[3, 4], &[5, 6], Some(1), Some((10, 9))),
            rm(5, &[3, 4], &[5, 6], Some(2), Some((4, 10))),
            rm(6, &[3, 4], &[5, 6], None, None),
        ];
        let mut got: Vec<(i64, i64, f64)> = Vec::new();
        replay(&matches, |m, p, r| got.push((m, p, r)));

        // Old rule: every player on a team gets K*mov*(actual - E_team).
        let mut state: HashMap<i64, f64> = HashMap::new();
        let mut want: Vec<(i64, i64, f64)> = Vec::new();
        for m in &matches {
            let avg = |t: &[i64], st: &HashMap<i64, f64>| {
                t.iter().map(|id| st.get(id).copied().unwrap_or(INITIAL_RATING)).sum::<f64>() / t.len() as f64
            };
            let e1 = expected_score(avg(&m.team1, &state), avg(&m.team2, &state));
            let (a1, a2) = match m.winner {
                Some(1) => (1.0, 0.0),
                Some(2) => (0.0, 1.0),
                _ => (0.5, 0.5),
            };
            let mov = match (m.winner, m.team1_score, m.team2_score) {
                (Some(_), Some(s1), Some(s2)) => {
                    (1.0 + MOV_COEF * ((((s1 - s2).abs() + 1) as f64).ln() - 2.0_f64.ln())).clamp(1.0, MOV_CAP)
                }
                _ => 1.0,
            };
            for (team, actual, e) in [(&m.team1, a1, e1), (&m.team2, a2, 1.0 - e1)] {
                for &p in team {
                    let r = state.entry(p).or_insert(INITIAL_RATING);
                    *r += K_FACTOR * mov * (actual - e);
                    want.push((m.id, p, *r));
                }
            }
        }
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(&want) {
            assert_eq!((g.0, g.1), (w.0, w.1));
            assert!((g.2 - w.2).abs() < 1e-9, "{g:?} vs {w:?}");
        }
    }

    // Preliminary matches that leave players with different ratings.
    fn seeded_prelim() -> Vec<ReplayMatch> {
        vec![
            rm(1, &[1], &[3], Some(1), Some((10, 0))),
            rm(2, &[1], &[3], Some(1), Some((10, 9))),
            rm(3, &[2], &[4], Some(2), Some((3, 10))),
        ]
    }

    #[test]
    fn team_shares_sum_to_team_total_with_uneven_team_sizes() {
        let prelim = seeded_prelim();
        let before = replay(&prelim, |_, _, _| {});
        let mut all = seeded_prelim();
        all.push(rm(4, &[1, 4], &[3], Some(2), Some((6, 10))));
        let mut snaps: Vec<(i64, f64)> = Vec::new();
        replay(&all, |m, p, r| {
            if m == 4 {
                snaps.push((p, r));
            }
        });
        assert_eq!(snaps.len(), 3);
        // Zero-sum pot: team 1's total is n_avg * K * mov * (actual - E_team1)
        // with n_avg = 1.5, team 2's total is its negation.
        let delta = |ids: &[i64]| -> f64 {
            snaps.iter().filter(|(p, _)| ids.contains(p)).map(|(p, r)| r - before[p].0).sum()
        };
        let e1 = expected_score((before[&1].0 + before[&4].0) / 2.0, before[&3].0);
        let mov = (1.0 + MOV_COEF * (5.0_f64.ln() - 2.0_f64.ln())).clamp(1.0, MOV_CAP);
        let total1 = 1.5 * K_FACTOR * mov * (0.0 - e1);
        assert!((delta(&[1, 4]) - total1).abs() < 1e-9);
        assert!((delta(&[3]) + total1).abs() < 1e-9);
        assert!((delta(&[1, 4, 3])).abs() < 1e-9, "match must be zero-sum");
        // The 2-player team's individual shares follow the weighted split
        // (stronger teammate loses more), not an equal split.
        let t1 = [before[&1].0, before[&4].0];
        let opp = before[&3].0;
        let want = split_team_change(&t1, opp, total1);
        for (id, w) in [(1, want[0]), (4, want[1])] {
            let got = snaps.iter().find(|(p, _)| *p == id).unwrap().1 - before[&id].0;
            assert!((got - w).abs() < 1e-9, "player {id}: {got} vs {w}");
        }
        let equal = total1 / 2.0;
        assert!((want[0] - equal).abs() > 1e-3, "weighted split must differ from equal split");
    }

    #[test]
    fn uneven_sizes_are_zero_sum() {
        // 2v1, everyone at 1200, the pair wins by one goal (mov 1).
        let mut d: HashMap<i64, f64> = HashMap::new();
        replay(&[rm(1, &[1, 2], &[3], Some(1), Some((10, 9)))], |_, p, r| {
            d.insert(p, r - INITIAL_RATING);
        });
        assert!((d[&1] - 4.5).abs() < 1e-9 && (d[&2] - 4.5).abs() < 1e-9);
        assert!((d[&3] + 9.0).abs() < 1e-9);
        assert!(d.values().sum::<f64>().abs() < 1e-9);

        // 1v2 loss from seeded uneven ratings.
        let before = replay(&seeded_prelim(), |_, _, _| {});
        let mut all = seeded_prelim();
        all.push(rm(4, &[3], &[1, 4], Some(2), Some((4, 10))));
        let mut sum = 0.0;
        replay(&all, |m, p, r| {
            if m == 4 {
                sum += r - before[&p].0;
            }
        });
        assert!(sum.abs() < 1e-9, "1v2 match must be zero-sum, got {sum}");
    }

    #[test]
    fn replay_uses_pre_match_ratings_for_both_teams() {
        let prelim = seeded_prelim();
        let before = replay(&prelim, |_, _, _| {});
        let r = |id: i64| before[&id].0;
        let mut all = seeded_prelim();
        all.push(rm(4, &[1, 2], &[3, 4], Some(2), None));
        let mut after: HashMap<i64, f64> = HashMap::new();
        replay(&all, |m, p, rating| {
            if m == 4 {
                after.insert(p, rating);
            }
        });

        let (t1, t2) = ([r(1), r(2)], [r(3), r(4)]);
        let (a1, a2) = ((t1[0] + t1[1]) / 2.0, (t2[0] + t2[1]) / 2.0);
        let e1 = expected_score(a1, a2);
        // winner given, no scores -> mov 1.0
        let s1 = split_team_change(&t1, a2, 2.0 * K_FACTOR * (0.0 - e1));
        let s2 = split_team_change(&t2, a1, 2.0 * K_FACTOR * (1.0 - (1.0 - e1)));
        for (i, id) in [1, 2].iter().enumerate() {
            assert!((after[id] - (r(*id) + s1[i])).abs() < 1e-9);
        }
        for (i, id) in [3, 4].iter().enumerate() {
            assert!((after[id] - (r(*id) + s2[i])).abs() < 1e-9);
        }
    }

    #[test]
    fn replay_draw_with_uneven_teammates() {
        let before = replay(&seeded_prelim(), |_, _, _| {});
        let r = |id: i64| before[&id].0;
        let mut all = seeded_prelim();
        all.push(rm(4, &[1, 4], &[2, 3], None, None));
        let mut after: HashMap<i64, f64> = HashMap::new();
        replay(&all, |m, p, rating| {
            if m == 4 {
                after.insert(p, rating);
            }
        });
        let d = |id: i64| after[&id] - r(id);

        let (t1, t2) = ([r(1), r(4)], [r(2), r(3)]);
        let (a1, a2) = ((t1[0] + t1[1]) / 2.0, (t2[0] + t2[1]) / 2.0);
        assert!(a1 > a2 + 1.0, "team 1 must be favoured");
        assert!((t1[0] - t1[1]).abs() > 1e-3 && (t2[0] - t2[1]).abs() > 1e-3, "teammates must differ");
        let e1 = expected_score(a1, a2);
        let total1 = 2.0 * K_FACTOR * (0.5 - e1);
        let total2 = 2.0 * K_FACTOR * (0.5 - (1.0 - e1));
        assert!(total1 < 0.0 && total2 > 0.0);
        assert!((d(1) + d(4) - total1).abs() < 1e-9);
        assert!((d(2) + d(3) - total2).abs() < 1e-9);

        // Hand-computed weighted shares from the pre-match state.
        let w1: Vec<f64> = t1.iter().map(|&x| expected_score(x, a2)).collect();
        let w2: Vec<f64> = t2.iter().map(|&x| 1.0 - expected_score(x, a1)).collect();
        let hand = |w: &[f64], total: f64| -> Vec<f64> { w.iter().map(|x| total * x / w.iter().sum::<f64>()).collect() };
        let (s1, s2) = (hand(&w1, total1), hand(&w2, total2));
        for (id, w) in [(1, s1[0]), (4, s1[1]), (2, s2[0]), (3, s2[1])] {
            assert!((d(id) - w).abs() < 1e-9, "player {id}: {} vs {w}", d(id));
        }
        // Favoured team: stronger player loses more. Underdogs: weaker gains more.
        let (strong, weak) = if r(1) > r(4) { (1, 4) } else { (4, 1) };
        assert!(d(strong) < d(weak));
        let (strong, weak) = if r(2) > r(3) { (2, 3) } else { (3, 2) };
        assert!(d(weak) > d(strong));
    }
}
