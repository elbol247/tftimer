use super::*;

#[utoipa::path(
    get,
    path = "/players",
    responses(
        (status = 200, description = "List of players", body = [Player]),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn list_players() -> Result<HttpResponse, ApiError> {
    let conn = connect()?;
    let players = models_list_players(&conn).ctx("Failed to list players")?;
    Ok(HttpResponse::Ok().json(players.iter().map(player_view).collect::<Vec<Player>>()))
}


// ---------------------------------------------------------------------------
// Player details endpoint
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerDetailView {
    pub player: Player,
    pub total_sessions: i64,
    pub total_play_time: String,
    pub total_matches: i64,
    pub wins: i64,
    pub losses: i64,
    pub draws: i64,
    pub win_pct: String,
    pub current_elo: Option<f64>,
    pub matches: Vec<PlayerMatchView>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerMatchView {
    pub match_id: i64,
    pub session_id: i64,
    pub date: String,
    pub team: i64,
    pub current_player_first: String,  // Current player + teammates, with current player first
    pub opponent_team_name: String,
    pub score_for: Option<i64>,
    pub score_against: Option<i64>,
    pub winner: Option<i64>,
    pub rating_before: Option<f64>,
    pub rating_after: Option<f64>,
    pub win_probability: f64,  // Win probability for current player's team (0-100)
}

#[utoipa::path(
    get,
    path = "/players/{id}",
    params(("id" = i64, Path, description = "Player id")),
    responses(
        (status = 200, description = "Player details", body = PlayerDetailView),
        (status = 404, description = "Player not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn get_player(path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    let player_id = path.into_inner();
    let conn = connect()?;

    // Get player info
    let player: Option<Player> = conn.query_row(
        "SELECT id, name FROM players WHERE id = ?1",
        [player_id],
        |row| Ok(Player {
            id: row.get(0).unwrap_or(0),
            name: row.get(1).unwrap_or_default(),
        }),
    ).ok();
    
    let Some(player) = player else {
        return Err(ApiError::NotFound(format!("Player #{player_id} not found.")));
    };
    
    // Calculate player stats
    let stats = player_full_stats(&conn, None, Some(&player.name), None)
        .ok()
        .and_then(|s| s.first().cloned());
    
    let (total_sessions, total_play_time, total_matches, wins, losses, draws, win_pct) = if let Some(s) = &stats {
        (s.sessions, fmt_duration(Some(s.total_s)), s.matches, s.wins, s.losses, s.draws,
         if s.wins + s.losses > 0 {
             format!("{:.0}", (s.wins as f64 / (s.wins + s.losses) as f64) * 100.0)
         } else {
             "-".to_string()
         })
    } else {
        (0, "0s".to_string(), 0, 0, 0, 0, "-".to_string())
    };
    
    // Get current Elo rating
    let current_elo = crate::elo::get_elo_ratings(&conn).unwrap_or_default()
        .iter()
        .find(|r| r.player.id == player_id)
        .map(|r| r.rating);

    let matches_with_ratings =
        player_match_history(&conn, player_id).ctx("Failed to load match history")?;

    Ok(HttpResponse::Ok().json(PlayerDetailView {
        player,
        total_sessions,
        total_play_time,
        total_matches,
        wins,
        losses,
        draws,
        win_pct,
        current_elo,
        matches: matches_with_ratings,
    }))
}

/// (match_id, session_id, team1_score, team2_score, winner, team, started_at)
type MatchRow = (i64, i64, Option<i64>, Option<i64>, Option<i64>, i64, String);

/// A player's match history, newest first, with Elo before/after and the
/// pre-match win probability. Uses three queries total regardless of how many
/// matches the player has played.
fn player_match_history(conn: &Connection, player_id: i64) -> rusqlite::Result<Vec<PlayerMatchView>> {
    use std::collections::HashMap;

    let matches: Vec<MatchRow> = conn
        .prepare(
            "SELECT m.id, m.session_id, m.team1_score, m.team2_score, m.winner, mp.team, s.started_at
             FROM matches m
             JOIN match_players mp ON m.id = mp.match_id
             JOIN sessions s ON s.id = m.session_id
             WHERE mp.player_id = ?1
             ORDER BY s.started_at DESC, m.id DESC",
        )?
        .query_map([player_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
        })?
        .collect::<rusqlite::Result<_>>()?;

    // Everyone who played in any of this player's matches: match_id -> [(player_id, team, name)]
    let mut rosters: HashMap<i64, Vec<(i64, i64, String)>> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT mp.match_id, mp.player_id, mp.team, p.name
             FROM match_players mp
             JOIN players p ON p.id = mp.player_id
             WHERE mp.match_id IN (SELECT match_id FROM match_players WHERE player_id = ?1)
             ORDER BY mp.match_id, mp.team, mp.player_id",
        )?;
        let rows = stmt.query_map([player_id], |r| {
            Ok((r.get::<_, i64>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        for row in rows {
            let (match_id, entry) = row?;
            rosters.entry(match_id).or_default().push(entry);
        }
    }

    // (match_id, player_id) -> (rating_before, rating_after). LAG runs over the
    // whole history before filtering so ratings carry across sessions.
    let mut snapshots: HashMap<(i64, i64), (f64, f64)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "WITH rated AS (
                 SELECT player_id, match_id, rating,
                        LAG(rating) OVER (PARTITION BY player_id ORDER BY match_id) AS rating_before
                 FROM match_ratings
             )
             SELECT match_id, player_id, rating, rating_before FROM rated
             WHERE match_id IN (SELECT match_id FROM match_players WHERE player_id = ?1)",
        )?;
        let rows = stmt.query_map([player_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?, r.get::<_, Option<f64>>(3)?))
        })?;
        for row in rows {
            let (match_id, pid, after, before) = row?;
            snapshots.insert((match_id, pid), (before.unwrap_or(crate::elo::INITIAL_RATING), after));
        }
    }

    let empty = Vec::new();
    let mut out = Vec::with_capacity(matches.len());
    for (match_id, session_id, t1_score, t2_score, winner, team, date_str) in matches {
        let (score_for, score_against) = if team == 1 { (t1_score, t2_score) } else { (t2_score, t1_score) };
        let date = NaiveDateTime::parse_from_str(&date_str, "%Y-%m-%d %H:%M:%S")
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|_| date_str.clone());

        let roster = rosters.get(&match_id).unwrap_or(&empty);

        // Current player first, then teammates.
        let mut own: Vec<&(i64, i64, String)> = roster.iter().filter(|p| p.1 == team).collect();
        if let Some(pos) = own.iter().position(|p| p.0 == player_id) {
            let me = own.remove(pos);
            own.insert(0, me);
        }
        let current_player_first = own.iter().map(|p| p.2.as_str()).collect::<Vec<_>>().join(", ");
        let opponent_team_name = roster
            .iter()
            .filter(|p| p.1 != team)
            .map(|p| p.2.as_str())
            .collect::<Vec<_>>()
            .join(", ");

        let (rating_before, rating_after) = snapshots
            .get(&(match_id, player_id))
            .map(|&(b, a)| (Some(b), Some(a)))
            .unwrap_or((None, None));

        // Win probability from the pre-match ratings of both teams.
        let avg_before = |same_team: bool| {
            let v: Vec<f64> = roster
                .iter()
                .filter(|p| (p.1 == team) == same_team)
                .filter_map(|p| snapshots.get(&(match_id, p.0)).map(|s| s.0))
                .collect();
            (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
        };
        let win_probability = match (avg_before(true), avg_before(false)) {
            (Some(us), Some(them)) => 100.0 / (1.0 + 10.0f64.powf((them - us) / 400.0)),
            _ => 50.0,
        };

        out.push(PlayerMatchView {
            match_id,
            session_id,
            date,
            team,
            current_player_first,
            opponent_team_name,
            score_for,
            score_against,
            winner,
            rating_before,
            rating_after,
            win_probability,
        });
    }
    Ok(out)
}

