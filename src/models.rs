use crate::db;
use rusqlite::{params, types::Value, OptionalExtension, Result};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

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
    /// Current lineup (who is on which side right now).
    pub lineup_team1: Vec<Player>,
    pub lineup_team2: Vec<Player>,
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
    /// API key that entered the match (None for legacy matches).
    pub entered_by_id: Option<i64>,
    pub entered_by_name: Option<String>,
}

/// Get or create a player by name. The name is trimmed; lookup is
/// case-insensitive (full Unicode) and ignores surrounding whitespace on both
/// sides. New players are stored trimmed; existing ones keep their stored name.
pub fn get_or_create_player(conn: &rusqlite::Connection, name: &str) -> Result<Player> {
    if let Some(p) = find_player_by_name(conn, name)? {
        return Ok(p);
    }
    let name = name.trim();
    conn.execute("INSERT INTO players (name) VALUES (?1)", [name])?;
    let id = conn.last_insert_rowid();
    Ok(Player { id, name: name.to_string() })
}

/// Find a player by name: trimmed, case-insensitive with full Unicode
/// lowercasing (SQLite's `lower()` is ASCII-only, so compare in Rust).
pub fn find_player_by_name(conn: &rusqlite::Connection, name: &str) -> Result<Option<Player>> {
    let key = name.trim().to_lowercase();
    let mut stmt = conn.prepare("SELECT id, name FROM players ORDER BY id")?;
    let rows = stmt.query_map([], |row| Ok(Player { id: row.get(0)?, name: row.get(1)? }))?;
    for row in rows {
        let p = row?;
        if p.name.trim().to_lowercase() == key {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

pub fn get_player(conn: &rusqlite::Connection, id: i64) -> Result<Option<Player>> {
    use rusqlite::OptionalExtension;
    conn.query_row("SELECT id, name FROM players WHERE id = ?1", [id], |r| {
        Ok(Player { id: r.get(0)?, name: r.get(1)? })
    })
    .optional()
}

/// Outcome of [`rename_player`].
#[derive(Debug, PartialEq, Eq)]
pub enum RenamePlayer {
    Renamed(Player),
    NotFound,
    /// Another player already has this name (case-insensitive).
    NameTaken(Player),
}

/// Rename a player. The name is trimmed; a change of case only (or of the
/// same player's own name) is allowed, a clash with another player is not.
pub fn rename_player(conn: &rusqlite::Connection, id: i64, name: &str) -> Result<RenamePlayer> {
    if get_player(conn, id)?.is_none() {
        return Ok(RenamePlayer::NotFound);
    }
    if let Some(other) = find_player_by_name(conn, name)?
        && other.id != id
    {
        return Ok(RenamePlayer::NameTaken(other));
    }
    let name = name.trim();
    conn.execute("UPDATE players SET name = ?1 WHERE id = ?2", params![name, id])?;
    Ok(RenamePlayer::Renamed(Player { id, name: name.to_string() }))
}

/// Why [`merge_players`] refused.
#[derive(Debug, PartialEq, Eq)]
pub enum MergeRefused {
    SamePlayer,
    NotFound(i64),
    /// Both players played in these matches, so one would be on the
    /// match twice (or on both sides).
    PlayedTogether(Vec<i64>),
    /// Both are members of teams in this event (competition id).
    InSameEvent(i64),
}

/// Merge player `from` into player `into`: every match, session roster and
/// lineup entry and API key link of `from` moves to `into`, then `from` is
/// deleted. Opens no transaction and does not re-rate: run it inside
/// `write_and_rerate`. Refuses when both played in the same match.
pub fn merge_players(
    conn: &rusqlite::Connection,
    from: i64,
    into: i64,
) -> Result<std::result::Result<Player, MergeRefused>> {
    if from == into {
        return Ok(Err(MergeRefused::SamePlayer));
    }
    if get_player(conn, from)?.is_none() {
        return Ok(Err(MergeRefused::NotFound(from)));
    }
    let Some(target) = get_player(conn, into)? else {
        return Ok(Err(MergeRefused::NotFound(into)));
    };
    let shared: Vec<i64> = conn
        .prepare(
            "SELECT a.match_id FROM match_players a
             JOIN match_players b ON b.match_id = a.match_id
             WHERE a.player_id = ?1 AND b.player_id = ?2 ORDER BY a.match_id",
        )?
        .query_map(params![from, into], |r| r.get(0))?
        .collect::<Result<_>>()?;
    if !shared.is_empty() {
        return Ok(Err(MergeRefused::PlayedTogether(shared)));
    }
    let same_event: Option<i64> = conn
        .query_row(
            "SELECT t1.competition_id FROM event_team_members m1
             JOIN event_teams t1 ON t1.id = m1.team_id
             JOIN event_teams t2 ON t2.competition_id = t1.competition_id
             JOIN event_team_members m2 ON m2.team_id = t2.id
             WHERE m1.player_id = ?1 AND m2.player_id = ?2 ORDER BY t1.competition_id LIMIT 1",
            params![from, into],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(event) = same_event {
        return Ok(Err(MergeRefused::InSameEvent(event)));
    }
    // Ratings are rebuilt by the caller's re-rate.
    conn.execute("UPDATE event_team_members SET player_id = ?2 WHERE player_id = ?1", params![from, into])?;
    conn.execute("DELETE FROM match_ratings WHERE player_id = ?1", [from])?;
    conn.execute("UPDATE match_players SET player_id = ?2 WHERE player_id = ?1", params![from, into])?;
    // Where both are in a session's roster or lineup, `into` keeps its place.
    for table in ["session_players", "session_lineup"] {
        conn.execute(
            &format!(
                "DELETE FROM {table} WHERE player_id = ?1 AND session_id IN
                 (SELECT session_id FROM {table} WHERE player_id = ?2)"
            ),
            params![from, into],
        )?;
        conn.execute(&format!("UPDATE {table} SET player_id = ?2 WHERE player_id = ?1"), params![from, into])?;
    }
    conn.execute("UPDATE api_keys SET player_id = ?2 WHERE player_id = ?1", params![from, into])?;
    conn.execute(
        "UPDATE players SET position = COALESCE(position, (SELECT position FROM players WHERE id = ?1)) WHERE id = ?2",
        params![from, into],
    )?;
    conn.execute("DELETE FROM players WHERE id = ?1", [from])?;
    Ok(Ok(target))
}

/// Wins and losses of every pair of registered players that played as one
/// side of exactly two, keyed by (smaller id, larger id). Matches without a
/// winner (draws) and matches with other side sizes are ignored.
pub fn pair_records(
    conn: &rusqlite::Connection,
) -> Result<std::collections::HashMap<(i64, i64), crate::balance::PairRecord>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.winner, mp.team, mp.player_id
         FROM matches m JOIN match_players mp ON mp.match_id = m.id
         WHERE m.winner IN (1, 2)",
    )?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?))
        })?
        .collect::<Result<Vec<_>>>()?;
    // (match, side) -> (won, players)
    let mut sides: std::collections::HashMap<(i64, i64), (bool, Vec<i64>)> = Default::default();
    for (match_id, winner, team, player) in rows {
        sides.entry((match_id, team)).or_insert((winner == team, Vec::new())).1.push(player);
    }
    let mut out: std::collections::HashMap<(i64, i64), crate::balance::PairRecord> = Default::default();
    for (won, players) in sides.into_values() {
        if let [a, b] = players[..] {
            let rec = out
                .entry((a.min(b), a.max(b)))
                .or_insert(crate::balance::PairRecord { wins: 0, losses: 0 });
            if won {
                rec.wins += 1;
            } else {
                rec.losses += 1;
            }
        }
    }
    Ok(out)
}

/// Preferred positions of the players who have set one.
pub fn player_positions(
    conn: &rusqlite::Connection,
) -> Result<std::collections::HashMap<i64, crate::position::Position>> {
    let mut stmt = conn.prepare("SELECT id, position FROM players WHERE position IS NOT NULL")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(id, s)| crate::position::Position::parse(&s).map(|p| (id, p)))
        .collect())
}

/// Set (or clear, with `None`) a player's preferred position. `false` when
/// there is no such player.
pub fn set_player_position(
    conn: &rusqlite::Connection,
    id: i64,
    pos: Option<crate::position::Position>,
) -> Result<bool> {
    let n = conn.execute(
        "UPDATE players SET position = ?2 WHERE id = ?1",
        params![id, pos.map(|p| p.as_str())],
    )?;
    Ok(n > 0)
}

pub fn list_players(conn: &rusqlite::Connection) -> Result<Vec<Player>> {
    let mut stmt = conn.prepare("SELECT id, name FROM players ORDER BY name")?;
    let rows = stmt.query_map([], |row| {
        Ok(Player { id: row.get(0)?, name: row.get(1)? })
    })?;
    rows.collect()
}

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
            "INSERT OR IGNORE INTO session_players (session_id, player_id, team) VALUES (?1, ?2, 1)",
            (session_id, p.id),
        )?;
    }
    for name in team2 {
        let p = get_or_create_player(&tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO session_players (session_id, player_id, team) VALUES (?1, ?2, 2)",
            (session_id, p.id),
        )?;
    }
    // The current lineup starts out as the starting teams.
    crate::lineup::set_lineup(&tx, session_id, team1, team2)?;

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

/// Insert a match into a session.
/// 
/// If `team1` or `team2` is empty, that side comes from the session's current
/// lineup (`lineup::get_lineup`). The match's resolved teams then become the
/// current lineup, so the next blank match continues with them.
///
/// Does not open its own transaction: the caller runs this inside one (together
/// with the Elo recalculation) so the match and its ratings commit atomically.
pub fn insert_match(
    tx: &rusqlite::Connection,
    session_id: i64,
    team1: &[String],
    team2: &[String],
    team1_score: Option<i64>,
    team2_score: Option<i64>,
    winner: Option<i64>,
) -> Result<i64> {
    let lineup = crate::lineup::get_lineup(tx, session_id)?;
    // The handler checks this first and answers 400; this is the backstop.
    let (resolved_team1, resolved_team2) = crate::lineup::resolve_teams(&lineup, team1, team2)
        .ok_or_else(|| rusqlite::Error::InvalidParameterName("a team would have no players".into()))?;

    tx.execute(
        "INSERT INTO matches (session_id, team1_score, team2_score, winner) VALUES (?1, ?2, ?3, ?4)",
        (session_id, team1_score, team2_score, winner),
    )?;
    let match_id = tx.last_insert_rowid();

    // Insert match players for team1
    for name in &resolved_team1 {
        let p = get_or_create_player(tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO match_players (match_id, player_id, team) VALUES (?1, ?2, 1)",
            (match_id, p.id),
        )?;
    }

    // Insert match players for team2
    for name in &resolved_team2 {
        let p = get_or_create_player(tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO match_players (match_id, player_id, team) VALUES (?1, ?2, 2)",
            (match_id, p.id),
        )?;
    }

    crate::lineup::set_lineup(tx, session_id, &resolved_team1, &resolved_team2)?;

    Ok(match_id)
}

/// Returns the session a match belongs to, or `None` if the match doesn't exist.
pub fn match_session_id(conn: &rusqlite::Connection, match_id: i64) -> Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    conn.query_row("SELECT session_id FROM matches WHERE id = ?1", [match_id], |r| r.get(0))
        .optional()
}

/// Record who entered a match and when; `reviewed` also stamps `reviewed_at`.
pub fn set_match_entry(conn: &rusqlite::Connection, match_id: i64, entered_by: i64, reviewed: bool) -> Result<()> {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    conn.execute(
        "UPDATE matches SET entered_by = ?1, entered_at = ?2, reviewed_at = CASE WHEN ?3 THEN ?2 END WHERE id = ?4",
        rusqlite::params![entered_by, now, reviewed, match_id],
    )?;
    Ok(())
}

/// The api key id that entered a match (None for legacy matches or unknown ids).
pub fn match_entered_by(conn: &rusqlite::Connection, match_id: i64) -> Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    Ok(conn
        .query_row("SELECT entered_by FROM matches WHERE id = ?1", [match_id], |r| r.get(0))
        .optional()?
        .flatten())
}

/// Mark a match as needing review again (an edit by a non-admin).
pub fn clear_match_review(conn: &rusqlite::Connection, match_id: i64) -> Result<()> {
    conn.execute("UPDATE matches SET reviewed_at = NULL WHERE id = ?1", [match_id])?;
    Ok(())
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
    Ok(Some(Session { id, started_at, duration_s, team1, team2, lineup_team1, lineup_team2, match_count, tournament_id, tournament_name }))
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
    let mut out = Vec::new();
    for (id, started_at, duration_s, tournament_id, tournament_name, match_count) in metas {
        let (team1, team2) = rosters.remove(&id).unwrap_or_default();
        let (lineup_team1, lineup_team2) = lineups.remove(&id).unwrap_or_default();
        out.push(Session { id, started_at, duration_s, team1, team2, lineup_team1, lineup_team2, match_count, tournament_id, tournament_name });
    }
    Ok((out, total))
}

/// Team 1 and team 2 players, by session or match id.
pub type Sides = (Vec<Player>, Vec<Player>);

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

/// Team 1 and team 2 players of each listed match in one query, each side
/// in entry order.
pub fn match_sides(
    conn: &rusqlite::Connection,
    match_ids: &[i64],
) -> Result<std::collections::HashMap<i64, Sides>> {
    let mut out: std::collections::HashMap<i64, Sides> = std::collections::HashMap::new();
    if match_ids.is_empty() {
        return Ok(out);
    }
    // Integer ids only, so inlining them is safe.
    let list = match_ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT mp.match_id, mp.team, p.id, p.name FROM match_players mp
         JOIN players p ON p.id = mp.player_id
         WHERE mp.match_id IN ({list}) ORDER BY mp.match_id, mp.rowid"
    ))?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, Player { id: r.get(2)?, name: r.get(3)? }))
    })?;
    for row in rows {
        let (mid, team, player) = row?;
        let entry = out.entry(mid).or_default();
        match team {
            1 => entry.0.push(player),
            2 => entry.1.push(player),
            _ => {}
        }
    }
    Ok(out)
}

pub fn get_matches_for_session(conn: &rusqlite::Connection, session_id: i64) -> Result<Vec<Match>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.session_id, m.team1_score, m.team2_score, m.winner, m.entered_by, k.name
         FROM matches m LEFT JOIN api_keys k ON k.id = m.entered_by
         WHERE m.session_id = ?1 ORDER BY m.id",
    )?;
    let rows = stmt.query_map([session_id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, Option<i64>>(2)?,
            row.get::<_, Option<i64>>(3)?,
            row.get::<_, Option<i64>>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, Option<String>>(6)?,
        ))
    })?.collect::<Result<Vec<_>>>()?;

    let mut sides = match_sides(conn, &rows.iter().map(|r| r.0).collect::<Vec<_>>())?;

    let mut out = Vec::new();
    for (id, session_id, t1, t2, w, entered_by_id, entered_by_name) in rows {
        let (team1, team2) = sides.remove(&id).unwrap_or_default();
        out.push(Match { id, session_id, team1_score: t1, team2_score: t2, winner: w, team1, team2, entered_by_id, entered_by_name });
    }
    Ok(out)
}

/// Delete a match and all related data (match_players, match_ratings).
/// Returns the number of affected rows.
pub fn delete_match(conn: &rusqlite::Connection, match_id: i64) -> Result<usize> {
    // Delete match_ratings first (foreign key dependency)
    let ratings_deleted = conn.execute(
        "DELETE FROM match_ratings WHERE match_id = ?1",
        [match_id],
    )?;
    
    // Delete match_players (foreign key dependency)
    let players_deleted = conn.execute(
        "DELETE FROM match_players WHERE match_id = ?1",
        [match_id],
    )?;
    
    // Finally delete the match itself
    let match_deleted = conn.execute(
        "DELETE FROM matches WHERE id = ?1",
        [match_id],
    )?;
    
    Ok(ratings_deleted + players_deleted + match_deleted)
}

/// Update a match's team compositions, scores, and winner.
/// Returns Ok(1) if the match was found and updated, Ok(0) if not found.
pub fn update_match(
    conn: &rusqlite::Connection,
    match_id: i64,
    team1_score: Option<i64>,
    team2_score: Option<i64>,
    winner: Option<i64>,
) -> Result<usize> {
    conn.execute(
        "UPDATE matches SET team1_score = ?1, team2_score = ?2, winner = ?3 WHERE id = ?4",
        (team1_score, team2_score, winner, match_id),
    )
}

/// Replace a match's teams. An empty side is left unchanged.
///
/// Rows for every player being placed are cleared first, whichever side they
/// were on, so moving a player across sides can't hit the
/// (match_id, player_id) primary key.
pub fn replace_match_teams(
    conn: &rusqlite::Connection,
    match_id: i64,
    team1: &[String],
    team2: &[String],
) -> Result<()> {
    let mut placed = Vec::new();
    for (team, names) in [(1i64, team1), (2, team2)] {
        if names.is_empty() {
            continue;
        }
        conn.execute(
            "DELETE FROM match_players WHERE match_id = ?1 AND team = ?2",
            (match_id, team),
        )?;
        for name in names {
            let p = get_or_create_player(conn, name)?;
            conn.execute(
                "DELETE FROM match_players WHERE match_id = ?1 AND player_id = ?2",
                (match_id, p.id),
            )?;
            placed.push((p.id, team));
        }
    }
    for (player_id, team) in placed {
        conn.execute(
            "INSERT INTO match_players (match_id, player_id, team) VALUES (?1, ?2, ?3)",
            (match_id, player_id, team),
        )?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct PlayerStat {
    pub player: Player,
    pub sessions: i64,
    pub total_s: i64,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub score_for: i64,
    pub score_against: i64,
}

/// Resolve a date-range filter string into (from, to) SQL timestamps.
/// Supported forms:
///   - "" / "all"            -> no filter
///   - "this-month"          -> start of current month .. now
///   - "this-year"           -> start of current year .. now
///   - "past-30" / "past-7"  -> N days ago .. now
///   - "2026-01-01..2026-03-31"  explicit range, both days included
///   - "2026-01-01.."        -> from date .. now
///   - "..2026-03-31"        -> everything up to and including that day
///
/// Anything else is an error (the message names the accepted forms).
pub fn resolve_range(spec: &str) -> std::result::Result<Option<(String, String)>, String> {
    use chrono::{Datelike, Duration, Local, NaiveDate};
    const FMT: &str = "%Y-%m-%d %H:%M:%S";
    let now = Local::now();
    let end = now.format(FMT).to_string();
    let s = spec.trim().to_lowercase();
    let invalid = || {
        format!(
            "Invalid range '{spec}': use all, this-month, this-year, past-N \
             or YYYY-MM-DD..YYYY-MM-DD (either side may be empty)"
        )
    };
    if s.is_empty() || s == "all" {
        return Ok(None);
    }
    if s == "this-month" {
        let start = now.with_day(1).unwrap().date_naive().and_hms_opt(0, 0, 0).unwrap();
        return Ok(Some((start.format(FMT).to_string(), end)));
    }
    if s == "this-year" {
        let start = NaiveDate::from_ymd_opt(now.year(), 1, 1).unwrap().and_hms_opt(0, 0, 0).unwrap();
        return Ok(Some((start.format(FMT).to_string(), end)));
    }
    if let Some(days) = s.strip_prefix("past-") {
        let n: i64 = days.parse().ok().filter(|n| (0..=100_000).contains(n)).ok_or_else(invalid)?;
        let start = (now - Duration::days(n)).format(FMT).to_string();
        return Ok(Some((start, end)));
    }
    if let Some((from, to)) = s.split_once("..") {
        let day = |d: &str| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").map_err(|_| invalid());
        let (from, to) = (from.trim(), to.trim());
        if from.is_empty() && to.is_empty() {
            return Err(invalid());
        }
        let from = if from.is_empty() { "0000-01-01 00:00:00".to_string() } else { format!("{} 00:00:00", day(from)?) };
        // Stored timestamps carry a time of day: include the whole last day.
        let to = if to.is_empty() { end } else { format!("{} 23:59:59", day(to)?) };
        if from > to {
            return Err(format!("Invalid range '{spec}': the start is after the end"));
        }
        return Ok(Some((from, to)));
    }
    Err(invalid())
}

/// Build a `PlayerStat` per player that combines play time with match win/loss/draw
/// records, optionally filtered by a date range on session start.
///
/// Win/loss logic: a match has `winner` 1 or 2 (the winning team). A player on the
/// winning team gets a win; on the losing team a loss; if `winner` is NULL the match
/// is counted as a draw for everyone who played it.
pub fn player_full_stats(
    conn: &rusqlite::Connection,
    range: Option<(String, String)>,
    name: Option<&str>,
    scope: Option<&crate::competitions::Scope>,
) -> Result<Vec<PlayerStat>> {
    // Resolve the name filter in Rust (Unicode-aware); unknown name -> empty.
    let name_id = match name {
        Some(n) => match find_player_by_name(conn, n)? {
            Some(p) => Some(p.id),
            None => return Ok(Vec::new()),
        },
        None => None,
    };
    // NOTE: The session join (players -> session_players -> sessions) and the
    // match join (players -> match_players -> matches) are TWO INDEPENDENT
    // one-to-many relationships. Combining them in a single GROUP BY produces
    // a Cartesian product: every session row is duplicated once per match the
    // player took part in. That silently multiplies SUM(s.duration_s) and the
    // win/loss SUMs (COUNT(DISTINCT ...) survives, but plain SUMs do not).
    //
    // To avoid the fan-out, we compute the session-based aggregates and the
    // match-based aggregates in SEPARATE CTEs (each with its own GROUP BY) and
    // join the per-player results together afterwards.
    let has_range = range.is_some();

    // Date range constrains the session (for play time) and the match's parent
    // session (for records). Both are applied inside their own CTE.
    let mut s_range = if has_range {
        "AND s.started_at BETWEEN ?1 AND ?2".to_string()
    } else {
        String::new()
    };
    let mut m_range = if has_range {
        "AND m.session_id IN (SELECT id FROM sessions WHERE started_at BETWEEN ?1 AND ?2)".to_string()
    } else {
        String::new()
    };
    // A competition scope narrows both CTEs to its sessions (on top of any range).
    if let Some(sc) = scope {
        s_range.push_str(&format!(" AND s.id IN {}", sc.sql_ids()));
        m_range.push_str(&format!(" AND m.session_id IN {}", sc.sql_ids()));
    }

    // Keep the name filter parameter index stable regardless of whether the
    // range parameters (?1, ?2) are present.
    let name_idx = if has_range { 3 } else { 1 };
    let name_sql = if name_id.is_some() {
        format!("AND p.id = ?{name_idx}")
    } else {
        String::new()
    };

    let sql = format!(
        "WITH pss AS (\n\
           SELECT p.id AS pid,\n\
                  COUNT(DISTINCT s.id) AS sessions,\n\
                  COALESCE(SUM(s.duration_s), 0) AS total_s\n\
           FROM players p\n\
           LEFT JOIN session_players sp ON sp.player_id = p.id\n\
           LEFT JOIN sessions s ON s.id = sp.session_id\n\
                {s_range}\n\
           GROUP BY p.id\n\
         ),\n\
         pms AS (\n\
           SELECT p.id AS pid,\n\
                  COUNT(DISTINCT m.id) AS matches,\n\
                  SUM(CASE WHEN m.winner = mp.team THEN 1 ELSE 0 END) AS wins,\n\
                  SUM(CASE WHEN m.winner IS NOT NULL AND m.winner <> mp.team THEN 1 ELSE 0 END) AS losses,\n\
                  -- m.id IS NULL when the LEFT JOIN found no (in-range) match: not a draw.\n\
                  SUM(CASE WHEN m.id IS NOT NULL AND m.winner IS NULL THEN 1 ELSE 0 END) AS draws,\n\
                  COALESCE(SUM(CASE WHEN mp.team = 1 THEN m.team1_score ELSE m.team2_score END), 0) AS score_for,\n\
                  COALESCE(SUM(CASE WHEN mp.team = 1 THEN m.team2_score ELSE m.team1_score END), 0) AS score_against\n\
           FROM players p\n\
           LEFT JOIN match_players mp ON mp.player_id = p.id\n\
           LEFT JOIN matches m ON m.id = mp.match_id\n\
                {m_range}\n\
           GROUP BY p.id\n\
         )\n\
         SELECT p.id, p.name,\n\
                COALESCE(pss.sessions, 0) AS sessions,\n\
                COALESCE(pss.total_s, 0) AS total_s,\n\
                COALESCE(pms.matches, 0) AS matches,\n\
                COALESCE(pms.wins, 0) AS wins,\n\
                COALESCE(pms.losses, 0) AS losses,\n\
                COALESCE(pms.draws, 0) AS draws,\n\
                COALESCE(pms.score_for, 0) AS score_for,\n\
                COALESCE(pms.score_against, 0) AS score_against\n\
         FROM players p\n\
         LEFT JOIN pss ON pss.pid = p.id\n\
         LEFT JOIN pms ON pms.pid = p.id\n\
         WHERE (COALESCE(pss.sessions, 0) > 0 OR COALESCE(pss.total_s, 0) > 0 OR COALESCE(pms.matches, 0) > 0)\n\
           {name_sql}\n\
         ORDER BY wins DESC, (wins * 1.0 / NULLIF(wins + losses, 0)) DESC, total_s DESC, p.name"
    );

    let mut stmt = conn.prepare(&sql)?;
    let mut params: Vec<rusqlite::types::Value> = Vec::new();
    if let Some((f, t)) = &range {
        params.push(f.clone().into());
        params.push(t.clone().into());
    }
    if let Some(id) = name_id {
        params.push(id.into());
    }
    let rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
        Ok(PlayerStat {
            player: Player { id: row.get(0)?, name: row.get(1)? },
            sessions: row.get(2)?,
            total_s: row.get(3)?,
            matches: row.get(4)?,
            wins: row.get(5)?,
            losses: row.get(6)?,
            draws: row.get(7)?,
            score_for: row.get(8)?,
            score_against: row.get(9)?,
        })
    })?;
    rows.collect()
}

/// Overall aggregate metrics (ignoring the per-player breakdown).
pub struct GlobalStats {
    pub sessions: i64,
    pub matches: i64,
    pub total_play_s: i64,
    pub avg_session_s: f64,
    pub avg_match_s: f64,
    pub longest_session_s: i64,
    pub players: i64,
}

pub fn global_stats(
    conn: &rusqlite::Connection,
    range: Option<(String, String)>,
    scope: Option<&crate::competitions::Scope>,
) -> Result<GlobalStats> {
    let mut sql = String::from(
        "SELECT COUNT(DISTINCT s.id) AS sessions,\n\
         (SELECT COUNT(*) FROM matches m2\n",
    );
    let mut params: Vec<rusqlite::types::Value> = Vec::new();
    let mut range_filter = if range.is_some() {
        "WHERE m2.session_id IN (SELECT id FROM sessions WHERE started_at BETWEEN ?1 AND ?2)".to_string()
    } else {
        String::new()
    };
    // Scoped: matches and sessions limited to the competition, and "players"
    // counts who actually played in it rather than everyone ever registered.
    let players_sql = match scope {
        None => "(SELECT COUNT(*) FROM players)".to_string(),
        Some(sc) => {
            let ids = sc.sql_ids();
            range_filter = if range_filter.is_empty() {
                format!("WHERE m2.session_id IN {ids}")
            } else {
                format!("{range_filter} AND m2.session_id IN {ids}")
            };
            format!(
                "(SELECT COUNT(DISTINCT mp.player_id) FROM match_players mp \
                  JOIN matches m3 ON m3.id = mp.match_id WHERE m3.session_id IN {ids})"
            )
        }
    };
    sql.push_str(&format!(
        "  {range_filter}) AS matches,\n\
         COALESCE(SUM(s.duration_s), 0) AS total_play_s,\n\
         COALESCE(AVG(s.duration_s), 0) AS avg_session_s,\n\
         COALESCE(MAX(s.duration_s), 0) AS longest_session_s,\n\
         {players_sql} AS players\n\
         FROM sessions s"
    ));
    if let Some((from, to)) = &range {
        sql.push_str("\nWHERE s.started_at BETWEEN ?1 AND ?2");
        params.push(from.clone().into());
        params.push(to.clone().into());
    }
    if let Some(sc) = scope {
        let joiner = if range.is_some() { "AND" } else { "WHERE" };
        sql.push_str(&format!("\n{joiner} s.id IN {}", sc.sql_ids()));
    }

    let mut stmt = conn.prepare(&sql)?;
    let mut row = stmt.query_row(rusqlite::params_from_iter(params), |r| {
        Ok(GlobalStats {
            sessions: r.get(0)?,
            matches: r.get(1)?,
            total_play_s: r.get(2)?,
            avg_session_s: r.get(3)?,
            avg_match_s: 0.0,
            longest_session_s: r.get(4)?,
            players: r.get(5)?,
        })
    })?;
    // Average match length is derived from total play time divided by the
    // number of matches (individual matches don't store their own duration).
    row.avg_match_s = if row.matches > 0 {
        row.total_play_s as f64 / row.matches as f64
    } else {
        0.0
    };
    Ok(row)
}

/// Team leaderboard entry.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TeamStat {
    pub team_id: i64,
    pub team_name: String,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: f64,
    pub total_score_for: i64,
    pub total_score_against: i64,
    pub score_diff: i64,
    pub elo_rating: f64,
}

/// Compute team statistics for all team pairings in a session or globally.
///
/// A team is the set of players who played a match together on one side
/// (order doesn't matter). All filters combine:
/// - `session_id`: only that session's matches;
/// - `filter_player_name`: only teams containing this player (unknown → empty);
/// - `scope`: only that competition's matches, and each team's Elo is the
///   average of its players' competition Elo (otherwise current global Elo);
/// - `range`: only matches whose session started within `(from, to)`.
///
/// Win % is wins ÷ (wins + losses), like the player leaderboard; draws
/// don't count either way.
pub fn team_stats(
    conn: &rusqlite::Connection,
    session_id: Option<i64>,
    filter_player_name: Option<&str>,
    scope: Option<&crate::competitions::Scope>,
    range: Option<&(String, String)>,
) -> Result<Vec<TeamStat>> {
    use rusqlite::types::Value;
    let mut filters: Vec<String> = Vec::new();
    let mut params: Vec<Value> = Vec::new();
    if let Some(sid) = session_id {
        filters.push("m.session_id = ?".into());
        params.push(Value::Integer(sid));
    }
    if let Some(sc) = scope {
        filters.push(format!("m.session_id IN {}", sc.sql_ids()));
    }
    if let Some((from, to)) = range {
        filters.push("m.session_id IN (SELECT id FROM sessions WHERE started_at BETWEEN ? AND ?)".into());
        params.push(Value::Text(from.clone()));
        params.push(Value::Text(to.clone()));
    }
    let where_sql = if filters.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", filters.join(" AND "))
    };
    let having_sql = match filter_player_name {
        Some(name) => {
            let Some(p) = find_player_by_name(conn, name)? else { return Ok(Vec::new()) };
            params.push(Value::Integer(p.id));
            "HAVING INSTR(',' || team_players || ',', ',' || CAST(? AS TEXT) || ',') > 0"
        }
        None => "",
    };

    let sql = format!(r#"WITH match_team_players AS (
          SELECT
            m.id AS match_id,
            mp.team,
            -- Sorted player ids, so (1,2) and (2,1) are the same team.
            (
              SELECT GROUP_CONCAT(player_id, ',')
              FROM (
                SELECT mp2.player_id
                FROM match_players mp2
                WHERE mp2.match_id = m.id AND mp2.team = mp.team
                ORDER BY mp2.player_id
              )
            ) AS team_players
          FROM matches m
          JOIN match_players mp ON m.id = mp.match_id
          {where_sql}
          GROUP BY m.id, mp.team
        ),
        team_match_stats AS (
          SELECT
            mtp.team_players,
            COUNT(DISTINCT m.id) AS matches,
            SUM(CASE WHEN m.winner = mtp.team THEN 1 ELSE 0 END) AS wins,
            SUM(CASE WHEN m.winner IS NOT NULL AND m.winner <> mtp.team THEN 1 ELSE 0 END) AS losses,
            SUM(CASE WHEN m.winner IS NULL THEN 1 ELSE 0 END) AS draws,
            COALESCE(SUM(CASE WHEN mtp.team = 1 THEN m.team1_score ELSE m.team2_score END), 0) AS score_for,
            COALESCE(SUM(CASE WHEN mtp.team = 1 THEN m.team2_score ELSE m.team1_score END), 0) AS score_against
          FROM matches m
          JOIN match_team_players mtp ON m.id = mtp.match_id
          GROUP BY mtp.team_players
          {having_sql}
        )
        SELECT
          row_number() OVER (ORDER BY wins DESC) AS team_id,
          team_players,
          matches,
          wins,
          losses,
          draws,
          CASE WHEN (wins + losses) > 0
            THEN CAST(wins AS FLOAT) / (wins + losses)
            ELSE 0.0 END AS win_pct,
          score_for,
          score_against,
          score_for - score_against AS score_diff
        FROM team_match_stats
        ORDER BY win_pct DESC, score_diff DESC"#);

    // Names and current ratings, loaded once instead of per team member.
    let names: std::collections::HashMap<i64, String> = list_players(conn)?
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect();
    let ratings: std::collections::HashMap<i64, f64> = match scope {
        Some(sc) => sc.ratings.clone(),
        None => crate::elo::get_elo_ratings(conn)?
            .into_iter()
            .map(|r| (r.player.id, r.rating))
            .collect(),
    };

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(params), |row| {
        Ok(TeamStat {
            team_id: row.get(0)?,
            team_name: row.get(1)?, // the id list for now; names below
            matches: row.get(2)?,
            wins: row.get(3)?,
            losses: row.get(4)?,
            draws: row.get(5)?,
            win_pct: row.get(6)?,
            total_score_for: row.get(7)?,
            total_score_against: row.get(8)?,
            score_diff: row.get(9)?,
            elo_rating: crate::elo::INITIAL_RATING,
        })
    })?;

    let mut result = Vec::new();
    for row in rows {
        let mut stat = row?;
        let player_ids: Vec<i64> = stat
            .team_name
            .split(',')
            .filter_map(|s| s.parse::<i64>().ok())
            .collect();
        stat.team_name = player_ids
            .iter()
            .map(|pid| names.get(pid).map(String::as_str).unwrap_or("?"))
            .collect::<Vec<_>>()
            .join(" + ");
        if !player_ids.is_empty() {
            let sum: f64 = player_ids
                .iter()
                .map(|pid| ratings.get(pid).copied().unwrap_or(crate::elo::INITIAL_RATING))
                .sum();
            stat.elo_rating = sum / player_ids.len() as f64;
        }
        result.push(stat);
    }
    Ok(result)
}

/// Daily statistics for a single player
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerDailyStats {
    pub player: Player,
    pub sessions: i64,
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub time_s: i64,
    pub elo_delta: f64,
}

/// Daily statistics for a single team (player pairing)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamDailyStats {
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
}

/// Daily summary of all sessions, matches, and player/team statistics for a single day
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DailySummary {
    pub date: String,
    pub session_count: i64,
    pub match_count: i64,
    pub total_duration_s: i64,
    pub player_stats: std::collections::BTreeMap<String, PlayerDailyStats>,
    pub team_stats: std::collections::BTreeMap<String, TeamDailyStats>,
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use crate::competitions::{self, Kind, Scope};
    use crate::elo::INITIAL_RATING;
    use rusqlite::Connection;

    const NOW: &str = "2026-11-30 12:00:00";
    // One 10-9 win between equal 1200 players: +/- K/2 = 6.
    const ONE_GOAL_WIN: f64 = 6.0;

    struct Fixture { s1: i64, s2: i64, t: i64 }

    /// S1 @ 2026-01-01, S2 @ 2026-06-01, tournament T tags the S2 session.
    /// Alice beats Bob 10-9 in S1; Bob beats Alice 10-9 in S2.
    fn seed(conn: &mut Connection) -> Fixture {
        let s1 = competitions::create(conn, Kind::Season, "S1", "2026-01-01").unwrap();
        let s2 = competitions::create(conn, Kind::Season, "S2", "2026-06-01").unwrap();
        let t = competitions::create(conn, Kind::Tournament, "Cup", "2026-07-01").unwrap();
        let a = vec!["Alice".to_string()];
        let b = vec!["Bob".to_string()];
        let sess1 = insert_session(conn, "2026-03-01 18:00:00", Some(600), &a, &b, None).unwrap();
        let sess2 = insert_session(conn, "2026-07-01 18:00:00", Some(900), &a, &b, Some(t)).unwrap();
        let tx = conn.transaction().unwrap();
        insert_match(&tx, sess1, &[], &[], Some(10), Some(9), Some(1)).unwrap();
        insert_match(&tx, sess2, &[], &[], Some(9), Some(10), Some(2)).unwrap();
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
        Fixture { s1, s2, t }
    }

    fn scope(conn: &Connection, id: i64) -> Scope {
        competitions::load_scope(conn, id, NOW).unwrap().unwrap()
    }

    fn record(stats: &[PlayerStat], name: &str) -> (i64, i64, i64) {
        let s = stats.iter().find(|s| s.player.name == name).unwrap();
        (s.matches, s.wins, s.losses)
    }

    #[test]
    fn scoped_player_stats() {
        let (path, mut conn) = db::open_temp("scope_players");
        let f = seed(&mut conn);
        let s2 = player_full_stats(&conn, None, None, Some(&scope(&conn, f.s2))).unwrap();
        assert_eq!(record(&s2, "Alice"), (1, 0, 1));
        assert_eq!(record(&s2, "Bob"), (1, 1, 0));
        let t = player_full_stats(&conn, None, None, Some(&scope(&conn, f.t))).unwrap();
        assert_eq!(record(&t, "Bob"), (1, 1, 0), "tournament counts like its season");
        let all = player_full_stats(&conn, None, None, None).unwrap();
        assert_eq!(record(&all, "Alice"), (2, 1, 1), "and globally");
        // Play time is scoped too: only the S2 session (900 s).
        assert_eq!(s2.iter().find(|s| s.player.name == "Alice").unwrap().total_s, 900);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scoped_ratings_are_fresh() {
        let (path, mut conn) = db::open_temp("scope_ratings");
        let f = seed(&mut conn);
        let sc = scope(&conn, f.s2);
        let bob = conn.query_row("SELECT id FROM players WHERE name = 'Bob'", [], |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!(sc.ratings[&bob], INITIAL_RATING + ONE_GOAL_WIN);
        assert_eq!(sc.sql_ids(), format!("({})", sc.session_ids[0]));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scoped_global_stats() {
        let (path, mut conn) = db::open_temp("scope_global");
        let f = seed(&mut conn);
        let g = global_stats(&conn, None, Some(&scope(&conn, f.s1))).unwrap();
        assert_eq!((g.sessions, g.matches, g.players, g.total_play_s), (1, 1, 2, 600));
        let all = global_stats(&conn, None, None).unwrap();
        assert_eq!((all.sessions, all.matches), (2, 2));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scoped_team_stats_uses_competition_elo() {
        let (path, mut conn) = db::open_temp("scope_teams");
        let f = seed(&mut conn);
        let teams = team_stats(&conn, None, None, Some(&scope(&conn, f.s2)), None).unwrap();
        let bob = teams.iter().find(|t| t.team_name == "Bob").unwrap();
        assert_eq!((bob.matches, bob.wins), (1, 1));
        assert_eq!(bob.elo_rating, INITIAL_RATING + ONE_GOAL_WIN);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn scoped_stats_empty_competition() {
        let (path, mut conn) = db::open_temp("scope_empty");
        seed(&mut conn);
        let s3 = competitions::create(&conn, Kind::Season, "S3", "2027-01-01").unwrap();
        let sc = scope(&conn, s3);
        assert!(sc.session_ids.is_empty());
        assert_eq!(sc.sql_ids(), "()");
        let players = player_full_stats(&conn, None, None, Some(&sc)).unwrap();
        assert!(players.iter().all(|p| p.matches == 0));
        let g = global_stats(&conn, None, Some(&sc)).unwrap();
        assert_eq!((g.sessions, g.matches, g.avg_match_s), (0, 0, 0.0));
        assert!(team_stats(&conn, None, None, Some(&sc), None).unwrap().is_empty());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn load_scope_unknown_id_is_none() {
        let (path, conn) = db::open_temp("scope_unknown");
        assert!(competitions::load_scope(&conn, 999, NOW).unwrap().is_none());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod match_team_tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn names(team: &[Player]) -> Vec<String> {
        team.iter().map(|p| p.name.clone()).collect()
    }

    #[test]
    fn replace_match_teams_can_move_players_across_sides() {
        let (path, mut conn) = crate::db::open_temp("match_teams_swap");
        let sid = insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        let mid = insert_match(&conn, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap();

        replace_match_teams(&conn, mid, &s(&["A", "C"]), &s(&["B", "D"])).unwrap();

        let m = get_matches_for_session(&conn, sid).unwrap().pop().unwrap();
        assert_eq!((names(&m.team1), names(&m.team2)), (s(&["A", "C"]), s(&["B", "D"])));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn sessions_report_their_match_count() {
        let (path, mut conn) = crate::db::open_temp("session_match_count");
        let busy = insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A"]), &s(&["B"]), None).unwrap();
        let idle = insert_session(&mut conn, "2026-11-30 11:00:00", None, &s(&["A"]), &s(&["B"]), None).unwrap();
        for _ in 0..3 {
            insert_match(&conn, busy, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        }
        assert_eq!(get_session(&conn, busy).unwrap().unwrap().match_count, 3);
        let all = list_sessions(&conn).unwrap();
        let count = |id: i64| all.iter().find(|x| x.id == id).unwrap().match_count;
        assert_eq!((count(busy), count(idle)), (3, 0));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn replace_match_teams_empty_side_is_unchanged() {
        let (path, mut conn) = crate::db::open_temp("match_teams_one_side");
        let sid = insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        let mid = insert_match(&conn, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap();

        replace_match_teams(&conn, mid, &s(&["A", "E"]), &[]).unwrap();

        let m = get_matches_for_session(&conn, sid).unwrap().pop().unwrap();
        assert_eq!((names(&m.team1), names(&m.team2)), (s(&["A", "E"]), s(&["C", "D"])));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod player_name_tests {
    use super::*;

    #[test]
    fn non_ascii_capital_resolves_to_same_player() {
        let (path, conn) = crate::db::open_temp("player_unicode");
        let a = get_or_create_player(&conn, "Šimon").unwrap();
        let b = get_or_create_player(&conn, "Šimon").unwrap();
        let c = get_or_create_player(&conn, "ŠIMON").unwrap();
        let d = get_or_create_player(&conn, "šimon").unwrap();
        assert_eq!((a.id, a.id, a.id), (b.id, c.id, d.id));
        assert_eq!(d.name, "Šimon");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn names_are_trimmed_on_store() {
        let (path, conn) = crate::db::open_temp("player_trim");
        let a = get_or_create_player(&conn, " Alice ").unwrap();
        assert_eq!(a.name, "Alice");
        let b = get_or_create_player(&conn, "alice").unwrap();
        assert_eq!((b.id, b.name.as_str()), (a.id, "Alice"));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn preexisting_untrimmed_row_is_found() {
        let (path, conn) = crate::db::open_temp("player_untrimmed");
        conn.execute("INSERT INTO players (name) VALUES (' Bob')", []).unwrap();
        let id = conn.last_insert_rowid();
        let p = get_or_create_player(&conn, "bob").unwrap();
        assert_eq!((p.id, p.name.as_str()), (id, " Bob"));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod unicode_filter_tests {
    use super::*;

    fn seed(conn: &mut rusqlite::Connection) {
        let a = vec!["Šimon".to_string()];
        let b = vec!["Bob".to_string()];
        let s = insert_session(conn, "2026-03-01 18:00:00", Some(600), &a, &b, None).unwrap();
        let tx = conn.transaction().unwrap();
        insert_match(&tx, s, &[], &[], Some(10), Some(9), Some(1)).unwrap();
        tx.commit().unwrap();
    }

    #[test]
    fn stats_filters_match_non_ascii_names_case_insensitively() {
        let (path, mut conn) = db::open_temp("unicode_filter");
        seed(&mut conn);
        for q in ["šimon", "Šimon", " ŠIMON "] {
            let ps = player_full_stats(&conn, None, Some(q), None).unwrap();
            assert_eq!(ps.len(), 1, "player filter {q:?}");
            assert_eq!(ps[0].player.name, "Šimon");
            let ts = team_stats(&conn, None, Some(q), None, None).unwrap();
            assert_eq!(ts.len(), 1, "team filter {q:?}");
        }
        assert!(player_full_stats(&conn, None, Some("nobody"), None).unwrap().is_empty());
        assert!(team_stats(&conn, None, Some("nobody"), None, None).unwrap().is_empty());
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod draw_count_tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn stat<'a>(stats: &'a [PlayerStat], name: &str) -> &'a PlayerStat {
        stats.iter().find(|p| p.player.name == name).unwrap()
    }

    #[test]
    fn players_without_matches_in_scope_have_no_draws() {
        let (path, mut conn) = db::open_temp("draw_count");
        // Old session: Alice beats Bob, plus one real draw.
        let old = insert_session(&mut conn, "2026-01-10 18:00:00", Some(600), &s(&["Alice"]), &s(&["Bob"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        insert_match(&tx, old, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        insert_match(&tx, old, &[], &[], Some(9), Some(9), None).unwrap();
        tx.commit().unwrap();
        // New session without any matches.
        insert_session(&mut conn, "2026-03-10 18:00:00", None, &s(&["Carol"]), &s(&["Dave"]), None).unwrap();

        // No filter: the real draw counts once; match-less players have none.
        let all = player_full_stats(&conn, None, None, None).unwrap();
        assert_eq!((stat(&all, "Alice").matches, stat(&all, "Alice").draws), (2, 1));
        assert_eq!((stat(&all, "Carol").matches, stat(&all, "Carol").draws), (0, 0));

        // A range that excludes the old session: nobody has matches or draws.
        let range = Some(("2026-03-01 00:00:00".to_string(), "2026-03-31 23:59:59".to_string()));
        for p in player_full_stats(&conn, range, None, None).unwrap() {
            assert_eq!((p.matches, p.wins, p.losses, p.draws), (0, 0, 0, 0), "{}", p.player.name);
        }
        let _ = std::fs::remove_file(path);
    }
}

/// Wins, losses and draws (`winner` NULL) over a set of matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct Record {
    pub matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
}

/// One other player's record with and against a given player.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct HeadToHead {
    pub player: Player,
    /// Matches where both were on the same team.
    pub with: Record,
    /// Matches where they were on opposite teams.
    pub against: Record,
}

/// Every player who shared a match with `player_id`, with the results from
/// `player_id`'s point of view, most matches together first.
pub fn head_to_head(conn: &rusqlite::Connection, player_id: i64) -> Result<Vec<HeadToHead>> {
    let mut stmt = conn.prepare(
        "SELECT o.player_id, p.name, o.team = me.team AS together,
                COUNT(*),
                SUM(m.winner = me.team),
                SUM(m.winner IS NOT NULL AND m.winner <> me.team),
                SUM(m.winner IS NULL)
         FROM match_players me
         JOIN match_players o ON o.match_id = me.match_id AND o.player_id <> me.player_id
         JOIN matches m ON m.id = me.match_id
         JOIN players p ON p.id = o.player_id
         WHERE me.player_id = ?1
         GROUP BY o.player_id, together",
    )?;
    let rows = stmt.query_map([player_id], |r| {
        Ok((
            Player { id: r.get(0)?, name: r.get(1)? },
            r.get::<_, bool>(2)?,
            Record { matches: r.get(3)?, wins: r.get(4)?, losses: r.get(5)?, draws: r.get(6)? },
        ))
    })?;
    let mut by_player: std::collections::BTreeMap<i64, HeadToHead> = Default::default();
    for row in rows {
        let (player, together, record) = row?;
        let e = by_player.entry(player.id).or_insert_with(|| HeadToHead {
            player,
            with: Record::default(),
            against: Record::default(),
        });
        if together { e.with = record } else { e.against = record }
    }
    let mut out: Vec<HeadToHead> = by_player.into_values().collect();
    out.sort_by(|a, b| {
        (b.with.matches + b.against.matches)
            .cmp(&(a.with.matches + a.against.matches))
            .then_with(|| a.player.name.cmp(&b.player.name))
    });
    Ok(out)
}

#[cfg(test)]
mod range_tests {
    use super::*;
    use crate::db;

    #[test]
    fn explicit_range_includes_the_whole_last_day() {
        let r = resolve_range("2026-01-01..2026-03-31").unwrap().unwrap();
        assert_eq!(r, ("2026-01-01 00:00:00".into(), "2026-03-31 23:59:59".into()));
        let (from, _) = resolve_range("2026-02-01..").unwrap().unwrap();
        assert_eq!(from, "2026-02-01 00:00:00");
        let (from, to) = resolve_range("..2026-03-31").unwrap().unwrap();
        assert_eq!((from.as_str(), to.as_str()), ("0000-01-01 00:00:00", "2026-03-31 23:59:59"));
    }

    #[test]
    fn presets_and_empty_still_work() {
        assert_eq!(resolve_range("").unwrap(), None);
        assert_eq!(resolve_range("ALL").unwrap(), None);
        for s in ["this-month", "this-year", "past-7", "past-0"] {
            assert!(resolve_range(s).unwrap().is_some(), "{s}");
        }
    }

    #[test]
    fn malformed_ranges_are_rejected() {
        assert_eq!(resolve_range("2026-1-5..").unwrap().unwrap().0, "2026-01-05 00:00:00");
        for s in ["past--5", "past-x", "..", "yesterday",
                  "2026-03-01..2026-02-01", "2026-02-30.."] {
            assert!(resolve_range(s).is_err(), "{s}");
        }
    }

    #[test]
    fn team_stats_honour_the_date_range() {
        let (path, mut conn) = db::open_temp("team_range");
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let s1 = insert_session(&mut conn, "2026-01-10 18:00:00", None,
            &names(&["A", "B"]), &names(&["C", "D"]), None).unwrap();
        let s2 = insert_session(&mut conn, "2026-03-31 18:00:00", None,
            &names(&["A", "C"]), &names(&["B", "D"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        insert_match(&tx, s1, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        insert_match(&tx, s2, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        tx.commit().unwrap();

        let all = team_stats(&conn, None, None, None, None).unwrap();
        assert_eq!(all.len(), 4);
        let march = resolve_range("2026-03-01..2026-03-31").unwrap();
        let teams = team_stats(&conn, None, None, None, march.as_ref()).unwrap();
        let mut got: Vec<_> = teams.iter().map(|t| t.team_name.as_str()).collect();
        got.sort();
        assert_eq!(got, ["A + C", "B + D"]);
        // Player filter and range combine.
        let teams = team_stats(&conn, None, Some("B"), None, march.as_ref()).unwrap();
        assert_eq!(teams.len(), 1);
        assert_eq!(teams[0].team_name, "B + D");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn team_win_pct_ignores_draws() {
        let (path, mut conn) = db::open_temp("team_win_pct");
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let s = insert_session(&mut conn, "2026-01-10 18:00:00", None,
            &names(&["A"]), &names(&["B"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        insert_match(&tx, s, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        insert_match(&tx, s, &[], &[], Some(5), Some(5), None).unwrap();
        tx.commit().unwrap();
        let teams = team_stats(&conn, None, Some("A"), None, None).unwrap();
        assert_eq!((teams[0].wins, teams[0].draws), (1, 1));
        assert_eq!(teams[0].win_pct, 1.0);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
