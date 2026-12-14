//! Matches: insert, update, delete, teams and entry attribution.

use super::*;
use crate::play_position::{drop_unpaired, keep_unchanged_side, name_key, positions_by, PositionsById, PositionsByName};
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
    insert_match_with_positions(tx, session_id, team1, team2, team1_score, team2_score, winner, &PositionsByName::new())
}

/// [`insert_match`] with positions: a side given explicitly takes its
/// players' positions from `positions` (keyed by `play_position::name_key`);
/// a side taken from the lineup keeps the lineup's positions. The lineup then
/// becomes the match's teams with those positions.
#[allow(clippy::too_many_arguments)]
pub fn insert_match_with_positions(
    tx: &rusqlite::Connection,
    session_id: i64,
    team1: &[String],
    team2: &[String],
    team1_score: Option<i64>,
    team2_score: Option<i64>,
    winner: Option<i64>,
    positions: &PositionsByName,
) -> Result<i64> {
    let lineup = crate::lineup::get_lineup(tx, session_id)?;
    // The handler checks this first and answers 400; this is the backstop.
    let (resolved_team1, resolved_team2) = crate::lineup::resolve_teams(&lineup, team1, team2)
        .ok_or_else(|| rusqlite::Error::InvalidParameterName("a team would have no players".into()))?;

    // Positions of lineup players, by name key, for sides taken from it.
    let lineup_ids = crate::lineup::lineup_positions(tx, session_id)?;
    let mut positions = positions.clone();
    keep_unchanged_side(team1, &mut positions, &lineup.0, &lineup_ids);
    keep_unchanged_side(team2, &mut positions, &lineup.1, &lineup_ids);
    let positions = &positions;
    let from_lineup: PositionsByName = lineup.0.iter().chain(&lineup.1)
        .filter_map(|p| lineup_ids.get(&p.id).map(|pos| (name_key(&p.name), *pos)))
        .collect();
    let mut effective = PositionsByName::new();
    for (given, resolved) in [(team1, &resolved_team1), (team2, &resolved_team2)] {
        let source = if given.is_empty() { &from_lineup } else { positions };
        for name in resolved {
            if let Some(pos) = source.get(&name_key(name)) {
                effective.insert(name_key(name), *pos);
            }
        }
    }
    drop_unpaired(&resolved_team1, &mut effective);
    drop_unpaired(&resolved_team2, &mut effective);

    tx.execute(
        "INSERT INTO matches (session_id, team1_score, team2_score, winner) VALUES (?1, ?2, ?3, ?4)",
        (session_id, team1_score, team2_score, winner),
    )?;
    let match_id = tx.last_insert_rowid();

    // Insert match players for team1
    for name in &resolved_team1 {
        let p = get_or_create_player(tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO match_players (match_id, player_id, team, position) VALUES (?1, ?2, 1, ?3)",
            (match_id, p.id, effective.get(&name_key(name))),
        )?;
    }

    // Insert match players for team2
    for name in &resolved_team2 {
        let p = get_or_create_player(tx, name)?;
        tx.execute(
            "INSERT OR IGNORE INTO match_players (match_id, player_id, team, position) VALUES (?1, ?2, 2, ?3)",
            (match_id, p.id, effective.get(&name_key(name))),
        )?;
    }

    crate::lineup::set_lineup_with_positions(tx, session_id, &resolved_team1, &resolved_team2, &effective)?;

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

/// Positions played in each listed match (matches without any are absent).
pub fn match_positions(
    conn: &rusqlite::Connection,
    match_ids: &[i64],
) -> Result<std::collections::HashMap<i64, PositionsById>> {
    positions_by(conn, "match_players", "match_id", match_ids)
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

    let ids = rows.iter().map(|r| r.0).collect::<Vec<_>>();
    let mut sides = match_sides(conn, &ids)?;
    let mut positions = match_positions(conn, &ids)?;

    let mut out = Vec::new();
    for (id, session_id, t1, t2, w, entered_by_id, entered_by_name) in rows {
        let (team1, team2) = sides.remove(&id).unwrap_or_default();
        let positions = positions.remove(&id).unwrap_or_default();
        out.push(Match {
            id, session_id, team1_score: t1, team2_score: t2, winner: w, team1, team2, positions,
            entered_by_id, entered_by_name,
        });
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
#[cfg(test)]
pub fn replace_match_teams(
    conn: &rusqlite::Connection,
    match_id: i64,
    team1: &[String],
    team2: &[String],
) -> Result<()> {
    replace_match_teams_with_positions(conn, match_id, team1, team2, &PositionsByName::new())
}

/// [`replace_match_teams`], giving every placed player the position from
/// `positions` (keyed by `play_position::name_key`) or none.
pub fn replace_match_teams_with_positions(
    conn: &rusqlite::Connection,
    match_id: i64,
    team1: &[String],
    team2: &[String],
    positions: &PositionsByName,
) -> Result<()> {
    let (current1, current2) = match_sides(conn, &[match_id])?.remove(&match_id).unwrap_or_default();
    let current_positions = match_positions(conn, &[match_id])?.remove(&match_id).unwrap_or_default();
    let mut positions = positions.clone();
    keep_unchanged_side(team1, &mut positions, &current1, &current_positions);
    keep_unchanged_side(team2, &mut positions, &current2, &current_positions);
    drop_unpaired(team1, &mut positions);
    drop_unpaired(team2, &mut positions);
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
            placed.push((p.id, team, positions.get(&name_key(name)).copied()));
        }
    }
    for (player_id, team, position) in placed {
        conn.execute(
            "INSERT INTO match_players (match_id, player_id, team, position) VALUES (?1, ?2, ?3, ?4)",
            (match_id, player_id, team, position),
        )?;
    }
    // A side left with one player (or 3+) after the move has no positions.
    conn.execute(
        "UPDATE match_players SET position = NULL
         WHERE match_id = ?1 AND position IS NOT NULL
           AND (SELECT COUNT(*) FROM match_players o
                WHERE o.match_id = ?1 AND o.team = match_players.team) <> 2",
        [match_id],
    )?;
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

    use crate::play_position::{PlayPosition, PositionsByName};

    fn pos(v: &[(&str, PlayPosition)]) -> PositionsByName {
        v.iter().map(|(n, p)| (n.to_lowercase(), *p)).collect()
    }

    fn by_name(conn: &rusqlite::Connection, m: &crate::play_position::PositionsById) -> Vec<(String, PlayPosition)> {
        let mut v: Vec<_> = m
            .iter()
            .map(|(id, p)| (conn.query_row("SELECT name FROM players WHERE id = ?1", [id], |r| r.get(0)).unwrap(), *p))
            .collect();
        v.sort();
        v
    }

    fn paired_session(conn: &mut rusqlite::Connection) -> i64 {
        insert_session_with_positions(
            conn, "2026-12-14 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None,
            &pos(&[("A", PlayPosition::Attack), ("B", PlayPosition::Defence)]),
        )
        .unwrap()
    }

    #[test]
    fn session_positions_round_trip() {
        let (path, mut conn) = crate::db::open_temp("playpos_session");
        let sid = paired_session(&mut conn);
        let want = vec![("A".to_string(), PlayPosition::Attack), ("B".to_string(), PlayPosition::Defence)];
        assert_eq!(by_name(&conn, &session_positions(&conn, sid).unwrap()), want);
        assert_eq!(by_name(&conn, &crate::lineup::lineup_positions(&conn, sid).unwrap()), want);
        let sess = get_session(&conn, sid).unwrap().unwrap();
        assert_eq!(by_name(&conn, &sess.positions), want);
        assert_eq!(by_name(&conn, &sess.lineup_positions), want);
        let listed = list_sessions(&conn).unwrap().pop().unwrap();
        assert_eq!(by_name(&conn, &listed.lineup_positions), want);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn blank_match_carries_lineup_positions() {
        let (path, mut conn) = crate::db::open_temp("playpos_blank");
        let sid = paired_session(&mut conn);
        let mid = insert_match(&conn, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        let want = vec![("A".to_string(), PlayPosition::Attack), ("B".to_string(), PlayPosition::Defence)];
        assert_eq!(by_name(&conn, &match_positions(&conn, &[mid]).unwrap()[&mid]), want);
        assert_eq!(by_name(&conn, &crate::lineup::lineup_positions(&conn, sid).unwrap()), want);
        let m = get_matches_for_session(&conn, sid).unwrap().pop().unwrap();
        assert_eq!(by_name(&conn, &m.positions), want);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn explicit_side_uses_given_positions() {
        let (path, mut conn) = crate::db::open_temp("playpos_explicit");
        let sid = paired_session(&mut conn);
        let mid = insert_match_with_positions(
            &conn, sid, &s(&["B", "A"]), &[], Some(10), Some(5), Some(1),
            &pos(&[("B", PlayPosition::Attack), ("A", PlayPosition::Defence)]),
        )
        .unwrap();
        let want = vec![("A".to_string(), PlayPosition::Defence), ("B".to_string(), PlayPosition::Attack)];
        assert_eq!(by_name(&conn, &match_positions(&conn, &[mid]).unwrap()[&mid]), want);
        assert_eq!(by_name(&conn, &crate::lineup::lineup_positions(&conn, sid).unwrap()), want);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn plain_side_with_same_players_keeps_lineup_positions() {
        let (path, mut conn) = crate::db::open_temp("playpos_plain_same");
        let sid = paired_session(&mut conn);
        // An older client resends the lineup's players as plain names.
        let mid = insert_match(&conn, sid, &s(&["b", "A"]), &s(&["C", "D"]), Some(10), Some(5), Some(1)).unwrap();
        let want = vec![("A".to_string(), PlayPosition::Attack), ("B".to_string(), PlayPosition::Defence)];
        assert_eq!(by_name(&conn, &match_positions(&conn, &[mid]).unwrap()[&mid]), want);
        assert_eq!(by_name(&conn, &crate::lineup::lineup_positions(&conn, sid).unwrap()), want);
        // Same for editing the match with plain names.
        replace_match_teams_with_positions(&conn, mid, &s(&["A", "B"]), &s(&["C", "D"]), &PositionsByName::new()).unwrap();
        assert_eq!(by_name(&conn, &match_positions(&conn, &[mid]).unwrap()[&mid]), want);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn solo_side_drops_position() {
        let (path, mut conn) = crate::db::open_temp("playpos_solo");
        let sid = paired_session(&mut conn);
        // A is named on team 2, so team 1 (from the lineup) is B alone.
        let mid = insert_match_with_positions(
            &conn, sid, &[], &s(&["A", "E"]), Some(10), Some(5), Some(1),
            &pos(&[("A", PlayPosition::Defence), ("E", PlayPosition::Attack)]),
        )
        .unwrap();
        let want = vec![("A".to_string(), PlayPosition::Defence), ("E".to_string(), PlayPosition::Attack)];
        assert_eq!(by_name(&conn, &match_positions(&conn, &[mid]).unwrap()[&mid]), want);
        assert_eq!(by_name(&conn, &crate::lineup::lineup_positions(&conn, sid).unwrap()), want);
        // Editing: pulling A (attack) onto team 2 leaves B alone on team 1.
        let m2 = insert_match(&conn, sid, &s(&["A", "B"]), &s(&["C", "D"]), Some(1), Some(10), Some(2)).unwrap();
        replace_match_teams_with_positions(&conn, m2, &[], &s(&["C", "D", "A"]), &PositionsByName::new()).unwrap();
        assert!(match_positions(&conn, &[m2]).unwrap().get(&m2).is_none_or(|m| m.is_empty()));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn moving_player_drops_stale_position() {
        let (path, mut conn) = crate::db::open_temp("playpos_move");
        let sid = paired_session(&mut conn);
        let mid = insert_match(&conn, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        replace_match_teams_with_positions(&conn, mid, &s(&["A", "C"]), &s(&["B", "D"]), &PositionsByName::new()).unwrap();
        assert!(match_positions(&conn, &[mid]).unwrap().get(&mid).is_none_or(|m| m.is_empty()));
        drop(conn);
        let _ = std::fs::remove_file(path);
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
