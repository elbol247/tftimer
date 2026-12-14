//! Matches: insert, update, delete, teams and entry attribution.

use super::*;
use rusqlite::Result;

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

/// Team 1 and team 2 players, by session or match id.
pub type Sides = (Vec<Player>, Vec<Player>);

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
