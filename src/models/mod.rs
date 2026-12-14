//! Data access: the shared row types, plus one submodule per area
//! (re-exported, so callers keep using `crate::models::...`).

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

mod matches;
mod players;
mod sessions;
mod stats;

pub use matches::*;
pub use players::*;
pub use sessions::*;
pub use stats::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Player {
    pub id: i64,
    pub name: String,
}

/// Current Elo rating for a player
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EloRating {
    pub player: Player,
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

/// Rating snapshot for a single match
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MatchRating {
    pub match_id: i64,
    pub player: Player,
    /// Player's rating *after* this match.
    pub rating: f64,
    /// Player's rating at the *start* of this match (i.e. after their previous
    /// match). Equals the initial rating for a player's first match. Together
    /// with `rating` this shows the per-match Elo change.
    pub rating_before: f64,
}

/// Map of match_id to ratings for that match
pub type MatchRatings = std::collections::HashMap<i64, Vec<MatchRating>>;

#[derive(Debug, Clone)]
pub struct Session {
    pub id: i64,
    pub started_at: String,
    pub duration_s: Option<i64>,
    /// Starting teams (as the session was created).
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
    /// Positions played on the starting teams (players without one absent).
    pub positions: crate::play_position::PositionsById,
    /// Current lineup (who is on which side right now).
    pub lineup_team1: Vec<Player>,
    pub lineup_team2: Vec<Player>,
    /// Positions in the current lineup.
    pub lineup_positions: crate::play_position::PositionsById,
    /// Number of matches recorded in the session.
    pub match_count: i64,
    /// Tournament this session is attached to, if any.
    pub tournament_id: Option<i64>,
    pub tournament_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Match {
    pub id: i64,
    #[allow(dead_code)]
    pub session_id: i64,
    pub team1_score: Option<i64>,
    pub team2_score: Option<i64>,
    pub winner: Option<i64>,
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
    /// Positions played (players without one absent).
    pub positions: crate::play_position::PositionsById,
    /// API key that entered the match (None for legacy matches).
    pub entered_by_id: Option<i64>,
    pub entered_by_name: Option<String>,
}
