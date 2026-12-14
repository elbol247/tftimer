use super::*;

#[utoipa::path(
    get,
    path = "/stats",
    params(StatsQuery),
    responses(
        (status = 200, description = "Leaderboard", body = PlayerStatsResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn player_stats(query: web::Query<StatsQuery>) -> Result<HttpResponse, ApiError> {
    let query = query.into_inner();
    let resp = blocking(move || player_stats_response(&query)).await?;
    Ok(HttpResponse::Ok().json(resp))
}

fn player_stats_response(query: &StatsQuery) -> Result<PlayerStatsResponse, ApiError> {
    let range = resolve_range(query.range.as_deref().unwrap_or("")).map_err(ApiError::BadRequest)?;
    let conn = connect()?;
    let scope = resolve_scope(&conn, query.competition)?;
    let mut stats = player_full_stats(&conn, range.clone(), query.player.as_deref(), scope.as_ref())
        .ctx("Failed to compute stats")?;

    // Ratings for the Elo column and the "elo" sort: the competition's own Elo
    // when scoped, otherwise current global Elo.
    let rating_map: std::collections::HashMap<i64, f64> = match &scope {
        Some(sc) => sc.ratings.clone(),
        None => crate::elo::get_elo_ratings(&conn)
            .unwrap_or_default()
            .iter()
            .map(|r| (r.player.id, r.rating))
            .collect(),
    };

    sort_player_stats(&mut stats, query.by.as_deref(), &rating_map);

    let rows: Vec<PlayerStatRow> = stats
        .into_iter()
        // Scoped leaderboards list only players who played in the competition.
        .filter(|s| if scope.is_some() { s.matches > 0 } else { s.total_s > 0 || s.matches > 0 })
        .map(|s| {
            let decided = s.wins + s.losses;
            let win_pct = if decided > 0 {
                format!("{:.0}", (s.wins as f64 / decided as f64) * 100.0)
            } else {
                "-".to_string()
            };
            // Get current Elo rating for this player
            let elo_rating = rating_map.get(&s.player.id).copied();
            PlayerStatRow {
                player: player_view(&s.player),
                sessions: s.sessions,
                total_s: s.total_s,
                play_time: fmt_duration(Some(s.total_s)),
                matches: s.matches,
                wins: s.wins,
                losses: s.losses,
                draws: s.draws,
                win_pct,
                elo_rating,
                score_for: s.score_for,
                score_against: s.score_against,
                score_ratio: goal_ratio(s.score_for, s.score_against),
            }
        })
        .collect();

    let label = range
        .as_ref()
        .map(|(f, t)| format!("{f} .. {t}"))
        .unwrap_or_default();

    Ok(PlayerStatsResponse {
        range: label,
        count: rows.len(),
        players: rows,
        competition: scope.map(|sc| sc.competition),
    })
}

#[utoipa::path(
    get,
    path = "/stats/global",
    params(StatsQuery),
    responses(
        (status = 200, description = "Global stats", body = GlobalStatsResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn global_stats(query: web::Query<StatsQuery>) -> Result<HttpResponse, ApiError> {
    let query = query.into_inner();
    let resp = blocking(move || global_stats_response(&query)).await?;
    Ok(HttpResponse::Ok().json(resp))
}

fn global_stats_response(query: &StatsQuery) -> Result<GlobalStatsResponse, ApiError> {
    let range = resolve_range(query.range.as_deref().unwrap_or("")).map_err(ApiError::BadRequest)?;
    let conn = connect()?;
    let scope = resolve_scope(&conn, query.competition)?;
    let g = models_global_stats(&conn, range.clone(), scope.as_ref())
        .ctx("Failed to compute global stats")?;
    let label = range
        .as_ref()
        .map(|(f, t)| format!("{f} .. {t}"))
        .unwrap_or_default();
    Ok(GlobalStatsResponse {
        competition: scope.map(|sc| sc.competition),
        range: label,
        sessions: g.sessions,
        matches: g.matches,
        players: g.players,
        total_play_s: g.total_play_s,
        total_play_time: fmt_duration(Some(g.total_play_s)),
        avg_session_s: g.avg_session_s.round() as i64,
        avg_session_time: fmt_duration(Some(g.avg_session_s.round() as i64)),
        avg_match_s: g.avg_match_s.round() as i64,
        avg_match_time: fmt_duration(Some(g.avg_match_s.round() as i64)),
        longest_session_s: g.longest_session_s,
        longest_session_time: fmt_duration(Some(g.longest_session_s)),
    })
}

/// Goals for divided by goals against; `None` when nothing was conceded
/// (the UI shows "∞" or "-" for those).
fn goal_ratio(score_for: i64, score_against: i64) -> Option<f64> {
    (score_against > 0).then(|| score_for as f64 / score_against as f64)
}

/// Order the player leaderboard. `by`: `elo` (default), `wins` (keeps the
/// SQL order: wins, win %, time) or `time`.
fn sort_player_stats(
    stats: &mut [crate::models::PlayerStat],
    by: Option<&str>,
    rating_map: &std::collections::HashMap<i64, f64>,
) {
    match by.unwrap_or("elo") {
        "time" => stats.sort_by(|a, b| {
            b.total_s
                .cmp(&a.total_s)
                .then_with(|| a.player.name.cmp(&b.player.name))
        }),
        "elo" => stats.sort_by(|a, b| {
            let ra = rating_map.get(&a.player.id).copied();
            let rb = rating_map.get(&b.player.id).copied();
            // Descending by rating; players without a rating sort last.
            match (ra, rb) {
                (Some(x), Some(y)) => y
                    .partial_cmp(&x)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.player.name.cmp(&b.player.name)),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => a.player.name.cmp(&b.player.name),
            }
        }),
        _ => {} // "wins": keep the SQL ordering (wins, win %, play time)
    }
}

/// Order the team leaderboard. `by`: `wins` (default; keeps the SQL order,
/// which is win % then goal difference), `elo` or `time` (matches played).
fn sort_team_stats(stats: &mut [TeamStat], by: Option<&str>) {
    match by.unwrap_or("wins") {
        "elo" => stats.sort_by(|a, b| {
            b.elo_rating
                .partial_cmp(&a.elo_rating)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.team_name.cmp(&b.team_name))
        }),
        "time" => stats.sort_by(|a, b| {
            b.matches
                .cmp(&a.matches)
                .then_with(|| a.team_name.cmp(&b.team_name))
        }),
        _ => {} // "wins": keep the SQL ordering (win %, goal difference)
    }
}

#[utoipa::path(
    get,
    path = "/stats/teams",
    params(StatsQuery),
    responses(
        (status = 200, description = "Team leaderboard", body = TeamStatsResponse),
        (status = 404, description = "Unknown competition", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn team_stats_handler(query: web::Query<StatsQuery>) -> Result<HttpResponse, ApiError> {
    let query = query.into_inner();
    let resp = blocking(move || team_stats_handler_response(&query)).await?;
    Ok(HttpResponse::Ok().json(resp))
}

fn team_stats_handler_response(query: &StatsQuery) -> Result<TeamStatsResponse, ApiError> {
    let range = resolve_range(query.range.as_deref().unwrap_or("")).map_err(ApiError::BadRequest)?;
    let min_matches = query.min_matches.unwrap_or(0);
    let team_player = query.team_player.as_deref();
    let conn = connect()?;

    let scope = resolve_scope(&conn, query.competition)?;
    let stats = crate::models::team_stats(&conn, None, team_player, scope.as_ref(), range.as_ref())
        .ctx("Failed to compute team stats")?;
    
    // Filter teams by minimum matches
    let mut stats: Vec<TeamStat> = stats
        .into_iter()
        .filter(|s| s.matches >= min_matches)
        .collect();
    
    sort_team_stats(&mut stats, query.by.as_deref());
    
    let rows: Vec<TeamStatRow> = stats
        .into_iter()
        .map(|s| {
            let decided = s.wins + s.losses;
            let win_pct = if decided > 0 {
                format!("{:.0}", s.win_pct * 100.0)
            } else {
                "-".to_string()
            };
            TeamStatRow {
                team_id: s.team_id,
                team_name: s.team_name,
                matches: s.matches,
                wins: s.wins,
                losses: s.losses,
                draws: s.draws,
                win_pct,
                total_score_for: s.total_score_for,
                total_score_against: s.total_score_against,
                score_ratio: goal_ratio(s.total_score_for, s.total_score_against),
                elo_rating: s.elo_rating,
            }
        })
        .collect();

    let label = range
        .as_ref()
        .map(|(f, t)| format!("{f} .. {t}"))
        .unwrap_or_default();

    Ok(TeamStatsResponse {
        range: label,
        count: rows.len(),
        teams: rows,
        competition: scope.map(|sc| sc.competition),
    })
}


#[cfg(test)]
mod test_stats_sort {
    use super::*;
    use crate::models::PlayerStat;
    use std::collections::HashMap;

    fn player(id: i64, name: &str) -> PlayerStat {
        PlayerStat {
            player: Player { id, name: name.into() },
            sessions: 1,
            total_s: 60,
            matches: 1,
            wins: 0,
            losses: 0,
            draws: 0,
            score_for: 0,
            score_against: 0,
        }
    }

    fn team(id: i64, name: &str, elo: f64) -> TeamStat {
        TeamStat {
            team_id: id,
            team_name: name.into(),
            matches: 1,
            wins: 0,
            losses: 0,
            draws: 0,
            win_pct: 0.0,
            total_score_for: 0,
            total_score_against: 0,
            score_diff: 0,
            elo_rating: elo,
        }
    }

    #[test]
    fn goal_ratio_divides_for_by_against() {
        assert_eq!(goal_ratio(60, 48), Some(1.25));
        assert_eq!(goal_ratio(5, 0), None);
        assert_eq!(goal_ratio(0, 0), None);
        assert_eq!(goal_ratio(0, 7), Some(0.0));
    }

    fn player_input() -> (Vec<PlayerStat>, HashMap<i64, f64>) {
        let stats = vec![player(1, "A"), player(2, "B"), player(3, "C")];
        let ratings = HashMap::from([(1, 1100.0), (2, 1300.0)]);
        (stats, ratings)
    }

    fn names(stats: &[PlayerStat]) -> Vec<&str> {
        stats.iter().map(|s| s.player.name.as_str()).collect()
    }

    #[test]
    fn player_default_sort_is_elo() {
        let (mut stats, ratings) = player_input();
        sort_player_stats(&mut stats, None, &ratings);
        assert_eq!(names(&stats), ["B", "A", "C"]);
    }

    #[test]
    fn player_wins_sort_keeps_order() {
        let (mut stats, ratings) = player_input();
        sort_player_stats(&mut stats, Some("wins"), &ratings);
        assert_eq!(names(&stats), ["A", "B", "C"]);
    }

    #[test]
    fn team_default_sort_keeps_win_pct_order() {
        let tnames = |v: &[TeamStat]| v.iter().map(|t| t.team_name.clone()).collect::<Vec<_>>();
        // Default keeps the SQL order (win %); elo must be asked for.
        let mut stats = vec![team(1, "X", 1150.0), team(2, "Y", 1250.0)];
        sort_team_stats(&mut stats, None);
        assert_eq!(tnames(&stats), ["X", "Y"]);
        let mut stats = vec![team(1, "X", 1150.0), team(2, "Y", 1250.0)];
        sort_team_stats(&mut stats, Some("elo"));
        assert_eq!(tnames(&stats), ["Y", "X"]);
    }
}
