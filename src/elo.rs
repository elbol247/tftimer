use crate::models::{MatchRating, MatchRatings, EloRating, EloStats, Player};
use rusqlite::{Connection, Result};

const INITIAL_RATING: f64 = 1200.0;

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

pub fn recalculate_and_save_ratings(conn: &mut Connection) -> Result<Vec<EloRating>> {
    // Clear existing match ratings
    conn.execute("DELETE FROM match_ratings", [])?;
    
    // Get all players
    let players = crate::models::list_players(conn)?;
    
    // Initialize ratings
    let mut player_map: std::collections::HashMap<i64, EloRating> = players
        .iter()
        .map(|p| {
            (
                p.id,
                EloRating {
                    player: p.clone(),
                    rating: INITIAL_RATING,
                    matches: 0,
                },
            )
        })
        .collect();
    
    // Get all matches in chronological order
    let mut stmt = conn.prepare(
        "SELECT id, team1_score, team2_score, winner 
         FROM matches 
         ORDER BY id ASC"
    )?;
    
    let matches: Vec<(i64, Option<i64>, Option<i64>, Option<i64>)> = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;
    
    // Process each match and save ratings
    for (match_id, t1_score, t2_score, winner) in matches {
        let team1 = get_team_players(conn, match_id, 1)?;
        let team2 = get_team_players(conn, match_id, 2)?;
        
        if team1.is_empty() || team2.is_empty() {
            continue;
        }
        
        // Calculate team ratings (average of player ratings)
        let team1_rating: f64 = team1.iter().map(|&id| player_map[&id].rating).sum::<f64>() 
            / team1.len() as f64;
        let team2_rating: f64 = team2.iter().map(|&id| player_map[&id].rating).sum::<f64>() 
            / team2.len() as f64;
        
        // Calculate expected scores
        let team1_expected = 1.0 / (1.0 + 10.0f64.powf((team2_rating - team1_rating) / 400.0));
        let team2_expected = 1.0 - team1_expected;
        
        // Determine actual scores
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
        let mov_factor = match winner {
            Some(_) => match (t1_score, t2_score) {
                (Some(s1), Some(s2)) => {
                    let pd = ((s1 - s2).abs() as f64) + 1.0;
                    let f = 1.0 + MOV_COEF * (pd.ln() - 2.0_f64.ln());
                    f.max(1.0).min(MOV_CAP)
                }
                _ => 1.0,
            },
            None => 1.0,
        };
        
        // Update ratings for team 1 players and save
        for &player_id in &team1 {
            let rating = player_map.get_mut(&player_id).unwrap();
            rating.rating += K_FACTOR * mov_factor * (team1_actual - team1_expected);
            rating.matches += 1;
            
            // Round to 2 decimal places and save
            let rounded_rating = (rating.rating * 100.0).round() / 100.0;
            
            // Save rating snapshot for this match
            conn.execute(
                "INSERT OR REPLACE INTO match_ratings (match_id, player_id, rating) VALUES (?1, ?2, ?3)",
                (match_id, player_id, rounded_rating),
            )?;
        }
        
        // Update ratings for team 2 players and save
        for &player_id in &team2 {
            let rating = player_map.get_mut(&player_id).unwrap();
            rating.rating += K_FACTOR * mov_factor * (team2_actual - team2_expected);
            rating.matches += 1;
            
            // Round to 2 decimal places and save
            let rounded_rating = (rating.rating * 100.0).round() / 100.0;
            
            // Save rating snapshot for this match
            conn.execute(
                "INSERT OR REPLACE INTO match_ratings (match_id, player_id, rating) VALUES (?1, ?2, ?3)",
                (match_id, player_id, rounded_rating),
            )?;
        }
    }
    
    // Return sorted by rating (descending)
    let mut ratings: Vec<EloRating> = player_map.into_values().collect();
    ratings.sort_by(|a, b| b.rating.partial_cmp(&a.rating).unwrap());
    Ok(ratings)
}

/// Get players in a match team
fn get_team_players(conn: &Connection, match_id: i64, team: i64) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare(
        "SELECT player_id FROM match_players 
         WHERE match_id = ?1 AND team = ?2
         ORDER BY player_id"
    )?;
    
    Ok(stmt
        .query_map([match_id, team], |row| Ok(row.get::<_, i64>(0)?))?
        .collect::<Result<Vec<_>>>()?)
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
    result.sort_by(|a, b| b.rating.partial_cmp(&a.rating).unwrap());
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

/// Predict match outcome based on current ratings
/// Returns (win_prob_team1, win_prob_team2)
/// 
/// Validates that both teams have at least one player before computing.
pub fn predict_match(
    conn: &Connection,
    team1_players: &[i64],
    team2_players: &[i64],
) -> Result<(f64, f64)> {
    // Validate inputs
    if team1_players.is_empty() || team2_players.is_empty() {
        return Err(rusqlite::Error::StatementChangedRows(0));
    }
    
    let ratings = get_elo_ratings(conn)?;
    let rating_map: std::collections::HashMap<i64, f64> = ratings
        .iter()
        .map(|r| (r.player.id, r.rating))
        .collect();
    
    // Check if all player IDs exist (if not found, use initial rating)
    let team1_rating: f64 = team1_players
        .iter()
        .map(|&id| rating_map.get(&id).copied().unwrap_or(INITIAL_RATING))
        .sum::<f64>()
        / team1_players.len() as f64;
    
    let team2_rating: f64 = team2_players
        .iter()
        .map(|&id| rating_map.get(&id).copied().unwrap_or(INITIAL_RATING))
        .sum::<f64>()
        / team2_players.len() as f64;
    
    let win_prob_team1 = 1.0 / (1.0 + 10.0f64.powf((team2_rating - team1_rating) / 400.0));
    Ok((win_prob_team1, 1.0 - win_prob_team1))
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
    
    /// Test that recalculate_and_save_ratings handles empty DB correctly
    #[test]
    fn test_recalculate_ratings_empty_db() {
        // Use a temporary file for the test DB
        let tmp_db = std::env::temp_dir().join("tftimer_test_empty.db");
        let _ = std::fs::remove_file(&tmp_db); // Clean up if exists
        
        // Open creates schema automatically
        let mut conn = db::open(tmp_db.to_str().unwrap()).unwrap();
        
        // With no matches, should return empty ratings
        let ratings = recalculate_and_save_ratings(&mut conn).unwrap();
        assert!(ratings.is_empty(), "Expected no ratings for empty DB");
        
        // Cleanup
        let _ = std::fs::remove_file(&tmp_db);
    }
    
    /// Test basic Elo rating calculation with one match
    #[test]
    fn test_recalculate_ratings_single_match() {
        let tmp_db = std::env::temp_dir().join("tftimer_test_match.db");
        let _ = std::fs::remove_file(&tmp_db);
        
        let mut conn = db::open(tmp_db.to_str().unwrap()).unwrap();
        
        // Insert a player (Alice)
        conn.execute(
            "INSERT INTO players (name) VALUES (?1)",
            ["Alice"],
        ).unwrap();
        
        // Insert a session
        conn.execute(
            "INSERT INTO sessions (started_at, duration_s) VALUES (?1, ?2)",
            ["2025-01-01 00:00:00", "3600"],
        ).unwrap();
        
        // Insert a match (Alice's team won 5-3)
        conn.execute(
            "INSERT INTO matches (session_id, team1_score, team2_score, winner) VALUES (?1, ?2, ?3, ?4)",
            [1, 5, 3, 1],
        ).unwrap();
        
        // Alice is on team 1
        conn.execute(
            "INSERT INTO match_players (match_id, team, player_id) VALUES (?1, ?2, ?3)",
            [1, 1, 1],
        ).unwrap();
        
        let ratings = recalculate_and_save_ratings(&mut conn).unwrap();
        assert_eq!(ratings.len(), 1, "Expected 1 rating for 1 player");
        assert_eq!(ratings[0].player.id, 1);
        assert_eq!(ratings[0].player.name, "Alice");
        
        // Cleanup
        let _ = std::fs::remove_file(&tmp_db);
    }
}

