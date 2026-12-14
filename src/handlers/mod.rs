use crate::models::{self, Player, Session, Match, TeamStat, GlobalStats, EloRating, EloStats};
use crate::models::{MatchRating, MatchRatings};
use crate::play_position::{PlayPosition, PositionsById, TeamEntry};
use crate::daily_summary::get_daily_summary;
use crate::api_error::{ApiError, Context};
use crate::auth::AuthUser;
use actix_web::{web, HttpResponse, Responder};
use chrono::{Local, NaiveDateTime, TimeZone};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};

// Import functions we need from models and db
use crate::models::{
    get_matches_for_session,
    player_full_stats, resolve_range,
};

mod admin;
mod daily;
mod docs;
mod elo;
mod events;
mod export;
mod matches;
mod players;
mod sessions;
mod stats;
mod teams;

pub use admin::*;
pub use daily::*;
pub use docs::*;
pub use elo::*;
pub use events::*;
pub use export::*;
pub use matches::*;
pub use players::*;
pub use sessions::*;
pub use stats::*;
pub use teams::*;

pub(crate) fn connect() -> Result<Connection, ApiError> {
    crate::db::open(&crate::db::db_path())
        .map_err(|e| ApiError::Unavailable(format!("Database unavailable: {e}")))
}

/// Run synchronous database work on actix's blocking thread pool, so a slow
/// query, an Elo replay or a wait for the SQLite write lock doesn't stall
/// every other request on the same async worker. `work` returns the response
/// data (not the `HttpResponse`, which can't cross threads).
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    web::block(work)
        .await
        .map_err(|e| ApiError::Internal(format!("Request worker failed: {e}")))?
}

/// Validate a player name: non-empty, <= 50 chars after trimming.
pub(crate) fn validate_player_name(name: &str) -> Result<(), ApiError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(ApiError::BadRequest("Player name cannot be empty or whitespace-only".into()));
    }
    if trimmed.chars().count() > 50 {
        return Err(ApiError::BadRequest("Player name exceeds 50 characters".into()));
    }
    Ok(())
}

/// Validate all player names in a team.
/// Returns Ok(()) if all names are valid, or Err with the first invalid name.
fn validate_team_names(team: &[String]) -> Result<(), ApiError> {
    for name in team {
        if validate_player_name(name).is_err() {
            return Err(ApiError::BadRequest(format!("Invalid team name '{name}'")));
        }
    }
    Ok(())
}

fn fmt_duration(secs: Option<i64>) -> String {
    match secs {
        Some(s) => {
            let h = s / 3600;
            let m = (s % 3600) / 60;
            let s = s % 60;
            if h > 0 {
                format!("{h}h{m:02}m")
            } else if m > 0 {
                format!("{m}m{s:02}s")
            } else {
                format!("{s}s")
            }
        }
        None => "Ongoing".to_string(),
    }
}

pub(crate) fn session_view(s: &Session) -> SessionView {
    SessionView {
        id: s.id,
        started_at: s.started_at.clone(),
        duration_s: s.duration_s,
        duration: fmt_duration(s.duration_s),
        team1: team_view(&s.team1, &s.positions),
        team2: team_view(&s.team2, &s.positions),
        lineup: LineupView {
            team1: team_view(&s.lineup_team1, &s.lineup_positions),
            team2: team_view(&s.lineup_team2, &s.lineup_positions),
        },
        match_count: s.match_count,
        tournament_id: s.tournament_id,
        tournament_name: s.tournament_name.clone(),
    }
}

// ---------------------------------------------------------------------------
// Request / response DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateSession {
    /// Team 1 (at least one): names, or `{"name", "position"}` objects.
    pub team1: Vec<TeamEntry>,
    /// Team 2 (at least one): names, or `{"name", "position"}` objects.
    pub team2: Vec<TeamEntry>,
    /// Optional duration string, e.g. "45m", "1h30m", or "90" (minutes).
    /// Omit when the session starts; set it later via PATCH /sessions/{id}.
    #[serde(default)]
    pub duration: Option<String>,
    /// Optional explicit start timestamp "YYYY-MM-DD HH:MM:SS".
    #[serde(default)]
    pub started_at: Option<String>,
    /// Optional active tournament to attach this session to.
    #[serde(default)]
    pub tournament_id: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateSession {
    /// Optional duration string to set, e.g. "70m", "1h30m", or "90" (minutes).
    /// If omitted or empty, the duration is auto-computed as `now - started_at`,
    /// floored to whole minutes.
    #[serde(default)]
    pub duration: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateMatch {
    /// Team 1: names, or `{"name", "position"}` objects. If empty or not
    /// specified, the session's current lineup (with its positions) is used.
    /// You must specify ALL players in a team if you specify that team.
    #[serde(default)]
    pub team1: Vec<TeamEntry>,
    /// Team 2, like team 1.
    #[serde(default)]
    pub team2: Vec<TeamEntry>,
    /// Optional score, e.g. { "team1": 5, "team2": 3 }.
    #[serde(default)]
    pub score: Option<MatchScore>,
    /// Winning team: 1, 2, or omitted for a draw/unknown.
    #[serde(default)]
    pub winner: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateMatch {
    /// Team 1: names, or `{"name", "position"}` objects. If empty, the team
    /// (and its positions) remains unchanged.
    #[serde(default)]
    pub team1: Vec<TeamEntry>,
    /// Team 2, like team 1.
    #[serde(default)]
    pub team2: Vec<TeamEntry>,
    /// Optional score, e.g. { "team1": 5, "team2": 3 }.
    #[serde(default)]
    pub score: Option<MatchScore>,
    /// Winning team: 1, 2, or omitted for a draw/unknown (overwrites the stored value).
    #[serde(default)]
    pub winner: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, ToSchema)]
#[serde(default)]
pub struct MatchScore {
    pub team1: Option<i64>,
    pub team2: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct StatsQuery {
    #[serde(default)]
    pub player: Option<String>,
    #[serde(default)]
    pub range: Option<String>,
    /// Sort order for the leaderboard: `elo` (default), `wins`, or `time`.
    #[serde(default)]
    pub by: Option<String>,
    #[serde(default)]
    pub min_matches: Option<i64>,
    /// Filter teams to only those containing this player
    #[serde(default)]
    pub team_player: Option<String>,
    /// Scope to a season or tournament id (records and Elo from it only).
    #[serde(default)]
    pub competition: Option<i64>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct EloRatingsQuery {
    /// Scope to a season or tournament id: Elo replayed from its matches only.
    #[serde(default)]
    pub competition: Option<i64>,
}

/// Resolve `?competition=<id>`; unknown ids are a 404.
fn resolve_scope(conn: &Connection, competition: Option<i64>) -> Result<Option<crate::competitions::Scope>, ApiError> {
    let Some(id) = competition else { return Ok(None) };
    crate::competitions::load_scope(conn, id, &crate::competitions::now_string())
        .ctx("Failed to load competition")?
        .map(Some)
        .ok_or_else(|| ApiError::NotFound(format!("Competition #{id} does not exist.")))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct DailySummaryQuery {
    /// Date in "YYYY-MM-DD" format. Defaults to today.
    #[serde(default)]
    pub date: Option<String>,
}

// ---------------------------------------------------------------------------
// Response view models (also drive the generated OpenAPI document)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SessionView {
    pub id: i64,
    pub started_at: String,
    pub duration_s: Option<i64>,
    pub duration: String,
    /// Starting teams (as the session was created).
    pub team1: Vec<TeamPlayer>,
    pub team2: Vec<TeamPlayer>,
    /// Current lineup: who is on which side right now. New matches with no
    /// teams use it.
    pub lineup: LineupView,
    /// Number of matches recorded in the session.
    pub match_count: i64,
    /// Tournament this session belongs to (omitted when untagged).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct LineupView {
    pub team1: Vec<TeamPlayer>,
    pub team2: Vec<TeamPlayer>,
}

/// Request body for `PUT /sessions/{id}/lineup`. Both teams are required.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SetLineup {
    /// Team 1 (at least one): names, or `{"name", "position"}` objects.
    pub team1: Vec<TeamEntry>,
    /// Team 2 (at least one), like team 1.
    pub team2: Vec<TeamEntry>,
}

/// A team member with the position played; `null` when unknown.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TeamPlayer {
    pub id: i64,
    pub name: String,
    pub position: Option<PlayPosition>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MatchView {
    pub id: i64,
    pub session_id: i64,
    pub team1: Vec<TeamPlayer>,
    pub team2: Vec<TeamPlayer>,
    pub score: Option<MatchScore>,
    pub winner: Option<i64>,
    /// Team 1's pre-match Elo win probability (0..1); null when the match is unrated.
    pub team1_win_prob: Option<f64>,
    /// Who entered the match; null for legacy matches.
    pub entered_by: Option<EnteredBy>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct EnteredBy {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct SessionDetail {
    pub session: SessionView,
    pub matches: Vec<MatchView>,
    pub match_count: i64,
    pub avg_match_s: i64,
    pub avg_match_time: String,
    /// Season whose Elo the session's ratings and win probabilities use;
    /// null for a session before the first season (global Elo).
    pub elo_season: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerStatRow {
    pub player: Player,
    pub sessions: i64,
    pub total_s: i64,
    pub play_time: String,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: String,
    pub elo_rating: Option<f64>,
    pub score_for: i64,
    pub score_against: i64,
    /// Goals for ÷ goals against; null when no goals were conceded.
    pub score_ratio: Option<f64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerStatsResponse {
    pub range: String,
    pub count: usize,
    pub players: Vec<PlayerStatRow>,
    /// The competition these stats are scoped to (omitted when unscoped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<crate::competitions::Competition>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct GlobalStatsResponse {
    /// The competition these stats are scoped to (omitted when unscoped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<crate::competitions::Competition>,
    pub range: String,
    pub sessions: i64,
    pub matches: i64,
    pub players: i64,
    pub total_play_s: i64,
    pub total_play_time: String,
    pub avg_session_s: i64,
    pub avg_session_time: String,
    pub avg_match_s: i64,
    pub avg_match_time: String,
    pub longest_session_s: i64,
    pub longest_session_time: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TeamStatRow {
    pub team_id: i64,
    pub team_name: String,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: String,
    pub total_score_for: i64,
    pub total_score_against: i64,
    /// Goals for ÷ goals against; null when no goals were conceded.
    pub score_ratio: Option<f64>,
    pub elo_rating: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TeamStatsResponse {
    pub range: String,
    pub count: usize,
    pub teams: Vec<TeamStatRow>,
    /// The competition these stats are scoped to (omitted when unscoped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<crate::competitions::Competition>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateSessionResponse {
    pub id: i64,
    pub started_at: String,
    pub duration_s: Option<i64>,
    pub duration: String,
    pub team1: Vec<String>,
    pub team2: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tournament_name: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UpdateSessionResponse {
    pub id: i64,
    pub duration_s: i64,
    pub duration: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CreateMatchResponse {
    pub id: i64,
    pub session_id: i64,
    pub team1: Vec<String>,
    pub team2: Vec<String>,
    pub score: Option<MatchScore>,
    pub winner: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorResponse {
    pub error: String,
}

// ---------------------------------------------------------------------------
// JSON view helpers
// ---------------------------------------------------------------------------

fn player_view(p: &Player) -> Player {
    p.clone()
}

fn team_view(team: &[Player], positions: &PositionsById) -> Vec<TeamPlayer> {
    team.iter()
        .map(|p| TeamPlayer { id: p.id, name: p.name.clone(), position: positions.get(&p.id).copied() })
        .collect()
}

/// Split request teams into names and positions; a team naming one position
/// twice is a 400.
fn split_teams(
    team1: &[TeamEntry],
    team2: &[TeamEntry],
) -> Result<(Vec<String>, Vec<String>, crate::play_position::PositionsByName), ApiError> {
    crate::play_position::collect(team1, team2).map_err(ApiError::BadRequest)
}

fn match_view(m: &Match, team1_win_prob: Option<f64>) -> MatchView {
    let score = match (m.team1_score, m.team2_score) {
        (Some(a), Some(b)) => Some(MatchScore { team1: Some(a), team2: Some(b) }),
        _ => None,
    };
    MatchView {
        id: m.id,
        session_id: m.session_id,
        team1: team_view(&m.team1, &m.positions),
        team2: team_view(&m.team2, &m.positions),
        score,
        winner: m.winner,
        team1_win_prob,
        entered_by: match (m.entered_by_id, &m.entered_by_name) {
            (Some(id), Some(name)) => Some(EnteredBy { id, name: name.clone() }),
            _ => None,
        },
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------
// Thin re-exports so we don't clash with the `models` module paths above.
fn get_session_model(c: &Connection, id: i64) -> rusqlite::Result<Option<Session>> {
    crate::models::get_session(c, id)
}
fn models_list_players(c: &Connection) -> rusqlite::Result<Vec<Player>> {
    crate::models::list_players(c)
}
fn models_global_stats(
    c: &Connection,
    r: Option<(String, String)>,
    scope: Option<&crate::competitions::Scope>,
) -> rusqlite::Result<GlobalStats> {
    crate::models::global_stats(c, r, scope)
}

#[cfg(test)]
mod test_validate_player_name {
    use crate::handlers::validate_player_name;

    #[test]
    fn test_empty_name_fails() {
        let result = validate_player_name("");
        assert!(result.is_err());
    }

    #[test]
    fn test_whitespace_only_fails() {
        let result = validate_player_name("   ");
        assert!(result.is_err());
    }

    #[test]
    fn test_long_name_fails() {
        let long_name = "a".repeat(51);
        let result = validate_player_name(&long_name);
        assert!(result.is_err());
    }

    #[test]
    fn test_valid_name_passes() {
        let result = validate_player_name("Alice");
        assert!(result.is_ok());
    }

    #[test]
    fn test_limit_counts_characters_not_bytes() {
        // 50 two-byte characters: 100 bytes, still within the limit.
        assert!(validate_player_name(&"č".repeat(50)).is_ok());
        assert!(validate_player_name(&"č".repeat(51)).is_err());
    }

    #[test]
    fn test_name_at_50_chars_passes() {
        let name_50 = "a".repeat(50);
        let result = validate_player_name(&name_50);
        assert!(result.is_ok());
    }
}

