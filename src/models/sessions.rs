//! Sessions: create, list (paged), load, start time, delete.

use super::*;
use crate::db;
use crate::play_position::{name_key, positions_by, PositionsById, PositionsByName};
use rusqlite::{params, types::Value, OptionalExtension, Result};

/// Insert a session with its players and (optional) matches.
/// `duration_s` may be `None` when the session is created before its
/// length is known; it can be set later via `update_session_duration`.
///
/// `team1` and `team2` are the default team compositions for the session.
/// They are stored in `session_players` (tagged with the team) and used as
/// the default when adding matches without specifying teams.
pub fn insert_session(
    conn: &mut rusqlite::Connection,
    started_at: &str,
    duration_s: Option<i64>,
    team1: &[String],
    team2: &[String],
    tournament_id: Option<i64>,
) -> Result<i64> {
    insert_session_with_positions(conn, started_at, duration_s, team1, team2, tournament_id, &PositionsByName::new())
}

/// [`insert_session`], storing the positions played (keyed by
/// `play_position::name_key`) on the starting teams and the initial lineup.
pub fn insert_session_with_positions(
    conn: &mut rusqlite::Connection,
    started_at: &str,
    duration_s: Option<i64>,
    team1: &[String],
    team2: &[String],
    tournament_id: Option<i64>,
    positions: &PositionsByName,
) -> Result<i64> {
    let tx = conn.transaction()?;
    let duration_val = match duration_s {
        Some(v) => Value::Integer(v),
        None => Value::Null,
    };
    tx.execute(
        "INSERT INTO sessions (started_at, duration_s, tournament_id) VALUES (?1, ?2, ?3)",
        params![started_at, duration_val, tournament_id],
    )?;
    let session_id = tx.last_insert_rowid();

    // Store the default team composition: every player is recorded in
    // session_players together with the team (1 or 2) they were created in.
    // This is later used as the default when adding matches without teams.
    for name in team1 {
        let p = get_or_create_player(&tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO session_players (session_id, player_id, team, position) VALUES (?1, ?2, 1, ?3)",
            (session_id, p.id, positions.get(&name_key(name))),
        )?;
    }
    for name in team2 {
        let p = get_or_create_player(&tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO session_players (session_id, player_id, team, position) VALUES (?1, ?2, 2, ?3)",
            (session_id, p.id, positions.get(&name_key(name))),
        )?;
    }
    // The current lineup starts out as the starting teams.
    crate::lineup::set_lineup_with_positions(&tx, session_id, team1, team2, positions)?;

    tx.commit()?;
    Ok(session_id)
}

/// Set or update the duration of an existing session.
/// Returns the number of rows updated (0 if the session does not exist).
pub fn update_session_duration(
    conn: &mut rusqlite::Connection,
    session_id: i64,
    duration_s: i64,
) -> Result<usize> {
    let n = conn.execute(
        "UPDATE sessions SET duration_s = ?1 WHERE id = ?2",
        (duration_s, session_id),
    )?;
    Ok(n)
}

pub fn set_session_creator(conn: &rusqlite::Connection, session_id: i64, key_id: i64) -> Result<()> {
    conn.execute("UPDATE sessions SET created_by = ?1 WHERE id = ?2", rusqlite::params![key_id, session_id])?;
    Ok(())
}

pub fn set_session_started_at(conn: &rusqlite::Connection, session_id: i64, started_at: &str) -> Result<()> {
    conn.execute("UPDATE sessions SET started_at = ?1 WHERE id = ?2", params![started_at, session_id])?;
    Ok(())
}

/// Outcome of [`delete_session`].
#[derive(Debug, PartialEq, Eq)]
pub enum DeleteSession {
    /// Deleted, together with this many matches.
    Deleted(i64),
    NotFound,
    /// The session has this many matches and `with_matches` was false; it
    /// was left untouched.
    HasMatches(i64),
}

/// Delete a session with its roster and lineup. A session with matches is
/// refused unless `with_matches`, in which case its matches (and their
/// players and ratings) go too. Opens no transaction and does not re-rate:
/// run it inside `write_and_rerate`.
pub fn delete_session(conn: &rusqlite::Connection, session_id: i64, with_matches: bool) -> Result<DeleteSession> {
    use rusqlite::OptionalExtension;
    let matches: Option<i64> = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM matches WHERE session_id = s.id) FROM sessions s WHERE s.id = ?1",
            [session_id],
            |r| r.get(0),
        )
        .optional()?;
    let n = match matches {
        None => return Ok(DeleteSession::NotFound),
        Some(n) if n > 0 && !with_matches => return Ok(DeleteSession::HasMatches(n)),
        Some(n) => n,
    };
    // Explicit deletes rather than relying on ON DELETE CASCADE.
    let in_session = "SELECT id FROM matches WHERE session_id = ?1";
    conn.execute(&format!("DELETE FROM match_ratings WHERE match_id IN ({in_session})"), [session_id])?;
    conn.execute(&format!("DELETE FROM match_players WHERE match_id IN ({in_session})"), [session_id])?;
    conn.execute("DELETE FROM matches WHERE session_id = ?1", [session_id])?;
    conn.execute("DELETE FROM session_lineup WHERE session_id = ?1", [session_id])?;
    conn.execute("DELETE FROM session_players WHERE session_id = ?1", [session_id])?;
    conn.execute("DELETE FROM sessions WHERE id = ?1", [session_id])?;
    Ok(DeleteSession::Deleted(n))
}

pub fn get_session(conn: &rusqlite::Connection, session_id: i64) -> Result<Option<Session>> {
    let meta = conn
        .query_row(
            "SELECT s.id, s.started_at, s.duration_s, s.tournament_id, c.name,
                (SELECT COUNT(*) FROM matches m WHERE m.session_id = s.id)
             FROM sessions s LEFT JOIN competitions c ON c.id = s.tournament_id
             WHERE s.id = ?1",
            [session_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()?;

    let Some((id, started_at, duration_s, tournament_id, tournament_name, match_count)) = meta else {
        return Ok(None);
    };

    let (team1, team2) = db::get_session_teams(conn, id)?;

    let (lineup_team1, lineup_team2) = crate::lineup::get_lineup(conn, id)?;
    let positions = session_positions(conn, id)?;
    let lineup_positions = crate::lineup::lineup_positions(conn, id)?;
    Ok(Some(Session {
        id, started_at, duration_s, team1, team2, positions, lineup_team1, lineup_team2, lineup_positions,
        match_count, tournament_id, tournament_name,
    }))
}

/// Positions on the session's starting teams, by player id.
pub fn session_positions(conn: &rusqlite::Connection, session_id: i64) -> Result<PositionsById> {
    Ok(positions_by(conn, "session_players", "session_id", &[session_id])?.remove(&session_id).unwrap_or_default())
}

#[cfg(test)]
pub fn list_sessions(conn: &rusqlite::Connection) -> Result<Vec<Session>> {
    Ok(list_sessions_page(conn, &SessionFilter::default())?.0)
}

/// Which sessions [`list_sessions_page`] returns.
#[derive(Debug, Default, Clone)]
pub struct SessionFilter {
    /// Only sessions this player took part in (roster, lineup or a match).
    pub player_id: Option<i64>,
    /// Page size; `None` = all.
    pub limit: Option<i64>,
    pub offset: i64,
}

/// Sessions newest first, filtered and paged, plus the total number that
/// match the filter (ignoring limit/offset).
pub fn list_sessions_page(conn: &rusqlite::Connection, f: &SessionFilter) -> Result<(Vec<Session>, i64)> {
    let filter = if f.player_id.is_some() {
        "WHERE s.id IN (
             SELECT session_id FROM session_players WHERE player_id = ?1
             UNION SELECT session_id FROM session_lineup WHERE player_id = ?1
             UNION SELECT m.session_id FROM matches m JOIN match_players mp ON mp.match_id = m.id
                   WHERE mp.player_id = ?1)"
    } else {
        "WHERE ?1 IS NULL"
    };
    let total: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM sessions s {filter}"), [f.player_id], |r| r.get(0))?;
    let mut stmt = conn.prepare(&format!(
        "SELECT s.id, s.started_at, s.duration_s, s.tournament_id, c.name,
                (SELECT COUNT(*) FROM matches m WHERE m.session_id = s.id)
         FROM sessions s LEFT JOIN competitions c ON c.id = s.tournament_id
         {filter}
         ORDER BY s.id DESC
         LIMIT ?2 OFFSET ?3"
    ))?;
    // SQLite: a negative LIMIT means no limit.
    let metas = stmt.query_map(params![f.player_id, f.limit.unwrap_or(-1), f.offset], |row| {
        let dur: Option<i64> = row.get(2).ok().flatten();
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            dur,
            row.get::<_, Option<i64>>(3)?,
            row.get::<_, Option<String>>(4)?,
            row.get::<_, i64>(5)?,
        ))
    })?.collect::<Result<Vec<_>>>()?;

    // Rosters and lineups of the whole page in two queries, not two per session.
    let ids: Vec<i64> = metas.iter().map(|m| m.0).collect();
    let mut rosters = sides_by_session(conn, "session_players", &ids)?;
    let mut lineups = sides_by_session(conn, "session_lineup", &ids)?;
    let mut roster_pos = positions_by(conn, "session_players", "session_id", &ids)?;
    let mut lineup_pos = positions_by(conn, "session_lineup", "session_id", &ids)?;
    let mut out = Vec::new();
    for (id, started_at, duration_s, tournament_id, tournament_name, match_count) in metas {
        let (team1, team2) = rosters.remove(&id).unwrap_or_default();
        let (lineup_team1, lineup_team2) = lineups.remove(&id).unwrap_or_default();
        out.push(Session {
            id, started_at, duration_s, team1, team2,
            positions: roster_pos.remove(&id).unwrap_or_default(),
            lineup_team1, lineup_team2,
            lineup_positions: lineup_pos.remove(&id).unwrap_or_default(),
            match_count, tournament_id, tournament_name,
        });
    }
    Ok((out, total))
}

/// Team 1 and team 2 players per session from `session_players` or
/// `session_lineup` (both have session_id, player_id, team), each side
/// ordered by player id like `db::get_session_teams` and `lineup::get_lineup`.
fn sides_by_session(
    conn: &rusqlite::Connection,
    table: &str,
    ids: &[i64],
) -> Result<std::collections::HashMap<i64, Sides>> {
    let mut out: std::collections::HashMap<i64, Sides> = std::collections::HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    // Integer ids only, so inlining them is safe.
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT t.session_id, t.team, p.id, p.name FROM {table} t
         JOIN players p ON p.id = t.player_id
         WHERE t.session_id IN ({list})
         ORDER BY t.session_id, p.id"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, Player { id: r.get(2)?, name: r.get(3)? }))
    })?;
    for row in rows {
        let (sid, team, player) = row?;
        let entry = out.entry(sid).or_default();
        match team {
            1 => entry.0.push(player),
            2 => entry.1.push(player),
            _ => {}
        }
    }
    Ok(out)
}
