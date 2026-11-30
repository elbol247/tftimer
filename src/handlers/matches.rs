use super::*;

#[utoipa::path(
    post,
    path = "/sessions/{id}/matches",
    params(("id" = i64, Path, description = "Session id")),
    request_body = CreateMatch,
    responses(
        (status = 201, description = "Created", body = CreateMatchResponse),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn create_match(path: web::Path<i64>, data: web::Json<CreateMatch>) -> Result<HttpResponse, ApiError> {
    let session_id = path.into_inner();
    let body = data.into_inner();

    // Teams are optional - if not specified, the session defaults are used.
    validate_match_input(&body.team1, &body.team2, &body.score, body.winner)?;

    let mut conn = connect()?;

    if !crate::db::session_exists(&conn, session_id).ctx("Failed to look up session")? {
        return Err(ApiError::NotFound(format!("Session #{session_id} does not exist.")));
    }

    // A side left out comes from the current lineup; refuse if that would
    // leave a team with nobody on it.
    let lineup = crate::lineup::get_lineup(&conn, session_id).ctx("Failed to load lineup")?;
    if crate::lineup::resolve_teams(&lineup, &body.team1, &body.team2).is_none() {
        return Err(ApiError::BadRequest(
            "A team would have no players. Send both teams, or fix the session's lineup.".into(),
        ));
    }

    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };

    let id = write_and_rerate(&mut conn, |tx| {
        crate::models::insert_match(tx, session_id, &body.team1, &body.team2, t1s, t2s, body.winner)
    })
    .ctx("Failed to create match")?;
    Ok(HttpResponse::Created().json(CreateMatchResponse {
        id,
        session_id,
        team1: body.team1,
        team2: body.team2,
        score: body.score,
        winner: body.winner,
    }))
}

// ---------------------------------------------------------------------------
// Match write helpers
// ---------------------------------------------------------------------------

/// Run a match write and the full Elo recalculation in ONE transaction, so a
/// match is never saved without its ratings (or vice versa), and a failure
/// leaves the database exactly as it was.
fn write_and_rerate<T>(
    conn: &mut Connection,
    write: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> rusqlite::Result<T> {
    let tx = conn.transaction()?;
    let out = write(&tx)?;
    crate::elo::recalculate_in(&tx)?;
    tx.commit()?;
    Ok(out)
}

/// 404 unless `match_id` exists AND belongs to `session_id`.
fn check_match_in_session(conn: &Connection, session_id: i64, match_id: i64) -> Result<(), ApiError> {
    match crate::models::match_session_id(conn, match_id).ctx("Failed to look up match")? {
        Some(s) if s == session_id => Ok(()),
        _ => Err(ApiError::NotFound(format!(
            "Match #{match_id} does not exist in session #{session_id}."
        ))),
    }
}

/// Validate a lineup: both teams non-empty, plus the match-team rules
/// (valid names, nobody on both sides or listed twice).
pub(super) fn validate_lineup(team1: &[String], team2: &[String]) -> Result<(), ApiError> {
    for (label, team) in [("team1", team1), ("team2", team2)] {
        if team.is_empty() {
            return Err(ApiError::BadRequest(format!("Provide at least one player in {label}.")));
        }
    }
    validate_match_input(team1, team2, &None, None)
}

/// Validate a create/update match request: player names, no player on both
/// teams (or listed twice), non-negative scores, and winner ∈ {1, 2}.
fn validate_match_input(
    team1: &[String],
    team2: &[String],
    score: &Option<MatchScore>,
    winner: Option<i64>,
) -> Result<(), ApiError> {
    validate_team_names(team1)?;
    validate_team_names(team2)?;

    // Player lookup is case-insensitive, so duplicates are too. Without this,
    // a duplicate would be silently dropped by INSERT OR IGNORE.
    let mut seen = std::collections::HashSet::new();
    for name in team1.iter().chain(team2) {
        if !seen.insert(name.trim().to_lowercase()) {
            return Err(ApiError::BadRequest(format!(
                "Player '{}' appears more than once in the match",
                name.trim()
            )));
        }
    }

    if let Some(s) = score
        && (s.team1.is_some_and(|v| v < 0) || s.team2.is_some_and(|v| v < 0))
    {
        return Err(ApiError::BadRequest("Scores cannot be negative".into()));
    }

    if let Some(w) = winner {
        if w != 1 && w != 2 {
            return Err(ApiError::BadRequest("winner must be 1, 2, or omitted for a draw".into()));
        }
        if let Some(MatchScore { team1: Some(a), team2: Some(b) }) = score {
            let consistent = if w == 1 { a > b } else { b > a };
            if !consistent {
                return Err(ApiError::BadRequest("winner contradicts the score".into()));
            }
        }
    }
    Ok(())
}

#[utoipa::path(
    delete,
    path = "/sessions/{session_id}/matches/{match_id}",
    params(
        ("session_id" = i64, Path, description = "Session id"),
        ("match_id" = i64, Path, description = "Match id"),
    ),
    responses(
        (status = 200, description = "Match deleted", body = serde_json::Value),
        (status = 404, description = "Session or match not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn delete_match(
    path: web::Path<(i64, i64)>,
) -> Result<HttpResponse, ApiError> {
    let (session_id, match_id) = path.into_inner();
    let mut conn = connect()?;

    check_match_in_session(&conn, session_id, match_id)?;

    let deleted = write_and_rerate(&mut conn, |tx| crate::models::delete_match(tx, match_id))
        .ctx("Failed to delete match")?;
    Ok(HttpResponse::Ok().json(serde_json::json!({
        "success": true,
        "deleted": deleted
    })))
}

#[utoipa::path(
    put,
    path = "/sessions/{session_id}/matches/{match_id}",
    params(
        ("session_id" = i64, Path, description = "Session id"),
        ("match_id" = i64, Path, description = "Match id"),
    ),
    request_body = UpdateMatch,
    responses(
        (status = 200, description = "Match updated", body = MatchView),
        (status = 404, description = "Session or match not found", body = ErrorResponse),
        (status = 400, description = "Bad request (invalid input)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn update_match(
    path: web::Path<(i64, i64)>,
    data: web::Json<UpdateMatch>,
) -> Result<HttpResponse, ApiError> {
    let (session_id, match_id) = path.into_inner();
    let body = data.into_inner();

    validate_match_input(&body.team1, &body.team2, &body.score, body.winner)?;

    let mut conn = connect()?;

    check_match_in_session(&conn, session_id, match_id)?;

    let (t1s, t2s) = match &body.score {
        Some(s) => (s.team1, s.team2),
        None => (None, None),
    };

    // Scores/winner are always overwritten (omitted = NULL = draw/unknown);
    // a team's roster is only replaced when that team is provided.
    write_and_rerate(&mut conn, |tx| {
        crate::models::update_match(tx, match_id, t1s, t2s, body.winner)?;
        crate::models::replace_match_teams(tx, match_id, &body.team1, &body.team2)
    })
    .ctx("Failed to update match")?;

    let matches = crate::models::get_matches_for_session(&conn, session_id)
        .ctx("Match updated but could not be reloaded")?;
    let m = matches.into_iter().find(|m| m.id == match_id).ok_or_else(|| {
        ApiError::NotFound(format!("Match #{match_id} does not exist in session #{session_id}."))
    })?;
    let win_prob = crate::elo::session_win_probabilities(&conn, session_id)
        .ctx("Match updated but could not be reloaded")?
        .get(&match_id)
        .copied();
    Ok(HttpResponse::Ok().json(match_view(&m, win_prob)))
}


#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::http::StatusCode;
    use actix_web::ResponseError;


    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn validate_lineup_rejects_empty_team() {
        assert_eq!(validate_lineup(&[], &s(&["B"])).unwrap_err().status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(validate_lineup(&s(&["A"]), &[]).unwrap_err().status_code(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn validate_lineup_rejects_player_on_both_sides() {
        let err = validate_lineup(&s(&["Alice"]), &s(&["alice"])).unwrap_err();
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn validate_lineup_accepts_valid() {
        assert!(validate_lineup(&s(&["A", "B"]), &s(&["C"])).is_ok());
    }

    fn ms(a: Option<i64>, b: Option<i64>) -> Option<MatchScore> {
        Some(MatchScore { team1: a, team2: b })
    }

    fn check_winner(score: Option<MatchScore>, winner: Option<i64>) -> bool {
        validate_match_input(&s(&["A"]), &s(&["B"]), &score, winner).is_ok()
    }

    #[test]
    fn winner_must_not_contradict_score() {
        assert!(!check_winner(ms(Some(3), Some(10)), Some(1)));
        assert!(!check_winner(ms(Some(10), Some(3)), Some(2)));
        assert!(!check_winner(ms(Some(5), Some(5)), Some(1)));
        assert!(check_winner(ms(Some(10), Some(3)), Some(1)));
        assert!(check_winner(ms(Some(3), Some(10)), Some(2)));
        assert!(check_winner(ms(Some(6), Some(3)), None));
        assert!(check_winner(ms(Some(3), None), Some(2)));
        assert!(check_winner(None, Some(1)));
    }
}
