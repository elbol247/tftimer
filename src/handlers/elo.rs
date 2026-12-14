use super::*;
use rusqlite::OptionalExtension;

#[utoipa::path(
    get,
    path = "/sessions/{session_id}/ratings",
    params(
        ("session_id" = i64, Path, description = "Session id")
    ),
    responses(
        (status = 200, description = "Ratings for all matches in session, in the Elo the session shows: its season's Elo, or global Elo for a session before the first season", body = MatchRatings),
        (status = 404, description = "Session not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn get_session_ratings(path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    let session_id = path.into_inner();
    let ratings = blocking(move || {
        let conn = connect()?;
        if !crate::db::session_exists(&conn, session_id).ctx("Failed to look up session")? {
            return Err(ApiError::NotFound(format!("Session #{session_id} not found.")));
        }
        crate::elo::session_match_ratings(&conn, session_id).ctx("Failed to get match ratings")
    })
    .await?;
    Ok(HttpResponse::Ok().json(ratings))
}


// Elo ratings endpoints
#[utoipa::path(
    get,
    path = "/elo/ratings",
    params(EloRatingsQuery),
    responses(
        (status = 200, description = "Current Elo ratings (global, or a competition's own)", body = EloStats),
        (status = 404, description = "Unknown competition", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_ratings_handler(query: web::Query<EloRatingsQuery>) -> Result<HttpResponse, ApiError> {
    let competition = query.competition;
    let stats = blocking(move || {
        let conn = connect()?;
        let scope = resolve_scope(&conn, competition)?;
        let mut stats = crate::elo::get_elo_stats(&conn).ctx("Failed to read ratings")?;
        if let Some(sc) = &scope {
            stats.ratings = crate::elo::competition_ratings(&conn, &sc.session_ids)
                .ctx("Failed to compute competition ratings")?;
        }
        Ok(stats)
    })
    .await?;
    Ok(HttpResponse::Ok().json(stats))
}

#[utoipa::path(
    post,
    path = "/elo/recalculate",
    security(("api_key" = [])),
    responses(
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 200, description = "Ratings recomputed from match history", body = EloStats),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn recalculate_ratings(user: AuthUser) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let stats = blocking(|| {
        let mut conn = connect()?;
        crate::elo::recalculate_and_save_ratings(&mut conn).ctx("Failed to recalculate ratings")?;
        crate::elo::get_elo_stats(&conn).ctx("Failed to read ratings")
    })
    .await?;
    Ok(HttpResponse::Ok().json(stats))
}

#[utoipa::path(
    get,
    path = "/elo/ratings/{match_id}",
    params(
        ("match_id" = i64, Path, description = "Match ID")
    ),
    responses(
        (status = 200, description = "Rating snapshots for a match, in the Elo its session shows (season Elo, or global before the first season)", body = MatchRatingsResponse),
        (status = 404, description = "Match not found"),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_match_ratings_handler(
    path: web::Path<i64>,
) -> Result<HttpResponse, ApiError> {
    let match_id = path.into_inner();
    let ratings = blocking(move || {
        let conn = connect()?;
        let session_id: i64 = conn
            .query_row("SELECT session_id FROM matches WHERE id = ?1", [match_id], |r| r.get(0))
            .optional()
            .ctx("Failed to look up match")?
            .ok_or_else(|| ApiError::NotFound(format!("Match {match_id} not found")))?;
        Ok(crate::elo::session_match_ratings(&conn, session_id)
            .ctx("Failed to get match ratings")?
            .remove(&match_id)
            .unwrap_or_default())
    })
    .await?;
    Ok(HttpResponse::Ok().json(MatchRatingsResponse {
        match_id,
        ratings: ratings.into_iter().map(|r| models::MatchRating {
            match_id: r.match_id,
            player: r.player,
            rating: r.rating,
            rating_before: r.rating_before,
        }).collect(),
    }))
}

#[utoipa::path(
    post,
    path = "/elo/predict",
    request_body = EloPredictRequest,
    responses(
        (status = 200, description = "Match prediction", body = EloPrediction),
        (status = 400, description = "Empty team or unknown player id", body = ErrorResponse),
        (status = 404, description = "Unknown session_id", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn elo_predict_handler(
    web::Json(predict_req): web::Json<EloPredictRequest>,
) -> Result<HttpResponse, ApiError> {
    let prediction = blocking(move || {
        let conn = connect()?;
        match predict_req.session_id {
            None => crate::elo::predict_match(&conn, &predict_req.team1, &predict_req.team2),
            Some(sid) => {
                if !crate::db::session_exists(&conn, sid).ctx("Failed to look up session")? {
                    return Err(ApiError::NotFound(format!("Session #{sid} not found.")));
                }
                crate::elo::predict_for_session(&conn, sid, &predict_req.team1, &predict_req.team2)
            }
        }
        .ctx("Prediction failed")
    })
    .await?;
    match prediction {
        crate::elo::Prediction::Probabilities(prob_t1, prob_t2) => Ok(HttpResponse::Ok().json(EloPrediction {
            team1_win_prob: prob_t1,
            team2_win_prob: prob_t2,
        })),
        crate::elo::Prediction::Invalid(msg) => Err(ApiError::BadRequest(msg)),
    }
}

/// Request body for Elo prediction
#[derive(Debug, Deserialize, ToSchema)]
pub struct EloPredictRequest {
    team1: Vec<i64>,  // player IDs
    team2: Vec<i64>,  // player IDs
    /// Predict for a match in this session, with the Elo the session shows
    /// (its season's, or global before the first season). Omitted: global Elo.
    #[serde(default)]
    session_id: Option<i64>,
}

/// Response for Elo prediction
#[derive(Debug, Serialize, ToSchema)]
pub struct EloPrediction {
    team1_win_prob: f64,
    team2_win_prob: f64,
}

/// Response for historical match ratings
#[derive(Debug, Serialize, ToSchema)]
pub struct MatchRatingsResponse {
    match_id: i64,
    ratings: Vec<crate::models::MatchRating>,
}

