use chrono::NaiveDate;
use rusqlite::{Connection, Result};
use std::collections::{BTreeMap, HashMap};
use crate::models::{DailySummary, Player, PlayerDailyStats, TeamDailyStats};

/// Get the summary of one day: the sessions that started on it, their
/// matches, and per-player and per-team records.
///
/// Players are those who played a match that day; their `sessions` and
/// `time_s` count the day's sessions they are on the roster of. A team is
/// keyed by its players' names, sorted and joined with " & ". `elo_delta` is
/// the sum of the player's rating changes in the day's matches.
///
/// An empty day gives zero counts and empty maps.
pub fn get_daily_summary(conn: &Connection, date: NaiveDate) -> Result<DailySummary> {
    // A range on started_at (not DATE(started_at) = ?) so the index is used.
    let from = format!("{date} 00:00:00");
    let to = format!("{} 00:00:00", date.succ_opt().unwrap_or(date));

    let (session_count, total_duration_s): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(duration_s), 0) FROM sessions
         WHERE started_at >= ?1 AND started_at < ?2",
        [&from, &to],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let matches: Vec<(i64, Option<i64>)> = conn
        .prepare(
            "SELECT m.id, m.winner FROM matches m JOIN sessions s ON s.id = m.session_id
             WHERE s.started_at >= ?1 AND s.started_at < ?2 ORDER BY m.id",
        )?
        .query_map([&from, &to], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    let sides = crate::models::match_sides(conn, &matches.iter().map(|m| m.0).collect::<Vec<_>>())?;

    // Records per player (by id) and per team (by sorted names).
    let mut players: HashMap<i64, (Player, PlayerDailyStats)> = HashMap::new();
    let mut team_stats: BTreeMap<String, TeamDailyStats> = BTreeMap::new();
    for (match_id, winner) in &matches {
        let Some((team1, team2)) = sides.get(match_id) else { continue };
        for (team, side) in [(1, team1), (2, team2)] {
            if side.is_empty() {
                continue;
            }
            let (win, loss, draw) = match winner {
                Some(w) if *w == team => (1, 0, 0),
                Some(_) => (0, 1, 0),
                None => (0, 0, 1),
            };
            for p in side {
                let entry = players.entry(p.id).or_insert_with(|| {
                    (p.clone(), PlayerDailyStats {
                        player: p.clone(),
                        sessions: 0,
                        matches: 0,
                        wins: 0,
                        losses: 0,
                        draws: 0,
                        time_s: 0,
                        elo_delta: 0.0,
                    })
                });
                entry.1.matches += 1;
                entry.1.wins += win;
                entry.1.losses += loss;
                entry.1.draws += draw;
            }
            let mut names: Vec<&str> = side.iter().map(|p| p.name.as_str()).collect();
            names.sort_unstable();
            let t = team_stats
                .entry(names.join(" & "))
                .or_insert(TeamDailyStats { matches: 0, wins: 0, losses: 0, draws: 0 });
            t.matches += 1;
            t.wins += win;
            t.losses += loss;
            t.draws += draw;
        }
    }

    // Roster sessions and play time of the day, per player.
    let mut stmt = conn.prepare(
        "SELECT sp.player_id, COUNT(DISTINCT s.id), COALESCE(SUM(s.duration_s), 0)
         FROM sessions s JOIN session_players sp ON sp.session_id = s.id
         WHERE s.started_at >= ?1 AND s.started_at < ?2
         GROUP BY sp.player_id",
    )?;
    let rows = stmt.query_map([&from, &to], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?;
    for row in rows {
        let (pid, sessions, time_s) = row?;
        if let Some((_, s)) = players.get_mut(&pid) {
            s.sessions = sessions;
            s.time_s = time_s;
        }
    }

    // Rating change per player over the day's matches. The rating before a
    // match comes from the player's whole history, so the first match of the
    // day starts from where the previous day ended.
    let mut stmt = conn.prepare(&format!(
        "WITH {cte}
         SELECT r.player_id, COALESCE(SUM(r.rating - COALESCE(r.rating_before, ?3)), 0)
         FROM rated r
         JOIN matches m ON m.id = r.match_id
         JOIN sessions s ON s.id = m.session_id
         WHERE s.started_at >= ?1 AND s.started_at < ?2
         GROUP BY r.player_id",
        cte = crate::elo::RATED_WITH_BEFORE_CTE,
    ))?;
    let rows = stmt.query_map(rusqlite::params![from, to, crate::elo::INITIAL_RATING], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
    })?;
    for row in rows {
        let (pid, delta) = row?;
        if let Some((_, s)) = players.get_mut(&pid) {
            s.elo_delta = delta;
        }
    }

    let player_stats = players.into_values().map(|(p, s)| (p.name, s)).collect();
    Ok(DailySummary {
        date: date.to_string(),
        session_count,
        match_count: matches.len() as i64,
        total_duration_s,
        player_stats,
        team_stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db, elo, models};

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn test_empty_day() {
        let (path, conn) = db::open_temp("daily_empty");
        let summary = get_daily_summary(&conn, day("2024-01-15")).unwrap();
        assert_eq!(summary.date, "2024-01-15");
        assert_eq!(summary.session_count, 0);
        assert_eq!(summary.match_count, 0);
        assert_eq!(summary.total_duration_s, 0);
        assert!(summary.player_stats.is_empty());
        assert!(summary.team_stats.is_empty());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn test_day_records_teams_and_elo() {
        let (path, mut conn) = db::open_temp("daily_records");
        // The day before: one match, so the day's Elo starts from it.
        let s0 = models::insert_session(&mut conn, "2026-03-09 18:00:00", Some(600),
            &names(&["Zoe", "Bob"]), &names(&["Carl", "Dan"]), None).unwrap();
        let s1 = models::insert_session(&mut conn, "2026-03-10 18:00:00", Some(1200),
            &names(&["Zoe", "Bob"]), &names(&["Carl", "Dan"]), None).unwrap();
        // Late-evening session on the same day; the next day's is excluded.
        let s2 = models::insert_session(&mut conn, "2026-03-10 23:59:59", Some(300),
            &names(&["Zoe"]), &names(&["Carl"]), None).unwrap();
        let s3 = models::insert_session(&mut conn, "2026-03-11 00:00:00", Some(999),
            &names(&["Zoe"]), &names(&["Carl"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        models::insert_match(&tx, s0, &[], &[], Some(10), Some(2), Some(1)).unwrap();
        models::insert_match(&tx, s1, &[], &[], Some(10), Some(5), Some(1)).unwrap();
        // Same pair, entered in the other order: still one team.
        models::insert_match(&tx, s1, &names(&["Bob", "Zoe"]), &names(&["Dan", "Carl"]), Some(4), Some(10), Some(2)).unwrap();
        models::insert_match(&tx, s1, &[], &[], Some(5), Some(5), None).unwrap();
        models::insert_match(&tx, s2, &[], &[], Some(10), Some(1), Some(1)).unwrap();
        models::insert_match(&tx, s3, &[], &[], Some(10), Some(1), Some(2)).unwrap();
        elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();

        let d = get_daily_summary(&conn, day("2026-03-10")).unwrap();
        assert_eq!(d.session_count, 2);
        assert_eq!(d.total_duration_s, 1500);
        assert_eq!(d.match_count, 4);

        let zoe = &d.player_stats["Zoe"];
        assert_eq!((zoe.matches, zoe.wins, zoe.losses, zoe.draws), (4, 2, 1, 1));
        assert_eq!((zoe.sessions, zoe.time_s), (2, 1500));
        let bob = &d.player_stats["Bob"];
        assert_eq!((bob.matches, bob.sessions, bob.time_s), (3, 1, 1200));

        let pair = &d.team_stats["Bob & Zoe"];
        assert_eq!((pair.matches, pair.wins, pair.losses, pair.draws), (3, 1, 1, 1));
        assert!(!d.team_stats.contains_key("Zoe & Bob"));
        assert_eq!(d.team_stats["Zoe"].matches, 1);
        assert_eq!(d.team_stats.len(), 4);

        // Elo: the day's change is the rating after its last match minus the
        // rating after the previous day's match.
        let rating_after = |m: i64, name: &str| -> f64 {
            conn.query_row(
                "SELECT mr.rating FROM match_ratings mr JOIN players p ON p.id = mr.player_id
                 WHERE mr.match_id = ?1 AND p.name = ?2",
                rusqlite::params![m, name],
                |r| r.get(0),
            )
            .unwrap()
        };
        let expected = rating_after(5, "Zoe") - rating_after(1, "Zoe");
        assert!((zoe.elo_delta - expected).abs() < 1e-9, "{} vs {expected}", zoe.elo_delta);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
