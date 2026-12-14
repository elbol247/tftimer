//! Players: lookup by name, rename, merge, positions, head-to-head.

use super::*;
use rusqlite::{params, OptionalExtension, Result};
use serde::Serialize;
use utoipa::ToSchema;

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

/// When each player last played: the latest `started_at` of a session they
/// were on the starting teams of or played a match in.
pub fn player_last_played(conn: &rusqlite::Connection) -> Result<std::collections::HashMap<i64, String>> {
    let mut stmt = conn.prepare(
        "SELECT player_id, MAX(started_at) FROM (
             SELECT sp.player_id, s.started_at FROM session_players sp JOIN sessions s ON s.id = sp.session_id
             UNION ALL
             SELECT mp.player_id, s.started_at FROM match_players mp
                 JOIN matches m ON m.id = mp.match_id JOIN sessions s ON s.id = m.session_id
         ) GROUP BY player_id",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    rows.collect()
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
