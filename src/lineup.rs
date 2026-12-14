//! A session's **current lineup**: who is on which side right now.
//!
//! Distinct from the starting teams (`session_players`, set when the session
//! is created and never changed). The lineup starts equal to the starting
//! teams, is replaced when players reshuffle (`PUT /sessions/{id}/lineup`) and
//! is the default for new matches. It never affects Elo.

use crate::models::{get_or_create_player, Player};
use crate::play_position::{name_key, positions_by, PositionsById, PositionsByName};
use rusqlite::{Connection, Result};

/// The session's current lineup as (team1, team2), each ordered by player id.
pub fn get_lineup(conn: &Connection, session_id: i64) -> Result<(Vec<Player>, Vec<Player>)> {
    let mut stmt = conn.prepare(
        "SELECT p.id, p.name, sl.team FROM session_lineup sl
         JOIN players p ON p.id = sl.player_id
         WHERE sl.session_id = ?1
         ORDER BY p.id",
    )?;
    let rows = stmt.query_map([session_id], |r| {
        Ok((Player { id: r.get(0)?, name: r.get(1)? }, r.get::<_, i64>(2)?))
    })?;
    let (mut t1, mut t2) = (Vec::new(), Vec::new());
    for row in rows {
        let (p, team) = row?;
        if team == 1 { t1.push(p) } else { t2.push(p) }
    }
    Ok((t1, t2))
}

/// Positions in the session's current lineup, by player id.
pub fn lineup_positions(conn: &Connection, session_id: i64) -> Result<PositionsById> {
    Ok(positions_by(conn, "session_lineup", "session_id", &[session_id])?.remove(&session_id).unwrap_or_default())
}

/// The teams a new match is played with. A side left empty comes from the
/// lineup's same side, minus anyone named on the given side (so nobody ends
/// up on both). `None` if either side would have no players.
pub fn resolve_teams(
    lineup: &(Vec<Player>, Vec<Player>),
    team1: &[String],
    team2: &[String],
) -> Option<(Vec<String>, Vec<String>)> {
    let key = |n: &str| n.trim().to_lowercase();
    let fill = |given: &[String], other_given: &[String], from_lineup: &[Player]| -> Vec<String> {
        if !given.is_empty() {
            return given.to_vec();
        }
        let taken: std::collections::HashSet<String> = other_given.iter().map(|n| key(n)).collect();
        from_lineup.iter().map(|p| p.name.clone()).filter(|n| !taken.contains(&key(n))).collect()
    };
    let t1 = fill(team1, team2, &lineup.0);
    let t2 = fill(team2, team1, &lineup.1);
    (!t1.is_empty() && !t2.is_empty()).then_some((t1, t2))
}

/// Replace the session's current lineup. Unknown names become new players.
/// Opens no transaction of its own: callers that need atomicity with other
/// writes run it inside theirs.
#[cfg(test)]
pub fn set_lineup(conn: &Connection, session_id: i64, team1: &[String], team2: &[String]) -> Result<()> {
    set_lineup_with_positions(conn, session_id, team1, team2, &PositionsByName::new())
}

/// [`set_lineup`], storing each player's position from `positions` (keyed by
/// `play_position::name_key`); players not in it get none.
pub fn set_lineup_with_positions(
    conn: &Connection,
    session_id: i64,
    team1: &[String],
    team2: &[String],
    positions: &PositionsByName,
) -> Result<()> {
    conn.execute("DELETE FROM session_lineup WHERE session_id = ?1", [session_id])?;
    for (team, names) in [(1, team1), (2, team2)] {
        for name in names {
            let p = get_or_create_player(conn, name)?;
            conn.execute(
                // Plain INSERT: a player on both sides fails loudly instead
                // of being silently moved.
                "INSERT INTO session_lineup (session_id, player_id, team, position) VALUES (?1, ?2, ?3, ?4)",
                (session_id, p.id, team, positions.get(&name_key(name))),
            )?;
        }
    }
    Ok(())
}

/// Give every session without a lineup one: its last match's players, or its
/// starting teams if it has no matches. Sessions that already have a lineup
/// are never touched, so this is safe to run on every open.
pub fn backfill(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "INSERT OR IGNORE INTO session_lineup (session_id, player_id, team)
             SELECT m.session_id, mp.player_id, mp.team
             FROM match_players mp
             JOIN matches m ON m.id = mp.match_id
             WHERE mp.team IN (1, 2)
               AND m.id = (SELECT MAX(id) FROM matches WHERE session_id = m.session_id)
               AND m.session_id NOT IN (SELECT session_id FROM session_lineup);
         INSERT OR IGNORE INTO session_lineup (session_id, player_id, team)
             SELECT sp.session_id, sp.player_id, sp.team
             FROM session_players sp
             WHERE sp.team IN (1, 2)
               AND sp.session_id NOT IN (SELECT session_id FROM session_lineup);",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::models;
    use rusqlite::Connection;

    fn names(team: &[crate::models::Player]) -> Vec<String> {
        team.iter().map(|p| p.name.clone()).collect()
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn cleanup(path: std::path::PathBuf, conn: Connection) {
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn set_then_get_roundtrip() {
        let (path, mut conn) = db::open_temp("lineup_roundtrip");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        let (t1, t2) = get_lineup(&conn, sid).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "B"]), s(&["C", "D"])));

        set_lineup(&conn, sid, &s(&["A", "C"]), &s(&["B", "D"])).unwrap();
        let (t1, t2) = get_lineup(&conn, sid).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "C"]), s(&["B", "D"])));

        // Starting teams are untouched.
        let (st1, st2) = db::get_session_teams(&conn, sid).unwrap();
        assert_eq!((names(&st1), names(&st2)), (s(&["A", "B"]), s(&["C", "D"])));
        cleanup(path, conn);
    }

    fn last_match_names(conn: &Connection, sid: i64) -> (Vec<String>, Vec<String>) {
        let m = models::get_matches_for_session(conn, sid).unwrap().pop().unwrap();
        (names(&m.team1), names(&m.team2))
    }

    #[test]
    fn blank_match_uses_lineup_not_starting_teams() {
        let (path, mut conn) = db::open_temp("lineup_blank_match");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        set_lineup(&conn, sid, &s(&["A", "C"]), &s(&["B", "D"])).unwrap();
        models::insert_match(&conn, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        assert_eq!(last_match_names(&conn, sid), (s(&["A", "C"]), s(&["B", "D"])));
        cleanup(path, conn);
    }

    #[test]
    fn explicit_match_teams_become_lineup() {
        let (path, mut conn) = db::open_temp("lineup_explicit_match");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        models::insert_match(&conn, sid, &s(&["A", "D"]), &s(&["B", "C"]), Some(10), Some(5), Some(1)).unwrap();
        let (t1, t2) = get_lineup(&conn, sid).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "D"]), s(&["B", "C"])));
        cleanup(path, conn);
    }

    #[test]
    fn delete_and_edit_do_not_touch_lineup() {
        let (path, mut conn) = db::open_temp("lineup_edit_delete");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        let mid = models::insert_match(&conn, sid, &s(&["A", "D"]), &s(&["B", "C"]), Some(10), Some(5), Some(1)).unwrap();
        set_lineup(&conn, sid, &s(&["A", "B"]), &s(&["C", "D"])).unwrap();

        models::replace_match_teams(&conn, mid, &s(&["A", "C"]), &s(&["B", "D"])).unwrap();
        models::delete_match(&conn, mid).unwrap();

        let (t1, t2) = get_lineup(&conn, sid).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "B"]), s(&["C", "D"])));
        cleanup(path, conn);
    }

    #[test]
    fn one_sided_match_takes_other_side_from_lineup_minus_given() {
        let (path, mut conn) = db::open_temp("lineup_one_sided");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        models::insert_match(&conn, sid, &s(&["A", "C"]), &[], Some(10), Some(5), Some(1)).unwrap();
        assert_eq!(last_match_names(&conn, sid), (s(&["A", "C"]), s(&["D"])));
        let (t1, t2) = get_lineup(&conn, sid).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "C"]), s(&["D"])));
        cleanup(path, conn);
    }

    #[test]
    fn one_sided_match_that_empties_other_side_is_rejected() {
        let (path, mut conn) = db::open_temp("lineup_one_sided_empty");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        let lineup = get_lineup(&conn, sid).unwrap();
        assert!(resolve_teams(&lineup, &s(&["c", "D"]), &[]).is_none());
        assert!(models::insert_match(&conn, sid, &s(&["C", "D"]), &[], Some(10), Some(5), Some(1)).is_err());
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM matches", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0);
        let (t1, t2) = get_lineup(&conn, sid).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "B"]), s(&["C", "D"])));
        cleanup(path, conn);
    }

    #[test]
    fn set_lineup_rejects_player_on_both_sides() {
        let (path, mut conn) = db::open_temp("lineup_overlap");
        let sid = models::insert_session(&mut conn, "2026-11-30 10:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        assert!(set_lineup(&conn, sid, &s(&["A"]), &s(&["a"])).is_err());
        cleanup(path, conn);
    }

    #[test]
    fn open_needs_no_write_lock_once_lineup_table_exists() {
        let (path, conn) = db::open_temp("lineup_open_lock");
        drop(conn);
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        let started = std::time::Instant::now();
        let migrated = db::migrate(path.to_str().unwrap());
        assert!(migrated.is_ok(), "migrate failed while another connection holds a write lock: {:?}", migrated.err());
        let reader = db::open(path.to_str().unwrap());
        assert!(reader.is_ok(), "open failed while another connection holds a write lock: {:?}", reader.err());
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        drop(reader);
        writer.execute_batch("ROLLBACK").unwrap();
        cleanup(path, writer);
    }

    /// Seed a session the way a pre-lineup database would have it: starting
    /// teams in session_players, matches in match_players, no lineup rows.
    fn legacy_session(conn: &Connection, t1: &[&str], t2: &[&str], matches: &[(&[&str], &[&str])]) -> i64 {
        conn.execute("INSERT INTO sessions (started_at, duration_s) VALUES ('2026-11-30 10:00:00', 600)", []).unwrap();
        let sid = conn.last_insert_rowid();
        for (team, names) in [(1, t1), (2, t2)] {
            for n in names {
                let p = models::get_or_create_player(conn, n).unwrap();
                conn.execute("INSERT INTO session_players (session_id, player_id, team) VALUES (?1, ?2, ?3)", (sid, p.id, team)).unwrap();
            }
        }
        for (m1, m2) in matches {
            conn.execute("INSERT INTO matches (session_id, winner) VALUES (?1, 1)", [sid]).unwrap();
            let mid = conn.last_insert_rowid();
            for (team, names) in [(1, *m1), (2, *m2)] {
                for n in names {
                    let p = models::get_or_create_player(conn, n).unwrap();
                    conn.execute("INSERT INTO match_players (match_id, player_id, team) VALUES (?1, ?2, ?3)", (mid, p.id, team)).unwrap();
                }
            }
        }
        sid
    }

    #[test]
    fn backfill_uses_last_match_then_starting_teams() {
        let (path, conn) = db::open_temp("lineup_backfill");
        let s1 = legacy_session(&conn, &["A", "B"], &["C", "D"], &[(&["A", "B"], &["C", "D"]), (&["A", "C"], &["B", "D"])]);
        let s2 = legacy_session(&conn, &["E", "F"], &["G", "H"], &[]);
        conn.execute("DELETE FROM session_lineup", []).unwrap();

        backfill(&conn).unwrap();

        let (t1, t2) = get_lineup(&conn, s1).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "C"]), s(&["B", "D"])));
        let (t1, t2) = get_lineup(&conn, s2).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["E", "F"]), s(&["G", "H"])));
        cleanup(path, conn);
    }

    #[test]
    fn backfill_is_idempotent_and_keeps_changes() {
        let (path, conn) = db::open_temp("lineup_backfill_idem");
        let s1 = legacy_session(&conn, &["A", "B"], &["C", "D"], &[(&["A", "C"], &["B", "D"])]);
        conn.execute("DELETE FROM session_lineup", []).unwrap();
        backfill(&conn).unwrap();

        set_lineup(&conn, s1, &s(&["A", "D"]), &s(&["B", "C"])).unwrap();
        backfill(&conn).unwrap();

        let (t1, t2) = get_lineup(&conn, s1).unwrap();
        assert_eq!((names(&t1), names(&t2)), (s(&["A", "D"]), s(&["B", "C"])));
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM session_lineup WHERE session_id = ?1", [s1], |r| r.get(0)).unwrap();
        assert_eq!(n, 4);
        cleanup(path, conn);
    }
}
