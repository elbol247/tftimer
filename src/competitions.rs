//! Seasons and tournaments ("competitions").
//!
//! A season runs from its `starts_at` until the next season's `starts_at`;
//! a session belongs to the latest season that started at or before it.
//! A tournament owns exactly the sessions tagged with its id.
//! Nothing here stores ratings: competition Elo is replayed on demand.

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S";
const MAX_NAME_LEN: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Season,
    Tournament,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Season => "season",
            Kind::Tournament => "tournament",
        }
    }

    fn from_db(s: &str) -> Kind {
        if s == "season" { Kind::Season } else { Kind::Tournament }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Competition {
    pub id: i64,
    pub kind: Kind,
    pub name: String,
    pub starts_at: String,
    /// Tournaments only: when it was finished. `None` = active.
    pub ended_at: Option<String>,
    /// Seasons only: the next season's `starts_at` (exclusive end), if any.
    pub ends_at: Option<String>,
    /// Seasons only: true for the season running at "now".
    pub current: bool,
}

#[derive(Debug)]
pub enum CompetitionError {
    Invalid(String),
    NotFound,
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for CompetitionError {
    fn from(e: rusqlite::Error) -> Self {
        CompetitionError::Db(e)
    }
}

impl std::fmt::Display for CompetitionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompetitionError::Invalid(m) => write!(f, "{m}"),
            CompetitionError::NotFound => write!(f, "not found"),
            CompetitionError::Db(e) => write!(f, "{e}"),
        }
    }
}

#[derive(Debug, Default)]
pub struct CompetitionPatch {
    pub name: Option<String>,
    pub starts_at: Option<String>,
    /// `Some(None)` reopens a tournament, `Some(Some(ts))` finishes it.
    pub ended_at: Option<Option<String>>,
}

/// Local "now" in the same format as `sessions.started_at`.
pub fn now_string() -> String {
    chrono::Local::now().format(TS_FORMAT).to_string()
}

/// Accept `YYYY-MM-DD` (midnight) or `YYYY-MM-DD HH:MM:SS`; anything else is `None`.
pub fn normalize_timestamp(s: &str) -> Option<String> {
    let s = s.trim();
    if let Ok(dt) = chrono::NaiveDateTime::parse_from_str(s, TS_FORMAT) {
        return Some(dt.format(TS_FORMAT).to_string());
    }
    chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| dt.format(TS_FORMAT).to_string())
}

fn valid_name(name: &str) -> Result<String, CompetitionError> {
    let n = name.trim();
    if n.is_empty() {
        return Err(CompetitionError::Invalid("Name cannot be empty".into()));
    }
    if n.chars().count() > MAX_NAME_LEN {
        return Err(CompetitionError::Invalid(format!("Name exceeds {MAX_NAME_LEN} characters")));
    }
    Ok(n.to_string())
}

fn valid_ts(s: &str, field: &str) -> Result<String, CompetitionError> {
    normalize_timestamp(s).ok_or_else(|| {
        CompetitionError::Invalid(format!("Invalid {field} '{s}': use YYYY-MM-DD or YYYY-MM-DD HH:MM:SS"))
    })
}

/// Reject a season start that another season (other than `except`) already uses.
fn check_unique_season_start(conn: &Connection, starts_at: &str, except: Option<i64>) -> Result<(), CompetitionError> {
    let taken = conn
        .query_row(
            "SELECT 1 FROM competitions WHERE kind = 'season' AND starts_at = ?1 AND id IS NOT ?2",
            rusqlite::params![starts_at, except],
            |_| Ok(()),
        )
        .optional()?
        .is_some();
    if taken {
        return Err(CompetitionError::Invalid(format!("A season already starts at {starts_at}")));
    }
    Ok(())
}

pub fn create(conn: &Connection, kind: Kind, name: &str, starts_at: &str) -> Result<i64, CompetitionError> {
    let name = valid_name(name)?;
    let starts_at = valid_ts(starts_at, "starts_at")?;
    if kind == Kind::Season {
        check_unique_season_start(conn, &starts_at, None)?;
    }
    conn.execute(
        "INSERT INTO competitions (kind, name, starts_at) VALUES (?1, ?2, ?3)",
        (kind.as_str(), &name, &starts_at),
    )?;
    Ok(conn.last_insert_rowid())
}

const SELECT_COMPETITION: &str = "
    SELECT c.id, c.kind, c.name, c.starts_at, c.ended_at,
           CASE WHEN c.kind = 'season' THEN
               (SELECT MIN(n.starts_at) FROM competitions n
                WHERE n.kind = 'season' AND n.starts_at > c.starts_at)
           END AS ends_at
    FROM competitions c";

fn row_to_competition(row: &rusqlite::Row, now: &str) -> rusqlite::Result<Competition> {
    let kind = Kind::from_db(&row.get::<_, String>(1)?);
    let starts_at: String = row.get(3)?;
    let ends_at: Option<String> = row.get(5)?;
    let current = kind == Kind::Season
        && starts_at.as_str() <= now
        && ends_at.as_deref().is_none_or(|e| now < e);
    Ok(Competition { id: row.get(0)?, kind, name: row.get(2)?, starts_at, ended_at: row.get(4)?, ends_at, current })
}

/// All competitions (optionally of one kind), newest `starts_at` first.
pub fn list(conn: &Connection, kind: Option<Kind>, now: &str) -> rusqlite::Result<Vec<Competition>> {
    let sql = format!("{SELECT_COMPETITION} WHERE ?1 IS NULL OR c.kind = ?1 ORDER BY c.starts_at DESC, c.id DESC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([kind.map(Kind::as_str)], |r| row_to_competition(r, now))?;
    rows.collect()
}

pub fn get(conn: &Connection, id: i64, now: &str) -> rusqlite::Result<Option<Competition>> {
    let sql = format!("{SELECT_COMPETITION} WHERE c.id = ?1");
    conn.query_row(&sql, [id], |r| row_to_competition(r, now)).optional()
}

pub fn update(conn: &Connection, id: i64, patch: &CompetitionPatch) -> Result<(), CompetitionError> {
    let current = get(conn, id, &now_string())?.ok_or(CompetitionError::NotFound)?;
    let name = match &patch.name {
        Some(n) => valid_name(n)?,
        None => current.name,
    };
    let starts_at = match &patch.starts_at {
        Some(s) => valid_ts(s, "starts_at")?,
        None => current.starts_at,
    };
    if current.kind == Kind::Season {
        check_unique_season_start(conn, &starts_at, Some(id))?;
    }
    let ended_at = match &patch.ended_at {
        None => current.ended_at,
        Some(_) if current.kind == Kind::Season => {
            return Err(CompetitionError::Invalid("Seasons cannot be finished; start a new season instead".into()));
        }
        Some(None) => None,
        Some(Some(ts)) => Some(valid_ts(ts, "ended_at")?),
    };
    conn.execute(
        "UPDATE competitions SET name = ?1, starts_at = ?2, ended_at = ?3 WHERE id = ?4",
        rusqlite::params![name, starts_at, ended_at, id],
    )?;
    Ok(())
}

/// Delete a competition. Tagged sessions are untagged by `ON DELETE SET NULL`.
/// Event keys scoped to it are revoked in the same transaction (their rows
/// stay: sessions and matches reference them for attribution).
pub fn delete(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE api_keys SET revoked_at = ?1 WHERE event_id = ?2 AND revoked_at IS NULL",
        rusqlite::params![now_string(), id],
    )?;
    let deleted = tx.execute("DELETE FROM competitions WHERE id = ?1", [id])? > 0;
    tx.commit()?;
    Ok(deleted)
}

/// Ids of the sessions belonging to a competition, ascending.
pub fn session_ids(conn: &Connection, c: &Competition) -> rusqlite::Result<Vec<i64>> {
    match c.kind {
        Kind::Season => conn
            .prepare("SELECT id FROM sessions WHERE started_at >= ?1 AND (?2 IS NULL OR started_at < ?2) ORDER BY id")?
            .query_map(rusqlite::params![c.starts_at, c.ends_at], |r| r.get(0))?
            .collect(),
        Kind::Tournament => conn
            .prepare("SELECT id FROM sessions WHERE tournament_id = ?1 ORDER BY id")?
            .query_map([c.id], |r| r.get(0))?
            .collect(),
    }
}

/// The season session `session_id` falls in: the latest season starting at or
/// before the session's start (the membership rule of [`session_ids`]).
/// `None` for a session before the first season, or an unknown session.
pub fn season_of_session(conn: &Connection, session_id: i64, now: &str) -> rusqlite::Result<Option<Competition>> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT c.id FROM competitions c JOIN sessions s ON s.id = ?1
             WHERE c.kind = 'season' AND c.starts_at <= s.started_at
             ORDER BY c.starts_at DESC LIMIT 1",
            [session_id],
            |r| r.get(0),
        )
        .optional()?;
    match id {
        Some(id) => get(conn, id, now),
        None => Ok(None),
    }
}

/// Ok if `id` is a tournament (and active, if required).
pub fn check_tournament(conn: &Connection, id: i64, require_active: bool) -> Result<(), CompetitionError> {
    let c = get(conn, id, &now_string())?.ok_or(CompetitionError::NotFound)?;
    if c.kind != Kind::Tournament {
        return Err(CompetitionError::Invalid(format!("Competition #{id} is a season, not a tournament")));
    }
    if require_active && c.ended_at.is_some() {
        return Err(CompetitionError::Invalid(format!("Tournament '{}' is finished", c.name)));
    }
    Ok(())
}

/// A competition resolved for stats: its sessions and its own Elo.
pub struct Scope {
    pub competition: Competition,
    pub session_ids: Vec<i64>,
    /// Player id -> competition Elo (only players with matches in it).
    pub ratings: std::collections::HashMap<i64, f64>,
}

impl Scope {
    /// `(1,2,3)` for `IN` clauses; `()` when empty (valid in SQLite, matches
    /// nothing). Ids are integers from the database, so inlining is safe.
    pub fn sql_ids(&self) -> String {
        let ids: Vec<String> = self.session_ids.iter().map(i64::to_string).collect();
        format!("({})", ids.join(","))
    }
}

/// Resolve competition `id` into a [`Scope`]; `None` if it doesn't exist.
pub fn load_scope(conn: &Connection, id: i64, now: &str) -> rusqlite::Result<Option<Scope>> {
    let Some(competition) = get(conn, id, now)? else {
        return Ok(None);
    };
    let session_ids = session_ids(conn, &competition)?;
    let ratings = crate::elo::competition_ratings(conn, &session_ids)?
        .into_iter()
        .map(|r| (r.player.id, r.rating))
        .collect();
    Ok(Some(Scope { competition, session_ids, ratings }))
}

/// Attach a session to a tournament (or detach with `None`).
/// `require_active` rejects finished tournaments (used when creating sessions).
pub fn set_session_tournament(
    conn: &Connection,
    session_id: i64,
    tournament_id: Option<i64>,
    require_active: bool,
) -> Result<(), CompetitionError> {
    if !crate::db::session_exists(conn, session_id)? {
        return Err(CompetitionError::NotFound);
    }
    if let Some(tid) = tournament_id {
        check_tournament(conn, tid, require_active)?;
    }
    conn.execute(
        "UPDATE sessions SET tournament_id = ?1 WHERE id = ?2",
        rusqlite::params![tournament_id, session_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use rusqlite::Connection;

    fn session_at(conn: &Connection, ts: &str) -> i64 {
        conn.execute("INSERT INTO sessions (started_at, duration_s) VALUES (?1, 600)", [ts]).unwrap();
        conn.last_insert_rowid()
    }

    fn cleanup(path: std::path::PathBuf, conn: Connection) {
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    const NOW: &str = "2026-11-30 12:00:00";

    #[test]
    fn normalize_timestamp_forms() {
        assert_eq!(normalize_timestamp("2026-12-01").as_deref(), Some("2026-12-01 00:00:00"));
        assert_eq!(normalize_timestamp(" 2026-12-01 18:30:00 ").as_deref(), Some("2026-12-01 18:30:00"));
        assert_eq!(normalize_timestamp("12/01/2026"), None);
        assert_eq!(normalize_timestamp("2026-13-01"), None);
        assert_eq!(normalize_timestamp(""), None);
    }

    #[test]
    fn migration_is_idempotent() {
        let (path, conn) = db::open_temp("comp_migr");
        drop(conn);
        db::migrate(path.to_str().unwrap()).unwrap();
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name = 'tournament_id'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        cleanup(path, conn);
    }

    #[test]
    fn season_membership_and_ends_at() {
        let (path, conn) = db::open_temp("comp_season");
        let s1 = create(&conn, Kind::Season, "S1", "2026-01-01").unwrap();
        let s2 = create(&conn, Kind::Season, "S2", "2026-06-01").unwrap();
        let _before = session_at(&conn, "2025-12-31 10:00:00");
        let mid = session_at(&conn, "2026-03-01 10:00:00");
        let late = session_at(&conn, "2026-07-01 10:00:00");

        let c1 = get(&conn, s1, NOW).unwrap().unwrap();
        let c2 = get(&conn, s2, NOW).unwrap().unwrap();
        assert_eq!(session_ids(&conn, &c1).unwrap(), vec![mid]);
        assert_eq!(session_ids(&conn, &c2).unwrap(), vec![late]);
        assert_eq!(c1.ends_at.as_deref(), Some("2026-06-01 00:00:00"));
        assert_eq!(c2.ends_at, None);
        cleanup(path, conn);
    }

    #[test]
    fn season_boundary_is_inclusive() {
        let (path, conn) = db::open_temp("comp_boundary");
        let s1 = create(&conn, Kind::Season, "S1", "2026-01-01").unwrap();
        let s2 = create(&conn, Kind::Season, "S2", "2026-06-01 00:00:00").unwrap();
        let at = session_at(&conn, "2026-06-01 00:00:00");
        let c1 = get(&conn, s1, NOW).unwrap().unwrap();
        let c2 = get(&conn, s2, NOW).unwrap().unwrap();
        assert_eq!(session_ids(&conn, &c1).unwrap(), Vec::<i64>::new());
        assert_eq!(session_ids(&conn, &c2).unwrap(), vec![at]);
        cleanup(path, conn);
    }

    #[test]
    fn future_season_is_not_current() {
        let (path, conn) = db::open_temp("comp_future");
        let s1 = create(&conn, Kind::Season, "S1", "2026-01-01").unwrap();
        let s2 = create(&conn, Kind::Season, "S2", "2027-01-01").unwrap();
        let today = session_at(&conn, "2026-11-30 10:00:00");
        let all = list(&conn, Some(Kind::Season), NOW).unwrap();
        let cur = |id: i64| all.iter().find(|c| c.id == id).unwrap().current;
        assert!(cur(s1));
        assert!(!cur(s2));
        assert_eq!(all[0].id, s2, "newest starts_at first");
        let c1 = get(&conn, s1, NOW).unwrap().unwrap();
        assert_eq!(session_ids(&conn, &c1).unwrap(), vec![today]);
        cleanup(path, conn);
    }

    #[test]
    fn duplicate_season_start_rejected() {
        let (path, conn) = db::open_temp("comp_dup");
        create(&conn, Kind::Season, "S1", "2026-01-01").unwrap();
        assert!(matches!(create(&conn, Kind::Season, "S2", "2026-01-01 00:00:00"), Err(CompetitionError::Invalid(_))));
        assert!(create(&conn, Kind::Tournament, "Cup", "2026-01-01").is_ok());
        cleanup(path, conn);
    }

    #[test]
    fn invalid_names_and_dates_rejected() {
        let (path, conn) = db::open_temp("comp_invalid");
        assert!(matches!(create(&conn, Kind::Season, "  ", "2026-01-01"), Err(CompetitionError::Invalid(_))));
        assert!(matches!(create(&conn, Kind::Season, &"x".repeat(51), "2026-01-01"), Err(CompetitionError::Invalid(_))));
        assert!(matches!(create(&conn, Kind::Season, "S", "12/01/2026"), Err(CompetitionError::Invalid(_))));
        cleanup(path, conn);
    }

    #[test]
    fn tournament_membership_and_tagging() {
        let (path, conn) = db::open_temp("comp_tag");
        let t = create(&conn, Kind::Tournament, "Cup", "2026-12-01").unwrap();
        let season = create(&conn, Kind::Season, "S", "2026-01-01").unwrap();
        let s = session_at(&conn, "2026-12-01 18:00:00");

        set_session_tournament(&conn, s, Some(t), true).unwrap();
        let tc = get(&conn, t, NOW).unwrap().unwrap();
        assert_eq!(session_ids(&conn, &tc).unwrap(), vec![s]);

        assert!(matches!(set_session_tournament(&conn, s, Some(season), false), Err(CompetitionError::Invalid(_))));
        assert!(matches!(set_session_tournament(&conn, s, Some(999), false), Err(CompetitionError::NotFound)));
        assert!(matches!(set_session_tournament(&conn, 999, Some(t), false), Err(CompetitionError::NotFound)));

        let finish = CompetitionPatch { ended_at: Some(Some("2026-12-02".into())), ..Default::default() };
        update(&conn, t, &finish).unwrap();
        assert_eq!(get(&conn, t, NOW).unwrap().unwrap().ended_at.as_deref(), Some("2026-12-02 00:00:00"));
        assert!(matches!(set_session_tournament(&conn, s, Some(t), true), Err(CompetitionError::Invalid(_))));
        assert!(set_session_tournament(&conn, s, Some(t), false).is_ok());

        set_session_tournament(&conn, s, None, false).unwrap();
        assert_eq!(session_ids(&conn, &tc).unwrap(), Vec::<i64>::new());
        cleanup(path, conn);
    }

    #[test]
    fn deleting_tournament_untags_sessions() {
        let (path, conn) = db::open_temp("comp_delete");
        let season = create(&conn, Kind::Season, "S", "2026-01-01").unwrap();
        let t = create(&conn, Kind::Tournament, "Cup", "2026-12-01").unwrap();
        let s = session_at(&conn, "2026-12-01 18:00:00");
        set_session_tournament(&conn, s, Some(t), true).unwrap();

        assert!(delete(&conn, t).unwrap());
        assert!(!delete(&conn, t).unwrap());
        let sess = crate::models::get_session(&conn, s).unwrap().unwrap();
        assert_eq!(sess.tournament_id, None);
        let sc = get(&conn, season, NOW).unwrap().unwrap();
        assert_eq!(session_ids(&conn, &sc).unwrap(), vec![s]);
        cleanup(path, conn);
    }

    #[test]
    fn ended_at_rejected_for_season() {
        let (path, conn) = db::open_temp("comp_season_end");
        let season = create(&conn, Kind::Season, "S", "2026-01-01").unwrap();
        let patch = CompetitionPatch { ended_at: Some(Some("2026-12-01".into())), ..Default::default() };
        assert!(matches!(update(&conn, season, &patch), Err(CompetitionError::Invalid(_))));
        assert!(matches!(update(&conn, 999, &CompetitionPatch::default()), Err(CompetitionError::NotFound)));
        cleanup(path, conn);
    }

    #[test]
    fn session_carries_tournament_name() {
        let (path, mut conn) = db::open_temp("comp_session_name");
        let t = create(&conn, Kind::Tournament, "Xmas Cup", "2026-12-01").unwrap();
        let sid = crate::models::insert_session(&mut conn, "2026-12-01 18:00:00", None,
            &["A".to_string()], &["B".to_string()], Some(t)).unwrap();
        let s = crate::models::get_session(&conn, sid).unwrap().unwrap();
        assert_eq!(s.tournament_id, Some(t));
        assert_eq!(s.tournament_name.as_deref(), Some("Xmas Cup"));
        cleanup(path, conn);
    }
}
