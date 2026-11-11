use rusqlite::{Connection, Result};
use crate::models::{DailySummary, PlayerDailyStats, TeamDailyStats};

/// Get daily summary for a specific date.
///
/// Returns 200 OK with empty player/team stats if no matches played that day.
pub fn get_daily_summary(conn: &Connection, date: &str) -> Result<DailySummary> {
    // Get session stats for the day
    let session_count: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT s.id) FROM sessions s 
         WHERE DATE(s.started_at) = DATE(?1)",
        [date],
        |r| r.get(0),
    )?;

    let total_duration_s: i64 = conn.query_row(
        "SELECT COALESCE(SUM(s.duration_s), 0) FROM sessions s 
         WHERE DATE(s.started_at) = DATE(?1)",
        [date],
        |r| r.get(0),
    )?;

    // Get match count for the day
    let match_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM matches m 
         JOIN sessions s ON s.id = m.session_id 
         WHERE DATE(s.started_at) = DATE(?1)",
        [date],
        |r| r.get(0),
    )?;

    // Get player stats
    let mut player_stats: std::collections::BTreeMap<String, PlayerDailyStats> = std::collections::BTreeMap::new();

    // Get players who played today
    let player_rows: Vec<(i64, String)> = conn.prepare(
        "SELECT DISTINCT p.id, p.name 
         FROM players p 
         JOIN match_players mp ON mp.player_id = p.id 
         JOIN matches m ON m.id = mp.match_id 
         JOIN sessions s ON s.id = m.session_id 
         WHERE DATE(s.started_at) = DATE(?1)
         ORDER BY p.name"
    )?.query_map([date], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?.collect::<Result<Vec<_>>>()?;

    for (player_id, player_name) in player_rows {
        let matches: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE mp.player_id = ?1 AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        let wins: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE mp.player_id = ?1 AND m.winner = mp.team AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        let losses: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE mp.player_id = ?1 AND m.winner IS NOT NULL AND m.winner <> mp.team AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        let draws: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE mp.player_id = ?1 AND m.winner IS NULL AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        let time_s: i64 = conn.query_row(
            "SELECT COALESCE(SUM(s.duration_s), 0) 
             FROM sessions s 
             JOIN session_players sp ON sp.session_id = s.id 
             WHERE sp.player_id = ?1 AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        let sessions: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT s.id) 
             FROM sessions s 
             JOIN session_players sp ON sp.session_id = s.id 
             WHERE sp.player_id = ?1 AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        // Calculate Elo delta for today
        // First compute all ratings with LAG over full history (so the first
        // match of the day sees the rating from the previous session), then
        // filter by date.
        let elo_delta: f64 = conn.query_row(
            "WITH rated AS (
                 SELECT mr.player_id, mr.match_id, mr.rating,
                        LAG(mr.rating) OVER (PARTITION BY mr.player_id ORDER BY mr.match_id) AS rating_before
                 FROM match_ratings mr
             )
             SELECT COALESCE(SUM(r.rating - COALESCE(r.rating_before, 1200.0)), 0)
             FROM rated r
             JOIN matches m ON m.id = r.match_id
             JOIN sessions s ON s.id = m.session_id
             WHERE r.player_id = ?1 AND DATE(s.started_at) = DATE(?2)",
            (player_id, date),
            |r| r.get(0),
        )?;

        player_stats.insert(player_name.clone(), PlayerDailyStats {
            player: crate::models::Player { id: player_id, name: player_name.clone() },
            sessions,
            matches,
            wins,
            losses,
            draws,
            time_s,
            elo_delta,
        });
    }

    // Get team stats
    let mut team_stats: std::collections::BTreeMap<String, TeamDailyStats> = std::collections::BTreeMap::new();

    // Get unique team pairings for the day
    let team_rows: Vec<String> = conn.prepare(
        "SELECT DISTINCT 
                (SELECT GROUP_CONCAT(p2.name, ' & ') 
                 FROM match_players mp2 
                 JOIN players p2 ON p2.id = mp2.player_id 
                 WHERE mp2.match_id = m.id AND mp2.team = mp.team 
                 ORDER BY p2.name) AS team_key
         FROM matches m 
         JOIN match_players mp ON mp.match_id = m.id 
         JOIN sessions s ON s.id = m.session_id 
         WHERE DATE(s.started_at) = DATE(?1)
         ORDER BY team_key"
    )?.query_map([date], |row| Ok(row.get::<_, String>(0)?))?.collect::<Result<Vec<_>>>()?;

    for team_key in team_rows {
        let matches: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE (SELECT GROUP_CONCAT(p2.name, ' & ') 
                    FROM match_players mp2 
                    JOIN players p2 ON p2.id = mp2.player_id 
                    WHERE mp2.match_id = m.id AND mp2.team = mp.team 
                    ORDER BY p2.name) = ?1 
               AND DATE(s.started_at) = DATE(?2)",
            (&team_key, date),
            |r| r.get(0),
        )?;

        let wins: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE (SELECT GROUP_CONCAT(p2.name, ' & ') 
                    FROM match_players mp2 
                    JOIN players p2 ON p2.id = mp2.player_id 
                    WHERE mp2.match_id = m.id AND mp2.team = mp.team 
                    ORDER BY p2.name) = ?1 
               AND m.winner = mp.team 
               AND DATE(s.started_at) = DATE(?2)",
            (&team_key, date),
            |r| r.get(0),
        )?;

        let losses: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE (SELECT GROUP_CONCAT(p2.name, ' & ') 
                    FROM match_players mp2 
                    JOIN players p2 ON p2.id = mp2.player_id 
                    WHERE mp2.match_id = m.id AND mp2.team = mp.team 
                    ORDER BY p2.name) = ?1 
               AND m.winner IS NOT NULL AND m.winner <> mp.team 
               AND DATE(s.started_at) = DATE(?2)",
            (&team_key, date),
            |r| r.get(0),
        )?;

        let draws: i64 = conn.query_row(
            "SELECT COUNT(DISTINCT m.id) 
             FROM matches m 
             JOIN match_players mp ON mp.match_id = m.id 
             JOIN sessions s ON s.id = m.session_id 
             WHERE (SELECT GROUP_CONCAT(p2.name, ' & ') 
                    FROM match_players mp2 
                    JOIN players p2 ON p2.id = mp2.player_id 
                    WHERE mp2.match_id = m.id AND mp2.team = mp.team 
                    ORDER BY p2.name) = ?1 
               AND m.winner IS NULL 
               AND DATE(s.started_at) = DATE(?2)",
            (&team_key, date),
            |r| r.get(0),
        )?;

        team_stats.insert(team_key, TeamDailyStats {
            matches,
            wins,
            losses,
            draws,
        });
    }

    Ok(DailySummary {
        date: date.to_string(),
        session_count,
        match_count,
        total_duration_s,
        player_stats,
        team_stats,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn setup_test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();

        conn.execute_batch(
            r#"
            CREATE TABLE players (
                id   INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE
            );

            CREATE TABLE sessions (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                started_at  TEXT NOT NULL,
                duration_s  INTEGER
            );

            CREATE TABLE session_players (
                session_id INTEGER NOT NULL,
                player_id  INTEGER NOT NULL,
                team        INTEGER NOT NULL,
                PRIMARY KEY (session_id, player_id, team),
                FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
                FOREIGN KEY (player_id)  REFERENCES players(id)
            );

            CREATE TABLE matches (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id  INTEGER NOT NULL,
                team1_score INTEGER,
                team2_score INTEGER,
                winner      INTEGER,
                FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE
            );

            CREATE TABLE match_players (
                match_id    INTEGER NOT NULL,
                player_id   INTEGER NOT NULL,
                team        INTEGER NOT NULL,
                PRIMARY KEY (match_id, player_id),
                FOREIGN KEY (match_id)  REFERENCES matches(id) ON DELETE CASCADE,
                FOREIGN KEY (player_id) REFERENCES players(id)
            );

            CREATE TABLE match_ratings (
                match_id    INTEGER NOT NULL,
                player_id   INTEGER NOT NULL,
                rating      REAL NOT NULL,
                PRIMARY KEY (match_id, player_id),
                FOREIGN KEY (match_id)  REFERENCES matches(id) ON DELETE CASCADE,
                FOREIGN KEY (player_id) REFERENCES players(id)
            );
            "#,
        ).unwrap();

        conn
    }

    #[test]
    fn test_empty_day() {
        let conn = setup_test_db();

        let result = get_daily_summary(&conn, "2024-01-15");

        assert!(result.is_ok());
        let summary = result.unwrap();

        assert_eq!(summary.date, "2024-01-15");
        assert_eq!(summary.session_count, 0);
        assert_eq!(summary.match_count, 0);
        assert_eq!(summary.total_duration_s, 0);
        assert!(summary.player_stats.is_empty());
        assert!(summary.team_stats.is_empty());
    }
}
