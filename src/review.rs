//! Admin review of matches entered with user keys.

use crate::handlers::{EnteredBy, MatchScore};
use crate::models::{self, Player};
use rusqlite::{params, Connection, Result};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, Serialize, ToSchema)]
pub struct RecentEntry {
    pub match_id: i64,
    pub session_id: i64,
    pub team1: Vec<Player>,
    pub team2: Vec<Player>,
    pub score: Option<MatchScore>,
    pub winner: Option<i64>,
    pub entered_by: EnteredBy,
    pub entered_at: String,
    /// True once an admin has marked the entry as reviewed.
    pub reviewed: bool,
}

/// Matches entered with a `user` key (revoked keys included), newest first.
pub fn recent(conn: &Connection, limit: i64) -> Result<Vec<RecentEntry>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.session_id, m.team1_score, m.team2_score, m.winner,
                k.id, k.name, m.entered_at, m.reviewed_at IS NOT NULL
         FROM matches m JOIN api_keys k ON k.id = m.entered_by
         WHERE k.role = 'user'
         ORDER BY m.entered_at DESC, m.id DESC
         LIMIT ?1",
    )?;
    let rows = stmt
        .query_map([limit], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, bool>(8)?,
            ))
        })?
        .collect::<Result<Vec<_>>>()?;
    let mut sides = models::match_sides(conn, &rows.iter().map(|r| r.0).collect::<Vec<_>>())?;
    let mut out = Vec::with_capacity(rows.len());
    for (match_id, session_id, s1, s2, winner, key_id, key_name, entered_at, reviewed) in rows {
        let (team1, team2) = sides.remove(&match_id).unwrap_or_default();
        out.push(RecentEntry {
            match_id,
            session_id,
            team1,
            team2,
            score: match (s1, s2) {
                (Some(a), Some(b)) => Some(MatchScore { team1: Some(a), team2: Some(b) }),
                _ => None,
            },
            winner,
            entered_by: EnteredBy { id: key_id, name: key_name },
            entered_at: entered_at.unwrap_or_default(),
            reviewed,
        });
    }
    Ok(out)
}

/// Mark the given matches reviewed (those not already); returns how many changed.
pub fn mark_reviewed(conn: &Connection, ids: &[i64]) -> Result<usize> {
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut n = 0;
    for id in ids {
        n += conn.execute(
            "UPDATE matches SET reviewed_at = ?1 WHERE id = ?2 AND reviewed_at IS NULL",
            params![now, id],
        )?;
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::{create_key, Role};
    use crate::db;

    #[test]
    fn recent_lists_user_entries_only() {
        let (path, mut conn) = db::open_temp("review_recent");
        let (admin, _) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let (user, _) = create_key(&conn, "U1", Role::User, None).unwrap();
        let t1 = vec!["Alice".to_string()];
        let t2 = vec!["Bob".to_string()];
        let sid = models::insert_session(&mut conn, "2026-01-01 18:00:00", None, &t1, &t2, None).unwrap();
        let mk = |by: Option<(i64, bool)>| {
            let id = models::insert_match(&conn, sid, &t1, &t2, Some(5), Some(3), Some(1)).unwrap();
            if let Some((k, reviewed)) = by {
                models::set_match_entry(&conn, id, k, reviewed).unwrap();
            }
            id
        };
        let _legacy = mk(None);
        let _by_admin = mk(Some((admin.id, true)));
        let first = mk(Some((user.id, false)));
        let second = mk(Some((user.id, false)));

        let list = recent(&conn, 100).unwrap();
        let ids: Vec<i64> = list.iter().map(|e| e.match_id).collect();
        assert_eq!(ids, vec![second, first]);
        assert!(list.iter().all(|e| !e.reviewed));
        assert_eq!(list[0].entered_by.name, "U1");
        assert_eq!(list[0].team1[0].name, "Alice");
        assert_eq!(list[0].score.as_ref().unwrap().team1, Some(5));

        assert_eq!(mark_reviewed(&conn, &[first]).unwrap(), 1);
        assert_eq!(mark_reviewed(&conn, &[first]).unwrap(), 0);
        let list = recent(&conn, 100).unwrap();
        assert!(list.iter().find(|e| e.match_id == first).unwrap().reviewed);
        assert!(!list.iter().find(|e| e.match_id == second).unwrap().reviewed);
        assert_eq!(recent(&conn, 1).unwrap().len(), 1);

        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
