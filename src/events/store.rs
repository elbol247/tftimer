//! Event storage: creating an event with its teams and round-robin fixtures,
//! and reading it back as the view model the page renders.

use super::order::{pairings, plan};
use super::playoff::{check_game, final_and_third, seeds, tie_state, wins_needed, TieState};
use super::standings::{table, RrResult, StandingRow};
use super::Side;
use crate::competitions::{self, CompetitionError, Kind};
use crate::models;
use chrono::NaiveDateTime;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

const MIN_TEAMS: usize = 2;
const MAX_TEAMS: usize = 12;
/// Assumed length of one game when no history says otherwise.
const DEFAULT_GAME_SECS: f64 = 600.0;
/// How many recent single-match sessions the average game length uses.
const RECENT_SESSIONS: i64 = 50;
/// A score entered without Start continues the previous game only if that one
/// ended at most this long ago.
const CHAIN_WINDOW_SECS: i64 = 30 * 60;
/// Shortest duration recorded for a finished game.
const MIN_GAME_SECS: i64 = 60;
const TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

fn parse_ts(s: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(s, TS_FORMAT).ok()
}

/// When a game scored without Start is taken to have begun: where the event's
/// last finished game ended if that was recent, else one average game ago.
fn score_only_started_at(conn: &Connection, event: i64, now: &str) -> Result<String, EventError> {
    let Some(now_t) = parse_ts(now) else { return Ok(now.to_string()) };
    let last_end: Option<String> = conn.query_row(
        "SELECT MAX(datetime(started_at, '+' || duration_s || ' seconds')) FROM sessions
         WHERE tournament_id = ?1 AND duration_s IS NOT NULL",
        [event],
        |r| r.get(0),
    )?;
    if let Some(end) = last_end.as_deref().and_then(parse_ts) {
        let ago = (now_t - end).num_seconds();
        if (0..=CHAIN_WINDOW_SECS).contains(&ago) {
            return Ok(end.format(TS_FORMAT).to_string());
        }
    }
    let avg = average_game_secs(conn)? as i64;
    Ok((now_t - chrono::Duration::seconds(avg)).format(TS_FORMAT).to_string())
}

#[derive(Debug)]
pub enum EventError {
    NotFound(String),
    Invalid(String),
    Conflict(String),
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for EventError {
    fn from(e: rusqlite::Error) -> Self {
        EventError::Db(e)
    }
}

impl From<CompetitionError> for EventError {
    fn from(e: CompetitionError) -> Self {
        match e {
            CompetitionError::Invalid(m) => EventError::Invalid(m),
            CompetitionError::NotFound => EventError::NotFound("Event does not exist.".into()),
            CompetitionError::Db(e) => EventError::Db(e),
        }
    }
}

impl std::fmt::Display for EventError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EventError::NotFound(m) | EventError::Invalid(m) | EventError::Conflict(m) => write!(f, "{m}"),
            EventError::Db(e) => write!(f, "{e}"),
        }
    }
}

impl From<EventError> for crate::api_error::ApiError {
    fn from(e: EventError) -> Self {
        use crate::api_error::ApiError;
        match e {
            EventError::NotFound(m) => ApiError::NotFound(m),
            EventError::Invalid(m) => ApiError::BadRequest(m),
            EventError::Conflict(m) => ApiError::Conflict(m),
            EventError::Db(e) => ApiError::Internal(format!("Database error: {e}")),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlayoffSettings {
    pub size: i64,
    pub best_of: i64,
    pub final_best_of: i64,
    pub third_place: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberView {
    pub id: i64,
    pub name: String,
    /// Current global Elo, the same number `GET /players` shows.
    pub rating: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TeamView {
    pub id: i64,
    pub number: i64,
    pub status: String,
    pub late: bool,
    pub members: Vec<MemberView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GameView {
    pub match_id: i64,
    pub a: i64,
    pub b: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FixtureView {
    pub id: i64,
    pub stage: String,
    pub seq: i64,
    pub team_a: Option<i64>,
    pub team_b: Option<i64>,
    pub best_of: i64,
    pub status: String,
    pub session_id: Option<i64>,
    pub started_at: Option<String>,
    pub games: Vec<GameView>,
    /// The one game's score for `rr`, games won for a decided tie.
    pub result: Option<[i64; 2]>,
    /// Winning team id.
    pub winner: Option<i64>,
    pub players_a: Vec<String>,
    pub players_b: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventView {
    pub id: i64,
    pub name: String,
    pub starts_at: String,
    pub closed_at: Option<String>,
    pub reopened_by: Option<String>,
    pub reopened_at: Option<String>,
    pub playoff: Option<PlayoffSettings>,
    pub teams: Vec<TeamView>,
    pub fixtures: Vec<FixtureView>,
    pub standings: Vec<StandingRow>,
    pub winner: Option<i64>,
    pub minutes_left: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EventSummary {
    pub id: i64,
    pub name: String,
    pub starts_at: String,
    pub closed_at: Option<String>,
    pub teams: usize,
    pub played: usize,
    pub total: usize,
}

/// Trim and validate the teams: 2..=12 teams of exactly two valid names, no
/// player twice (compared the way `get_or_create_player` matches names).
fn validate_teams(teams: &[[String; 2]]) -> Result<Vec<[String; 2]>, EventError> {
    if !(MIN_TEAMS..=MAX_TEAMS).contains(&teams.len()) {
        return Err(EventError::Invalid(format!("An event needs {MIN_TEAMS} to {MAX_TEAMS} teams")));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(teams.len());
    for team in teams {
        let mut names = [String::new(), String::new()];
        for (slot, name) in team.iter().enumerate() {
            crate::handlers::validate_player_name(name).map_err(|e| EventError::Invalid(e.message().to_string()))?;
            let name = name.trim();
            if !seen.insert(name.to_lowercase()) {
                return Err(EventError::Invalid(format!("Player '{name}' is in more than one team")));
            }
            names[slot] = name.to_string();
        }
        out.push(names);
    }
    Ok(out)
}

/// Insert the teams (numbered 1..n), their members and the round-robin
/// fixtures in the planned order. Runs inside the caller's transaction.
fn insert_teams_and_fixtures(conn: &Connection, event_id: i64, teams: &[[String; 2]]) -> Result<(), EventError> {
    let mut team_ids = Vec::with_capacity(teams.len());
    for (i, team) in teams.iter().enumerate() {
        conn.execute(
            "INSERT INTO event_teams (competition_id, number) VALUES (?1, ?2)",
            params![event_id, i as i64 + 1],
        )?;
        let team_id = conn.last_insert_rowid();
        for (slot, name) in team.iter().enumerate() {
            let player = models::get_or_create_player(conn, name)?;
            conn.execute(
                "INSERT INTO event_team_members (team_id, slot, player_id) VALUES (?1, ?2, ?3)",
                params![team_id, slot as i64 + 1, player.id],
            )?;
        }
        team_ids.push(team_id);
    }
    let order = plan(&[], &pairings(&team_ids), &[]);
    for (i, (a, b)) in order.iter().enumerate() {
        conn.execute(
            "INSERT INTO event_fixtures (competition_id, stage, seq, team_a, team_b) VALUES (?1, 'rr', ?2, ?3, ?4)",
            params![event_id, i as i64 + 1, a, b],
        )?;
    }
    Ok(())
}

/// Create the tournament, the event, its teams and round-robin fixtures in one
/// transaction. Returns the event id (the competition id).
pub fn create_event(conn: &mut Connection, name: &str, teams: &[[String; 2]], now: &str) -> Result<i64, EventError> {
    let teams = validate_teams(teams)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let id = competitions::create(&tx, Kind::Tournament, name, now)?;
    tx.execute("INSERT INTO events (competition_id) VALUES (?1)", [id])?;
    insert_teams_and_fixtures(&tx, id, &teams)?;
    tx.commit()?;
    Ok(id)
}

/// Replace all teams and fixtures of an event. Conflict once any fixture has a
/// session.
pub fn replace_teams(conn: &mut Connection, id: i64, teams: &[[String; 2]]) -> Result<(), EventError> {
    let teams = validate_teams(teams)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, id)?;
    let started: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM event_fixtures WHERE competition_id = ?1 AND session_id IS NOT NULL)",
        [id],
        |r| r.get(0),
    )?;
    if started {
        return Err(EventError::Conflict("Teams cannot change once a match has started".into()));
    }
    tx.execute("DELETE FROM event_fixtures WHERE competition_id = ?1", [id])?;
    tx.execute(
        "DELETE FROM event_team_members WHERE team_id IN (SELECT id FROM event_teams WHERE competition_id = ?1)",
        [id],
    )?;
    tx.execute("DELETE FROM event_teams WHERE competition_id = ?1", [id])?;
    insert_teams_and_fixtures(&tx, id, &teams)?;
    tx.commit()?;
    Ok(())
}

fn current_ratings(conn: &Connection) -> Result<HashMap<i64, f64>, EventError> {
    Ok(crate::elo::get_elo_ratings(conn)?.into_iter().map(|r| (r.player.id, r.rating)).collect())
}

pub fn load_event(conn: &Connection, id: i64, _now: &str) -> Result<Option<EventView>, EventError> {
    let ratings = current_ratings(conn)?;
    load_with(conn, id, &ratings)
}

/// Newest first, open events before closed ones.
pub fn list_events(conn: &Connection, _now: &str) -> Result<Vec<EventSummary>, EventError> {
    let mut stmt = conn.prepare(
        "SELECT c.id FROM competitions c JOIN events e ON e.competition_id = c.id
         WHERE c.kind = 'tournament'
         ORDER BY (e.closed_at IS NOT NULL), c.starts_at DESC, c.id DESC",
    )?;
    let ids = stmt.query_map([], |r| r.get::<_, i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let no_ratings = HashMap::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(v) = load_with(conn, id, &no_ratings)? else { continue };
        let live = || v.fixtures.iter().filter(|f| f.status != "dropped");
        out.push(EventSummary {
            id: v.id,
            name: v.name.clone(),
            starts_at: v.starts_at.clone(),
            closed_at: v.closed_at.clone(),
            teams: v.teams.len(),
            played: live().filter(|f| f.result.is_some()).count(),
            total: live().count(),
        });
    }
    Ok(out)
}

struct Head {
    name: String,
    starts_at: String,
    playoff_size: Option<i64>,
    best_of: Option<i64>,
    final_best_of: Option<i64>,
    third_place: Option<i64>,
    closed_at: Option<String>,
    reopened_by: Option<String>,
    reopened_at: Option<String>,
}

fn load_teams(conn: &Connection, id: i64, ratings: &HashMap<i64, f64>) -> Result<Vec<TeamView>, EventError> {
    let mut stmt = conn.prepare(
        "SELECT id, number, status, late FROM event_teams WHERE competition_id = ?1 ORDER BY number",
    )?;
    let mut teams = stmt
        .query_map([id], |r| {
            Ok(TeamView { id: r.get(0)?, number: r.get(1)?, status: r.get(2)?, late: r.get::<_, i64>(3)? != 0, members: vec![] })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let mut stmt = conn.prepare(
        "SELECT m.team_id, p.id, p.name FROM event_team_members m
         JOIN event_teams t ON t.id = m.team_id JOIN players p ON p.id = m.player_id
         WHERE t.competition_id = ?1 ORDER BY m.team_id, m.slot",
    )?;
    let rows = stmt
        .query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (team_id, player_id, name) in rows {
        if let Some(t) = teams.iter_mut().find(|t| t.id == team_id) {
            let rating = ratings.get(&player_id).copied().unwrap_or(crate::elo::INITIAL_RATING);
            t.members.push(MemberView { id: player_id, name, rating });
        }
    }
    Ok(teams)
}

fn load_fixtures(conn: &Connection, id: i64) -> Result<Vec<FixtureView>, EventError> {
    let mut stmt = conn.prepare(
        "SELECT f.id, f.stage, f.seq, f.team_a, f.team_b, f.best_of, f.status, f.session_id, s.started_at
         FROM event_fixtures f LEFT JOIN sessions s ON s.id = f.session_id
         WHERE f.competition_id = ?1 ORDER BY f.seq, f.id",
    )?;
    let mut fixtures = stmt
        .query_map([id], |r| {
            Ok(FixtureView {
                id: r.get(0)?,
                stage: r.get(1)?,
                seq: r.get(2)?,
                team_a: r.get(3)?,
                team_b: r.get(4)?,
                best_of: r.get(5)?,
                status: r.get(6)?,
                session_id: r.get(7)?,
                started_at: r.get(8)?,
                games: vec![],
                result: None,
                winner: None,
                players_a: vec![],
                players_b: vec![],
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for f in &mut fixtures {
        let Some(session_id) = f.session_id else { continue };
        let mut stmt = conn.prepare(
            "SELECT id, team1_score, team2_score FROM matches
             WHERE session_id = ?1 AND team1_score IS NOT NULL AND team2_score IS NOT NULL ORDER BY id",
        )?;
        f.games = stmt
            .query_map([session_id], |r| Ok(GameView { match_id: r.get(0)?, a: r.get(1)?, b: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = conn.prepare(
            "SELECT l.team, p.name FROM session_lineup l JOIN players p ON p.id = l.player_id
             WHERE l.session_id = ?1 ORDER BY p.name",
        )?;
        let rows = stmt
            .query_map([session_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (team, name) in rows {
            if team == 1 { f.players_a.push(name) } else { f.players_b.push(name) }
        }
    }
    Ok(fixtures)
}

/// Fill `result` and `winner` from the fixture's games.
fn set_outcome(f: &mut FixtureView) {
    if f.stage == "rr" {
        if let Some(g) = f.games.first() {
            f.result = Some([g.a, g.b]);
            f.winner = match g.a.cmp(&g.b) {
                std::cmp::Ordering::Greater => f.team_a,
                std::cmp::Ordering::Less => f.team_b,
                std::cmp::Ordering::Equal => None,
            };
        }
        return;
    }
    let games: Vec<(i64, i64)> = f.games.iter().map(|g| (g.a, g.b)).collect();
    if let TieState::Decided { winner, a, b } = tie_state(&games, f.best_of as u8) {
        f.result = Some([a as i64, b as i64]);
        f.winner = match winner {
            Side::A => f.team_a,
            Side::B => f.team_b,
        };
    }
}

/// Resolve the final's and third-place tie's sides from the decided semis.
fn resolve_playoff_sides(fixtures: &mut [FixtureView]) {
    let semi = |fixtures: &[FixtureView], n: usize| -> Option<(i64, i64)> {
        let f = fixtures.iter().filter(|f| f.stage == "semi" && f.status != "dropped").nth(n)?;
        let winner = f.winner?;
        let loser = if Some(winner) == f.team_a { f.team_b? } else { f.team_a? };
        Some((winner, loser))
    };
    let ((final_a, final_b), (third_a, third_b)) = final_and_third(semi(fixtures, 0), semi(fixtures, 1));
    for f in fixtures.iter_mut() {
        let (a, b) = match f.stage.as_str() {
            "final" => (final_a, final_b),
            "third" => (third_a, third_b),
            _ => continue,
        };
        f.team_a = f.team_a.or(a);
        f.team_b = f.team_b.or(b);
    }
}

/// Average seconds per game from recent single-match sessions (under two
/// minutes is a slip, not a game).
fn average_game_secs(conn: &Connection) -> Result<f64, EventError> {
    let avg: Option<f64> = conn.query_row(
        "SELECT AVG(duration_s) FROM (
             SELECT s.duration_s FROM sessions s
             WHERE s.duration_s >= 120 AND (SELECT COUNT(*) FROM matches m WHERE m.session_id = s.id) = 1
             ORDER BY s.id DESC LIMIT ?1)",
        [RECENT_SESSIONS],
        |r| r.get(0),
    )?;
    Ok(avg.unwrap_or(DEFAULT_GAME_SECS))
}

fn minutes_left(conn: &Connection, fixtures: &[FixtureView]) -> Result<i64, EventError> {
    let mut games_left = 0.0;
    for f in fixtures.iter().filter(|f| f.status != "dropped" && f.result.is_none()) {
        if f.stage == "rr" {
            games_left += 1.0;
        } else {
            let best_of = f.best_of as u8;
            let expected = (best_of as f64 + wins_needed(best_of) as f64) / 2.0;
            games_left += (expected - f.games.len() as f64).max(1.0);
        }
    }
    if games_left == 0.0 {
        return Ok(0);
    }
    let secs = average_game_secs(conn)? * games_left;
    Ok((secs / 300.0).ceil() as i64 * 5)
}

fn load_with(conn: &Connection, id: i64, ratings: &HashMap<i64, f64>) -> Result<Option<EventView>, EventError> {
    let head = conn
        .query_row(
            "SELECT c.name, c.starts_at, e.playoff_size, e.best_of, e.final_best_of, e.third_place,
                    e.closed_at, e.reopened_by, e.reopened_at
             FROM competitions c JOIN events e ON e.competition_id = c.id
             WHERE c.id = ?1 AND c.kind = 'tournament'",
            [id],
            |r| {
                Ok(Head {
                    name: r.get(0)?,
                    starts_at: r.get(1)?,
                    playoff_size: r.get(2)?,
                    best_of: r.get(3)?,
                    final_best_of: r.get(4)?,
                    third_place: r.get(5)?,
                    closed_at: r.get(6)?,
                    reopened_by: r.get(7)?,
                    reopened_at: r.get(8)?,
                })
            },
        )
        .optional()?;
    let Some(head) = head else { return Ok(None) };

    let teams = load_teams(conn, id, ratings)?;
    let mut fixtures = load_fixtures(conn, id)?;
    for f in fixtures.iter_mut() {
        set_outcome(f);
    }
    resolve_playoff_sides(&mut fixtures);
    for f in fixtures.iter_mut().filter(|f| f.stage == "final" || f.stage == "third") {
        set_outcome(f);
    }

    let team_ids: Vec<i64> = teams.iter().map(|t| t.id).collect();
    let results: Vec<RrResult> = fixtures
        .iter()
        .filter(|f| f.stage == "rr" && f.status != "dropped")
        .filter_map(|f| {
            let g = f.games.first()?;
            Some(RrResult { team_a: f.team_a?, team_b: f.team_b?, a: g.a, b: g.b })
        })
        .collect();
    let winner = fixtures.iter().find(|f| f.stage == "final" && f.status != "dropped").and_then(|f| f.winner);
    let minutes_left = minutes_left(conn, &fixtures)?;

    Ok(Some(EventView {
        id,
        name: head.name,
        starts_at: head.starts_at,
        closed_at: head.closed_at,
        reopened_by: head.reopened_by,
        reopened_at: head.reopened_at,
        playoff: head.playoff_size.map(|size| PlayoffSettings {
            size,
            best_of: head.best_of.unwrap_or(1),
            final_best_of: head.final_best_of.unwrap_or(1),
            third_place: head.third_place.unwrap_or(0) != 0,
        }),
        standings: table(&team_ids, &results),
        teams,
        fixtures,
        winner,
        minutes_left,
    }))
}

const MAX_SCORE: i64 = 99;

fn event_open(conn: &Connection, event: i64) -> Result<(), EventError> {
    let closed: Option<Option<String>> = conn
        .query_row("SELECT closed_at FROM events WHERE competition_id = ?1", [event], |r| r.get(0))
        .optional()?;
    match closed {
        None => Err(EventError::NotFound(format!("Event #{event} does not exist."))),
        Some(Some(_)) => Err(EventError::Conflict("This event is closed.".into())),
        Some(None) => Ok(()),
    }
}

/// The event (id, name) whose fixture owns this session, if any.
pub fn event_of_session(conn: &Connection, session_id: i64) -> rusqlite::Result<Option<(i64, String)>> {
    conn.query_row(
        "SELECT f.competition_id, c.name FROM event_fixtures f JOIN competitions c ON c.id = f.competition_id
         WHERE f.session_id = ?1 LIMIT 1",
        [session_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
}

/// Whether this competition id is an event's tournament.
pub fn is_event(conn: &Connection, competition_id: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM events WHERE competition_id = ?1)", [competition_id], |r| r.get(0))
}

/// Whether the competition is an event that has been closed.
pub fn is_closed_event(conn: &Connection, competition_id: i64) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM events WHERE competition_id = ?1 AND closed_at IS NOT NULL)",
        [competition_id],
        |r| r.get(0),
    )
}

/// Revoke the event's unrevoked keys when it closes (same stamp as
/// `auth::revoke_key`). Reopening does not restore them.
fn revoke_event_keys(tx: &Connection, event: i64) -> Result<(), EventError> {
    tx.execute(
        "UPDATE api_keys SET revoked_at = ?1 WHERE event_id = ?2 AND revoked_at IS NULL",
        params![competitions::now_string(), event],
    )?;
    Ok(())
}

/// Create a role-`user` key scoped to this open event, named
/// "Event: <event name>" (shortened, and numbered if that name is taken, to
/// fit the key-name rules). Returns the key row and its plaintext.
pub fn create_event_key(conn: &mut Connection, event: i64) -> Result<(crate::auth::ApiKeyRow, String), EventError> {
    use crate::auth::{create_key_scoped, KeyError, Role};
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    let event_name: String = tx.query_row("SELECT name FROM competitions WHERE id = ?1", [event], |r| r.get(0))?;
    let base: String = format!("Event: {event_name}").chars().take(50).collect();
    for n in 1..=99 {
        let name = if n == 1 {
            base.clone()
        } else {
            let suffix = format!(" ({n})");
            let keep = 50 - suffix.chars().count();
            format!("{}{suffix}", base.chars().take(keep).collect::<String>())
        };
        match create_key_scoped(&tx, &name, Role::User, None, Some(event)) {
            Ok(created) => {
                tx.commit()?;
                return Ok(created);
            }
            Err(KeyError::DuplicateName) => continue,
            Err(KeyError::Db(e)) => return Err(e.into()),
            Err(e) => return Err(EventError::Invalid(e.to_string())),
        }
    }
    Err(EventError::Conflict("Too many keys for this event.".into()))
}

/// Close the event: stamp `closed_at` and the tournament's `ended_at`.
pub fn close_event(conn: &mut Connection, event: i64, now: &str) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    tx.execute("UPDATE events SET closed_at = ?1 WHERE competition_id = ?2", params![now, event])?;
    tx.execute("UPDATE competitions SET ended_at = ?1 WHERE id = ?2", params![now, event])?;
    revoke_event_keys(&tx, event)?;
    tx.commit()?;
    Ok(())
}

/// Reopen a closed event, recording who did it and when.
pub fn reopen_event(conn: &mut Connection, event: i64, by: &str, now: &str) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    match event_open(&tx, event) {
        Err(EventError::Conflict(_)) => {}
        Err(e) => return Err(e),
        Ok(()) => return Err(EventError::Conflict("This event is not closed.".into())),
    }
    tx.execute(
        "UPDATE events SET closed_at = NULL, reopened_by = ?1, reopened_at = ?2 WHERE competition_id = ?3",
        params![by, now, event],
    )?;
    tx.execute("UPDATE competitions SET ended_at = NULL WHERE id = ?1", [event])?;
    tx.commit()?;
    Ok(())
}

/// The fixture as the read model shows it (play-off sides resolved), after
/// checking that the event exists, is open and owns the fixture.
fn open_fixture(conn: &Connection, event: i64, fixture: i64) -> Result<FixtureView, EventError> {
    event_open(conn, event)?;
    let view = load_with(conn, event, &HashMap::new())?
        .ok_or_else(|| EventError::NotFound(format!("Event #{event} does not exist.")))?;
    view.fixtures
        .into_iter()
        .find(|f| f.id == fixture)
        .ok_or_else(|| EventError::NotFound(format!("Fixture #{fixture} does not exist in event #{event}.")))
}

fn team_names(conn: &Connection, team: i64) -> Result<Vec<String>, EventError> {
    let mut stmt = conn.prepare(
        "SELECT p.name FROM event_team_members m JOIN players p ON p.id = m.player_id
         WHERE m.team_id = ?1 ORDER BY m.slot",
    )?;
    Ok(stmt.query_map([team], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?)
}

fn session_for(conn: &mut Connection, f: &FixtureView, event: i64, key_id: i64, started_at: &str) -> Result<i64, EventError> {
    if f.status == "dropped" {
        return Err(EventError::Conflict("This fixture was dropped.".into()));
    }
    if let Some(s) = f.session_id {
        return Ok(s);
    }
    let (Some(a), Some(b)) = (f.team_a, f.team_b) else {
        return Err(EventError::Conflict("The teams of this fixture are not known yet.".into()));
    };
    let (names_a, names_b) = (team_names(conn, a)?, team_names(conn, b)?);
    let session = models::insert_session(conn, started_at, None, &names_a, &names_b, Some(event))?;
    models::set_session_creator(conn, session, key_id)?;
    // Link only if nobody else did meanwhile; the loser of a race removes its
    // fresh (match-less) session and uses the winner's.
    let linked = conn.execute(
        "UPDATE event_fixtures SET session_id = ?1 WHERE id = ?2 AND session_id IS NULL",
        params![session, f.id],
    )?;
    if linked == 0 {
        models::delete_session(conn, session, false)?;
        let winner: i64 =
            conn.query_row("SELECT session_id FROM event_fixtures WHERE id = ?1", [f.id], |r| r.get(0))?;
        return Ok(winner);
    }
    if f.stage == "third" || f.stage == "final" {
        // Fix the sides the read model resolved from the semis.
        conn.execute("UPDATE event_fixtures SET team_a = ?1, team_b = ?2 WHERE id = ?3", params![a, b, f.id])?;
    }
    Ok(session)
}

const RR_LOCKED: &str = "The play-off has started; round-robin results are fixed.";

/// The `seq` of the first third-place/final tie that has a session, if any.
fn started_later_tie(conn: &Connection, event: i64) -> Result<Option<i64>, EventError> {
    Ok(conn.query_row(
        "SELECT MIN(seq) FROM event_fixtures
         WHERE competition_id = ?1 AND stage IN ('third', 'final') AND session_id IS NOT NULL",
        [event],
        |r| r.get(0),
    )?)
}

fn semi_locked(seq: i64) -> EventError {
    EventError::Conflict(format!("Match {seq} is already set up from this semi-final; delete it first."))
}

/// The fixture's session, created (tagged with the event's tournament, side A
/// as team 1) when it has none yet.
pub fn ensure_session(conn: &mut Connection, event: i64, fixture: i64, key_id: i64, now: &str) -> Result<i64, EventError> {
    let f = open_fixture(conn, event, fixture)?;
    session_for(conn, &f, event, key_id, now)
}

/// Enter (or change) a score. Round-robin fixtures take one game; play-off
/// ties take `game` (1-based) and are checked against the games so far.
pub fn score_fixture(
    conn: &mut Connection,
    event: i64,
    fixture: i64,
    key_id: i64,
    score: (i64, i64),
    game: Option<u8>,
    now: &str,
) -> Result<(), EventError> {
    let (a, b) = score;
    if !(0..=MAX_SCORE).contains(&a) || !(0..=MAX_SCORE).contains(&b) {
        return Err(EventError::Invalid(format!("Scores must be between 0 and {MAX_SCORE}.")));
    }
    let f = open_fixture(conn, event, fixture)?;
    if f.status == "dropped" {
        return Err(EventError::Conflict("This fixture was dropped.".into()));
    }
    let games: Vec<(i64, i64)> = f.games.iter().map(|g| (g.a, g.b)).collect();
    let rr = f.stage == "rr";
    if rr && playoff_exists(conn, event)? {
        return Err(EventError::Conflict(RR_LOCKED.into()));
    }
    let game = if rr {
        match game {
            None | Some(1) => 1,
            Some(_) => return Err(EventError::Invalid("A round-robin fixture has one game.".into())),
        }
    } else {
        let game = game.ok_or_else(|| EventError::Invalid("Say which game this is (game).".into()))?;
        let decided = matches!(tie_state(&games, f.best_of as u8), TieState::Decided { .. });
        check_game(&games, f.best_of as u8, game, a, b).map_err(|msg| {
            if decided || msg.starts_with("This result would end") {
                EventError::Conflict(msg)
            } else {
                EventError::Invalid(msg)
            }
        })?;
        game
    };
    let mut after = games.clone();
    match after.get_mut(game as usize - 1) {
        Some(g) => *g = (a, b),
        None => after.push((a, b)),
    }
    let semi_flips = if f.stage == "semi" {
        let before = tie_state(&games, f.best_of as u8);
        let flips = match (before, tie_state(&after, f.best_of as u8)) {
            (TieState::Decided { winner: w0, .. }, TieState::Decided { winner: w1, .. }) => w0 != w1,
            (TieState::Decided { .. }, _) => true,
            _ => false,
        };
        if flips
            && let Some(seq) = started_later_tie(conn, event)? {
                return Err(semi_locked(seq));
            }
        flips
    } else {
        false
    };
    let started_at = if f.session_id.is_none() && f.status != "dropped" {
        score_only_started_at(conn, event, now)?
    } else {
        now.to_string()
    };
    let session = session_for(conn, &f, event, key_id, &started_at)?;
    let finishes = rr || matches!(tie_state(&after, f.best_of as u8), TieState::Decided { .. });
    let winner = match a.cmp(&b) {
        std::cmp::Ordering::Greater => Some(1),
        std::cmp::Ordering::Less => Some(2),
        std::cmp::Ordering::Equal => None,
    };
    crate::handlers::write_and_rerate(conn, |tx| {
        // The checks above ran before the write lock: repeat the ones another
        // writer can invalidate (close, play-off created, later tie started).
        event_open(tx, event)?;
        if rr && playoff_exists(tx, event)? {
            return Err(EventError::Conflict(RR_LOCKED.into()));
        }
        if semi_flips
            && let Some(seq) = started_later_tie(tx, event)? {
                return Err(semi_locked(seq));
            }
        // Re-read inside the transaction: the view above may be stale.
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM matches
                 WHERE session_id = ?1 AND team1_score IS NOT NULL AND team2_score IS NOT NULL
                 ORDER BY id LIMIT 1 OFFSET ?2",
                params![session, game as i64 - 1],
                |r| r.get(0),
            )
            .optional()?;
        match existing {
            Some(m) => models::update_match(tx, m, Some(a), Some(b), winner).map(|_| ())?,
            None => {
                let m = models::insert_match(tx, session, &[], &[], Some(a), Some(b), winner)?;
                models::set_match_entry(tx, m, key_id, true)?;
            }
        }
        if finishes {
            // Only the first finish sets the duration; a rescore keeps it.
            let started: Option<String> = tx
                .query_row("SELECT started_at FROM sessions WHERE id = ?1 AND duration_s IS NULL", [session], |r| r.get(0))
                .optional()?;
            if let Some(started) = started {
                let secs = match (parse_ts(now), parse_ts(&started)) {
                    (Some(n), Some(s)) => (n - s).num_seconds().max(MIN_GAME_SECS),
                    _ => MIN_GAME_SECS,
                };
                tx.execute("UPDATE sessions SET duration_s = ?1 WHERE id = ?2", params![secs, session])?;
            }
        }
        Ok(())
    })?;
    Ok(())
}

/// Delete the fixture's session with its matches; the fixture is unplayed
/// again. A fixture without a session is left as it is.
pub fn delete_fixture_result(conn: &mut Connection, event: i64, fixture: i64) -> Result<(), EventError> {
    event_open(conn, event)?;
    let row: Option<(String, Option<i64>)> = conn
        .query_row(
            "SELECT stage, session_id FROM event_fixtures WHERE id = ?1 AND competition_id = ?2",
            params![fixture, event],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((stage, session)) = row else {
        return Err(EventError::NotFound(format!("Fixture #{fixture} does not exist in event #{event}.")));
    };
    if stage == "rr" && playoff_exists(conn, event)? {
        return Err(EventError::Conflict(RR_LOCKED.into()));
    }
    if let Some(session) = session {
        if stage == "semi"
            && let Some(seq) = started_later_tie(conn, event)? {
                return Err(semi_locked(seq));
            }
        crate::handlers::write_and_rerate(conn, |tx| {
            // Repeat the checks under the write lock (see score_fixture).
            event_open(tx, event)?;
            if stage == "rr" && playoff_exists(tx, event)? {
                return Err(EventError::Conflict(RR_LOCKED.into()));
            }
            if stage == "semi"
                && let Some(seq) = started_later_tie(tx, event)? {
                    return Err(semi_locked(seq));
                }
            models::delete_session(tx, session, true)?;
            if stage == "third" || stage == "final" {
                // Sides fixed when the tie started are resolved from the semis again.
                tx.execute(
                    "UPDATE event_fixtures SET team_a = NULL, team_b = NULL
                     WHERE id = ?1 AND EXISTS (SELECT 1 FROM event_fixtures s WHERE s.competition_id = ?2 AND s.stage = 'semi')",
                    params![fixture, event],
                )?;
            }
            Ok::<_, EventError>(())
        })?;
    }
    Ok(())
}

// ---- Play-off ----

/// Create the play-off from the final round-robin table: top 2 (a final) or
/// top 4 (semis, optional third-place match, final). Left teams are not seeded.
pub fn create_playoff(
    conn: &mut Connection,
    event: i64,
    size: i64,
    best_of: i64,
    final_best_of: Option<i64>,
    third_place: bool,
) -> Result<(), EventError> {
    let final_best_of = final_best_of.unwrap_or(best_of);
    if ![2, 4].contains(&size) {
        return Err(EventError::Invalid("The play-off size must be 2 or 4.".into()));
    }
    for n in [best_of, final_best_of] {
        if ![1, 3, 5].contains(&n) {
            return Err(EventError::Invalid("A play-off tie is best of 1, 3 or 5.".into()));
        }
    }
    let third_place = third_place && size == 4;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    if playoff_exists(&tx, event)? {
        return Err(EventError::Conflict("The play-off already exists.".into()));
    }
    let view = load_with(&tx, event, &HashMap::new())?
        .ok_or_else(|| EventError::NotFound(format!("Event #{event} does not exist.")))?;
    if view.fixtures.iter().any(|f| f.stage == "rr" && f.status == "open" && f.result.is_none()) {
        return Err(EventError::Conflict(
            "Every round-robin match needs a result, or must be dropped, before the play-off.".into(),
        ));
    }
    let active: HashSet<i64> = view.teams.iter().filter(|t| t.status == "active").map(|t| t.id).collect();
    let ranked: Vec<i64> = view.standings.iter().map(|r| r.team).filter(|t| active.contains(t)).collect();
    if ranked.len() < size as usize {
        return Err(EventError::Conflict(format!("A top-{size} play-off needs at least {size} teams still playing.")));
    }
    let mut seq: i64 =
        tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM event_fixtures WHERE competition_id = ?1", [event], |r| r.get(0))?;
    let mut add = |stage: &str, sides: Option<(i64, i64)>, best_of: i64| -> Result<(), EventError> {
        seq += 1;
        tx.execute(
            "INSERT INTO event_fixtures (competition_id, stage, seq, team_a, team_b, best_of) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![event, stage, seq, sides.map(|s| s.0), sides.map(|s| s.1), best_of],
        )?;
        Ok(())
    };
    let pairs = seeds(&ranked, size as u8);
    if size == 4 {
        add("semi", Some(pairs[0]), best_of)?;
        add("semi", Some(pairs[1]), best_of)?;
        if third_place {
            add("third", None, best_of)?;
        }
        add("final", None, final_best_of)?;
    } else {
        add("final", Some(pairs[0]), final_best_of)?;
    }
    tx.execute(
        "UPDATE events SET playoff_size = ?1, best_of = ?2, final_best_of = ?3, third_place = ?4 WHERE competition_id = ?5",
        params![size, best_of, final_best_of, third_place as i64, event],
    )?;
    tx.commit()?;
    Ok(())
}

/// Remove the play-off and its settings. Conflict if none exists or any of its
/// ties has a session.
pub fn cancel_playoff(conn: &mut Connection, event: i64) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    if !playoff_exists(&tx, event)? {
        return Err(EventError::Conflict("There is no play-off.".into()));
    }
    let started: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM event_fixtures WHERE competition_id = ?1 AND stage <> 'rr' AND session_id IS NOT NULL)",
        [event],
        |r| r.get(0),
    )?;
    if started {
        return Err(EventError::Conflict("A play-off tie has already started; delete its results first.".into()));
    }
    tx.execute("DELETE FROM event_fixtures WHERE competition_id = ?1 AND stage <> 'rr'", [event])?;
    tx.execute(
        "UPDATE events SET playoff_size = NULL, best_of = NULL, final_best_of = NULL, third_place = NULL WHERE competition_id = ?1",
        [event],
    )?;
    tx.commit()?;
    Ok(())
}

// ---- Lineup changes during the evening ----

fn playoff_exists(conn: &Connection, event: i64) -> Result<bool, EventError> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM event_fixtures WHERE competition_id = ?1 AND stage <> 'rr')",
        [event],
        |r| r.get(0),
    )?)
}

fn no_playoff_yet(conn: &Connection, event: i64) -> Result<(), EventError> {
    if playoff_exists(conn, event)? {
        return Err(EventError::Conflict("The play-off has started; the teams are fixed.".into()));
    }
    Ok(())
}

/// The team's number, after checking it belongs to the event and has not left.
fn active_team(conn: &Connection, event: i64, team: i64) -> Result<i64, EventError> {
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT number, status FROM event_teams WHERE id = ?1 AND competition_id = ?2",
            params![team, event],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    match row {
        None => Err(EventError::NotFound(format!("Team #{team} does not exist in event #{event}."))),
        Some((number, status)) if status == "left" => Err(EventError::Conflict(format!("Team {number} has left."))),
        Some((number, _)) => Ok(number),
    }
}

/// Validate a team's two names and resolve them to player ids (creating
/// players as needed). A player may not be in another active team of the event;
/// `own_team`'s current members are fine.
fn resolve_members(
    conn: &Connection,
    event: i64,
    names: &[String; 2],
    own_team: Option<i64>,
) -> Result<[i64; 2], EventError> {
    let mut ids = [0i64; 2];
    for (slot, name) in names.iter().enumerate() {
        crate::handlers::validate_player_name(name).map_err(|e| EventError::Invalid(e.message().to_string()))?;
        ids[slot] = models::get_or_create_player(conn, name.trim())?.id;
    }
    if ids[0] == ids[1] {
        return Err(EventError::Invalid("A team needs two different players.".into()));
    }
    for (slot, id) in ids.iter().enumerate() {
        let taken: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM event_team_members m JOIN event_teams t ON t.id = m.team_id
             WHERE t.competition_id = ?1 AND t.status = 'active' AND m.player_id = ?2 AND t.id <> ?3)",
            params![event, id, own_team.unwrap_or(-1)],
            |r| r.get(0),
        )?;
        if taken {
            return Err(EventError::Invalid(format!("Player '{}' is already in another team.", names[slot].trim())));
        }
    }
    Ok(ids)
}

/// Re-plan the unplayed round-robin fixtures. Fixtures with a session keep
/// their `seq`; open fixtures without one are re-ordered after them (late
/// teams towards the end); dropped fixtures go last. Play-off fixtures are not
/// touched, and every renumbered fixture comes after them, so seqs never
/// collide. Runs inside the caller's transaction.
pub fn replan(conn: &Connection, event: i64) -> Result<(), EventError> {
    let rows = |sql: &str| -> Result<Vec<(i64, i64, i64, i64)>, EventError> {
        let mut stmt = conn.prepare(sql)?;
        let v = stmt
            .query_map([event], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    };
    let history = rows(
        "SELECT id, seq, team_a, team_b FROM event_fixtures
         WHERE competition_id = ?1 AND stage = 'rr' AND session_id IS NOT NULL AND status = 'open' ORDER BY seq, id",
    )?;
    let pending = rows(
        "SELECT id, seq, team_a, team_b FROM event_fixtures
         WHERE competition_id = ?1 AND stage = 'rr' AND session_id IS NULL AND status = 'open' ORDER BY seq, id",
    )?;
    let dropped = rows(
        "SELECT id, seq, team_a, team_b FROM event_fixtures
         WHERE competition_id = ?1 AND stage = 'rr' AND status = 'dropped' ORDER BY seq, id",
    )?;
    let late: Vec<i64> = {
        let mut stmt =
            conn.prepare("SELECT id FROM event_teams WHERE competition_id = ?1 AND status = 'active' AND late = 1")?;
        stmt.query_map([event], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let hist_pairs: Vec<(i64, i64)> = history.iter().map(|h| (h.2, h.3)).collect();
    let pend_pairs: Vec<(i64, i64)> = pending.iter().map(|p| (p.2, p.3)).collect();
    let order = plan(&hist_pairs, &pend_pairs, &late);

    let playoff_max: i64 = conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM event_fixtures WHERE competition_id = ?1 AND stage <> 'rr'",
        [event],
        |r| r.get(0),
    )?;
    let mut seq = history.iter().map(|h| h.1).max().unwrap_or(0).max(playoff_max);
    let set_seq = |id: i64, seq: i64| conn.execute("UPDATE event_fixtures SET seq = ?1 WHERE id = ?2", params![seq, id]);
    for pair in &order {
        let (id, ..) = pending.iter().find(|p| (p.2, p.3) == *pair).expect("planned fixture was pending");
        seq += 1;
        set_seq(*id, seq)?;
    }
    for (id, ..) in &dropped {
        seq += 1;
        set_seq(*id, seq)?;
    }
    Ok(())
}

/// Swap the members of a team. Fixtures that already have a session keep the
/// players they were played with (their session lineup).
pub fn swap_members(conn: &mut Connection, event: i64, team: i64, names: &[String; 2]) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    active_team(&tx, event, team)?;
    let ids = resolve_members(&tx, event, names, Some(team))?;
    tx.execute("DELETE FROM event_team_members WHERE team_id = ?1", [team])?;
    for (slot, id) in ids.iter().enumerate() {
        tx.execute(
            "INSERT INTO event_team_members (team_id, slot, player_id) VALUES (?1, ?2, ?3)",
            params![team, slot as i64 + 1, id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

/// Add a late team: it plays every active team once, after the other unplayed
/// fixtures.
pub fn add_team(conn: &mut Connection, event: i64, names: &[String; 2]) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    no_playoff_yet(&tx, event)?;
    let total: i64 = tx.query_row("SELECT COUNT(*) FROM event_teams WHERE competition_id = ?1", [event], |r| r.get(0))?;
    if total as usize >= MAX_TEAMS {
        return Err(EventError::Invalid(format!("An event has at most {MAX_TEAMS} teams.")));
    }
    let ids = resolve_members(&tx, event, names, None)?;
    let number: i64 = tx.query_row(
        "SELECT COALESCE(MAX(number), 0) + 1 FROM event_teams WHERE competition_id = ?1",
        [event],
        |r| r.get(0),
    )?;
    tx.execute("INSERT INTO event_teams (competition_id, number, late) VALUES (?1, ?2, 1)", params![event, number])?;
    let team = tx.last_insert_rowid();
    for (slot, id) in ids.iter().enumerate() {
        tx.execute(
            "INSERT INTO event_team_members (team_id, slot, player_id) VALUES (?1, ?2, ?3)",
            params![team, slot as i64 + 1, id],
        )?;
    }
    let others: Vec<i64> = {
        let mut stmt = tx.prepare(
            "SELECT id FROM event_teams WHERE competition_id = ?1 AND status = 'active' AND id <> ?2 ORDER BY number",
        )?;
        stmt.query_map(params![event, team], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let max_seq: i64 =
        tx.query_row("SELECT COALESCE(MAX(seq), 0) FROM event_fixtures WHERE competition_id = ?1", [event], |r| r.get(0))?;
    for (i, other) in others.iter().enumerate() {
        tx.execute(
            "INSERT INTO event_fixtures (competition_id, stage, seq, team_a, team_b) VALUES (?1, 'rr', ?2, ?3, ?4)",
            params![event, max_seq + 1 + i as i64, other, team],
        )?;
    }
    replan(&tx, event)?;
    tx.commit()?;
    Ok(())
}

/// Mark a team late: its unplayed matches move towards the end.
pub fn team_later(conn: &mut Connection, event: i64, team: i64) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    no_playoff_yet(&tx, event)?;
    active_team(&tx, event, team)?;
    tx.execute("UPDATE event_teams SET late = 1 WHERE id = ?1", [team])?;
    replan(&tx, event)?;
    tx.commit()?;
    Ok(())
}

/// A team leaves: its round-robin fixtures without a result are dropped (a
/// started one loses its empty session); its results stay. Refused once the
/// play-off exists.
pub fn team_leave(conn: &mut Connection, event: i64, team: i64) -> Result<(), EventError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    event_open(&tx, event)?;
    active_team(&tx, event, team)?;
    if playoff_exists(&tx, event)? {
        return Err(EventError::Conflict(
            "The play-off has started; enter a walkover result or cancel the play-off.".into(),
        ));
    }
    tx.execute("UPDATE event_teams SET status = 'left' WHERE id = ?1", [team])?;
    let started: Vec<(i64, i64)> = {
        let mut stmt = tx.prepare(
            "SELECT id, session_id FROM event_fixtures
             WHERE competition_id = ?1 AND stage = 'rr' AND status = 'open' AND session_id IS NOT NULL
             AND (team_a = ?2 OR team_b = ?2)
             AND NOT EXISTS (SELECT 1 FROM matches m WHERE m.session_id = event_fixtures.session_id)",
        )?;
        let rows = stmt.query_map(params![event, team], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (fixture, session) in started {
        models::delete_session(&tx, session, false)?;
        tx.execute("UPDATE event_fixtures SET session_id = NULL WHERE id = ?1", [fixture])?;
    }
    tx.execute(
        "UPDATE event_fixtures SET status = 'dropped'
         WHERE competition_id = ?1 AND stage = 'rr' AND session_id IS NULL AND status = 'open'
         AND (team_a = ?2 OR team_b = ?2)",
        params![event, team],
    )?;
    replan(&tx, event)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::order::cost;

    fn teams6() -> Vec<[String; 2]> {
        ["A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L"]
            .chunks(2)
            .map(|c| [c[0].to_string(), c[1].to_string()])
            .collect()
    }

    fn done(path: std::path::PathBuf, conn: Connection) {
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn create_builds_teams_members_fixtures() {
        let (path, mut conn) = crate::db::open_temp("ev_create");
        let id = create_event(&mut conn, "Kapustnica", &teams6(), "2026-12-10 18:00:00").unwrap();
        let (kind, name): (String, String) = conn
            .query_row("SELECT kind, name FROM competitions WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((kind.as_str(), name.as_str()), ("tournament", "Kapustnica"));
        let n_teams: i64 = conn.query_row("SELECT COUNT(*) FROM event_teams WHERE competition_id = ?1", [id], |r| r.get(0)).unwrap();
        assert_eq!(n_teams, 6);
        let mut stmt = conn
            .prepare("SELECT team_a, team_b FROM event_fixtures WHERE competition_id = ?1 AND stage = 'rr' ORDER BY seq")
            .unwrap();
        let seq: Vec<(i64, i64)> = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        drop(stmt);
        assert_eq!(seq.len(), 15);
        assert_eq!(cost(&seq), (0, 0));
        let ann: i64 = conn.query_row("SELECT id FROM players WHERE name = 'A'", [], |r| r.get(0)).unwrap();
        let member: i64 = conn
            .query_row(
                "SELECT player_id FROM event_team_members m JOIN event_teams t ON t.id = m.team_id WHERE t.number = 1 AND m.slot = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(member, ann);
        done(path, conn);
    }

    #[test]
    fn create_rejects_player_in_two_teams() {
        let (path, mut conn) = crate::db::open_temp("ev_dupe");
        let teams = vec![["Ann".to_string(), "Bob".to_string()], ["ann".to_string(), "Cy".to_string()]];
        assert!(matches!(create_event(&mut conn, "X", &teams, "2026-12-10 18:00:00"), Err(EventError::Invalid(_))));
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM competitions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        done(path, conn);
    }

    #[test]
    fn losing_the_link_race_reuses_the_winners_session() {
        let (path, mut conn) = crate::db::open_temp("ev_race");
        let id = create_event(&mut conn, "Race", &teams6(), "2026-12-10 18:00:00").unwrap();
        let fid: i64 = conn.query_row("SELECT MIN(id) FROM event_fixtures", [], |r| r.get(0)).unwrap();
        let stale = open_fixture(&conn, id, fid).unwrap();
        assert!(stale.session_id.is_none());
        // Winner links first; the loser still holds the stale NULL view.
        let (key, _) = crate::auth::create_key(&conn, "Adm", crate::auth::Role::Admin, None).unwrap();
        let won = session_for(&mut conn, &stale, id, key.id, "2026-12-10 18:01:00").unwrap();
        let lost = session_for(&mut conn, &stale, id, key.id, "2026-12-10 18:01:01").unwrap();
        assert_eq!(won, lost);
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        done(path, conn);
    }

    #[test]
    fn create_rejects_one_team() {
        let (path, mut conn) = crate::db::open_temp("ev_one");
        let teams = vec![["Ann".to_string(), "Bob".to_string()]];
        assert!(matches!(create_event(&mut conn, "X", &teams, "2026-12-10 18:00:00"), Err(EventError::Invalid(_))));
        done(path, conn);
    }

    #[test]
    fn view_round_trip() {
        let (path, mut conn) = crate::db::open_temp("ev_view");
        let id = create_event(&mut conn, "Kapustnica", &teams6(), "2026-12-10 18:00:00").unwrap();
        let v = load_event(&conn, id, "2026-12-10 18:05:00").unwrap().unwrap();
        assert_eq!(v.fixtures.len(), 15);
        assert_eq!(v.teams.len(), 6);
        assert_eq!(v.teams[0].members.len(), 2);
        assert_eq!(v.teams[0].members[0].rating, crate::elo::INITIAL_RATING);
        assert_eq!(v.standings.len(), 6);
        assert!(v.standings.iter().all(|r| r.played == 0));
        assert_eq!(v.minutes_left, 150);
        assert!(load_event(&conn, id + 100, "x").unwrap().is_none());
        let list = list_events(&conn, "x").unwrap();
        assert_eq!((list[0].teams, list[0].played, list[0].total), (6, 0, 15));
        done(path, conn);
    }
}
