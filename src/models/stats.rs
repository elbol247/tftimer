//! Leaderboards and summaries: date ranges, player/global/team stats,
//! the daily summary types.

use super::*;
use rusqlite::Result;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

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
    use crate::db;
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
mod unicode_filter_tests {
    use super::*;
    use crate::db;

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
    use crate::db;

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
