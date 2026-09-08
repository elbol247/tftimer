use crate::models::{MatchRating, MatchRatings};
use rusqlite::{Connection, Result};
use serde::Serialize;

use utoipa::ToSchema;

/// Current Elo rating for a player
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EloRating {
    pub player: crate::models::Player,
    pub rating: f64,
    pub matches: u32,
}

/// Overall Elo statistics for the league
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EloStats {
    pub k_factor: f64,
    pub initial_rating: f64,
    pub ratings: Vec<EloRating>,
}

const INITIAL_RATING: f64 = 1200.0;
const K_FACTOR: f64 = 32.0;

/// Calculate Elo ratings for all players and save them to the database.
/// 
/// This function:
/// 1. Clears existing match ratings
/// 2. Recalculates from scratch
/// 3. Saves each player's rating after every match they played
/// 
/// Returns the current ratings (as of the most recent match)
pub fn recalculate_and_save_ratings(conn: &Connection) -> Result<Vec<EloRating>> {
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
    for (match_id, _t1_score, _t2_score, winner) in matches {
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
        
        // Update ratings for team 1 players and save
        for &player_id in &team1 {
            let rating = player_map.get_mut(&player_id).unwrap();
            rating.rating += K_FACTOR * (team1_actual - team1_expected);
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
            rating.rating += K_FACTOR * (team2_actual - team2_expected);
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
pub fn predict_match(
    conn: &Connection,
    team1_players: &[i64],
    team2_players: &[i64],
) -> Result<(f64, f64)> {
    let ratings = get_elo_ratings(conn)?;
    let rating_map: std::collections::HashMap<i64, f64> = ratings
        .iter()
        .map(|r| (r.player.id, r.rating))
        .collect();
    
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

/// Get rating snapshots for a specific match
pub fn get_match_rating_snapshots(conn: &Connection, match_id: i64) -> Result<Vec<MatchRating>> {
    let ratings = crate::db::get_match_ratings(conn, match_id)?;
    
    Ok(ratings
        .into_iter()
        .map(|(player, rating)| MatchRating {
            match_id,
            player,
            rating,
        })
        .collect())
}

/// Get rating history for a player
pub fn get_player_rating_history(
    conn: &Connection,
    player_id: i64,
) -> Result<Vec<(i64, f64)>> {
    crate::db::get_player_rating_history(conn, player_id)
}

/// Get all match ratings for a session
/// Returns a map of match_id -> Vec<MatchRating>
pub fn get_match_ratings_for_session(conn: &Connection, session_id: i64) -> Result<MatchRatings> {
    // Get all matches in this session
    let matches = crate::db::get_matches_for_session(conn, session_id)?;
    
    let mut ratings: std::collections::HashMap<i64, Vec<MatchRating>> = std::collections::HashMap::new();
    
    for match_id in matches {
        let match_ratings = crate::db::get_match_ratings(conn, match_id)?;
        if !match_ratings.is_empty() {
            let rating_list: Vec<MatchRating> = match_ratings
                .into_iter()
                .map(|(player, rating)| MatchRating {
                    match_id,
                    player,
                    rating,
                })
                .collect();
            ratings.insert(match_id, rating_list);
        }
    }
    
    Ok(ratings)
}

#[cfg(test)]
mod tests {}
