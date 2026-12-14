use super::*;
use crate::position::Position;

#[utoipa::path(
    get,
    path = "/players",
    responses(
        (status = 200, description = "List of players", body = [PlayerListItem]),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn list_players() -> Result<HttpResponse, ApiError> {
    let conn = connect()?;
    let players = models_list_players(&conn).ctx("Failed to list players")?;
    let positions = models::player_positions(&conn).ctx("Failed to load positions")?;
    let mut last_played = models::player_last_played(&conn).ctx("Failed to load when players last played")?;
    let items: Vec<PlayerListItem> = players
        .iter()
        .map(|p| PlayerListItem {
            id: p.id,
            name: p.name.clone(),
            position: positions.get(&p.id).copied(),
            last_played: last_played.remove(&p.id),
        })
        .collect();
    Ok(HttpResponse::Ok().json(items))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerListItem {
    pub id: i64,
    pub name: String,
    /// Preferred position, if the player has set one.
    pub position: Option<Position>,
    /// Start time of the latest session the player took part in; null if none.
    pub last_played: Option<String>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SetPosition {
    /// The preferred position, or null to clear it.
    pub position: Option<Position>,
}

#[utoipa::path(
    put,
    path = "/players/{id}/position",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Player id")),
    request_body = SetPosition,
    responses(
        (status = 200, description = "Position saved", body = PlayerListItem),
        (status = 400, description = "Unknown position value", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Not an admin key and not the key's own player", body = ErrorResponse),
        (status = 404, description = "Player not found", body = ErrorResponse),
    )
)]
/// Set or clear a player's preferred position. Admins may set anyone's; any
/// other key only the player it is linked to.
pub async fn set_player_position(
    user: AuthUser,
    path: web::Path<i64>,
    data: web::Json<SetPosition>,
) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    let conn = connect()?;
    if !user.is_admin()
        && crate::auth::key_player_id(&conn, user.id).ctx("Failed to look up key")? != Some(id)
    {
        return Err(ApiError::Forbidden("You can only set your own player's position.".into()));
    }
    let Some(player) = models::get_player(&conn, id).ctx("Failed to look up player")? else {
        return Err(ApiError::NotFound(format!("Player #{id} not found.")));
    };
    models::set_player_position(&conn, id, data.position).ctx("Failed to save position")?;
    let last_played = models::player_last_played(&conn).ctx("Failed to load when players last played")?.remove(&id);
    Ok(HttpResponse::Ok().json(PlayerListItem { id, name: player.name, position: data.position, last_played }))
}


#[utoipa::path(
    get,
    path = "/players/{id}/head-to-head",
    params(("id" = i64, Path, description = "Player id")),
    responses(
        (status = 200, description = "Record with and against every player who shared a match, from this player's side", body = [models::HeadToHead]),
        (status = 404, description = "Player not found", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn head_to_head(path: web::Path<i64>) -> Result<HttpResponse, ApiError> {
    let id = path.into_inner();
    let rows = blocking(move || {
        let conn = connect()?;
        if models::get_player(&conn, id).ctx("Failed to look up player")?.is_none() {
            return Err(ApiError::NotFound(format!("Player #{id} not found.")));
        }
        models::head_to_head(&conn, id).ctx("Failed to load head-to-head")
    })
    .await?;
    Ok(HttpResponse::Ok().json(rows))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RenamePlayer {
    /// New name (1-50 characters, trimmed).
    pub name: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct MergePlayer {
    /// Id of the player that remains; the player in the path is merged into it.
    pub into: i64,
}

#[utoipa::path(
    patch,
    path = "/players/{id}",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Player id")),
    request_body = RenamePlayer,
    responses(
        (status = 200, description = "Renamed", body = Player),
        (status = 400, description = "Invalid name, or another player already has it (merge instead)", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 404, description = "Player not found", body = ErrorResponse),
    )
)]
/// Admin only. Rename a player; stats and Elo follow the player id, so
/// nothing else changes.
pub async fn rename_player(
    user: AuthUser,
    path: web::Path<i64>,
    data: web::Json<RenamePlayer>,
) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let id = path.into_inner();
    validate_player_name(&data.name)?;
    let conn = connect()?;
    match models::rename_player(&conn, id, &data.name).ctx("Failed to rename player")? {
        models::RenamePlayer::Renamed(p) => Ok(HttpResponse::Ok().json(p)),
        models::RenamePlayer::NotFound => Err(ApiError::NotFound(format!("Player #{id} not found."))),
        models::RenamePlayer::NameTaken(other) => Err(ApiError::BadRequest(format!(
            "Player '{}' (#{}) already exists. To combine the two, merge them instead.",
            other.name, other.id
        ))),
    }
}

#[utoipa::path(
    post,
    path = "/players/{id}/merge",
    security(("api_key" = [])),
    params(("id" = i64, Path, description = "Player to merge away (deleted afterwards)")),
    request_body = MergePlayer,
    responses(
        (status = 200, description = "Merged; returns the remaining player", body = Player),
        (status = 400, description = "Same player, or both played in the same match", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 404, description = "Player not found", body = ErrorResponse),
    )
)]
/// Admin only. Move all of a player's matches, sessions and key links onto
/// another player, delete the first one and recalculate Elo, in one
/// transaction. Typical use: a typo created a second player.
pub async fn merge_player(
    user: AuthUser,
    path: web::Path<i64>,
    data: web::Json<MergePlayer>,
) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let from = path.into_inner();
    let into = data.into;
    let mut conn = connect()?;
    // merge_players checks everything before its first write, so a refusal
    // leaves the data untouched (the re-rate then reproduces the same ratings).
    let outcome = super::matches::write_and_rerate(&mut conn, |tx| models::merge_players(tx, from, into))
        .ctx("Failed to merge players")?;
    match outcome {
        Ok(p) => Ok(HttpResponse::Ok().json(p)),
        Err(models::MergeRefused::SamePlayer) => {
            Err(ApiError::BadRequest("Cannot merge a player into itself.".into()))
        }
        Err(models::MergeRefused::NotFound(id)) => Err(ApiError::NotFound(format!("Player #{id} not found."))),
        Err(models::MergeRefused::InSameEvent(event)) => Err(ApiError::BadRequest(format!(
            "Both players are in event #{event}, so they can't be the same person. Change the event's teams first."
        ))),
        Err(models::MergeRefused::PlayedTogether(ids)) => {
            let list = ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ");
            Err(ApiError::BadRequest(format!(
                "These players played in the same match ({list}), so they can't be the same person. Fix those matches first."
            )))
        }
    }
}


// ---------------------------------------------------------------------------
// Player details endpoint
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
pub struct PlayerDetailView {
    pub player: Player,
    pub position: Option<Position>,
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
    let detail = blocking(move || player_detail(player_id)).await?;
    Ok(HttpResponse::Ok().json(detail))
}

fn player_detail(player_id: i64) -> Result<PlayerDetailView, ApiError> {
    let conn = connect()?;
    let player = models::get_player(&conn, player_id)
        .ctx("Failed to look up player")?
        .ok_or_else(|| ApiError::NotFound(format!("Player #{player_id} not found.")))?;

    let stats = player_full_stats(&conn, None, Some(&player.name), None)
        .ctx("Failed to compute stats")?
        .into_iter()
        .next();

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

    let current_elo = crate::elo::get_elo_ratings(&conn)
        .ctx("Failed to read ratings")?
        .into_iter()
        .find(|r| r.player.id == player_id)
        .map(|r| r.rating);

    let matches_with_ratings =
        player_match_history(&conn, player_id).ctx("Failed to load match history")?;

    let position = models::player_positions(&conn).ctx("Failed to load position")?.get(&player.id).copied();
    Ok(PlayerDetailView {
        player,
        position,
        total_sessions,
        total_play_time,
        total_matches,
        wins,
        losses,
        draws,
        win_pct,
        current_elo,
        matches: matches_with_ratings,
    })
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
            &format!(
                "WITH {}
             SELECT match_id, player_id, rating, rating_before FROM rated
             WHERE match_id IN (SELECT match_id FROM match_players WHERE player_id = ?1)",
                crate::elo::RATED_WITH_BEFORE_CTE,
            ),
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
            (Some(us), Some(them)) => 100.0 * crate::elo::expected_score(us, them),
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


#[cfg(test)]
mod tests {
    use crate::auth::{create_key, test_app, Role};
    use crate::db;
    use crate::models::{self, MergeRefused, RenamePlayer};
    use crate::position::Position;
    use actix_web::http::Method;
    use actix_web::{body::BoxBody, dev::ServiceResponse, test as awtest};
    use serde_json::{json, Value};

    async fn send(
        app: &impl actix_web::dev::Service<
            actix_http::Request,
            Response = ServiceResponse<BoxBody>,
            Error = actix_web::Error,
        >,
        method: Method,
        path: &str,
        key: Option<&str>,
        body: Value,
    ) -> (u16, Value) {
        let mut req = awtest::TestRequest::default()
            .method(method)
            .uri(path)
            .insert_header(("content-type", "application/json"))
            .set_payload(body.to_string());
        if let Some(k) = key {
            req = req.insert_header(("authorization", format!("Bearer {k}")));
        }
        let resp = awtest::call_service(app, req.to_request()).await;
        let status = resp.status().as_u16();
        let bytes = actix_web::body::to_bytes(resp.into_body()).await.unwrap_or_default();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Two players (Ann, Bob) via a session; returns (conn, ann_id, bob_id).
    fn seed(path: &std::path::Path) -> (rusqlite::Connection, i64, i64) {
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["Ann"]), &s(&["Bob"]), None).unwrap();
        let (a, b) = (id_of(&conn, "Ann"), id_of(&conn, "Bob"));
        (conn, a, b)
    }

    fn position_in_list(list: &Value, id: i64) -> Value {
        list.as_array().unwrap().iter().find(|p| p["id"] == id).unwrap()["position"].clone()
    }

    #[actix_web::test]
    async fn admin_sets_any_players_position() {
        let (_g, path) = db::test_env_db("pos_admin");
        let (conn, ann, _) = seed(&path);
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (s, v) = send(&app, Method::PUT, &format!("/players/{ann}/position"), Some(&ak), json!({"position": "both_attack"})).await;
        assert_eq!(s, 200);
        assert_eq!((&v["id"], &v["name"], &v["position"]), (&json!(ann), &json!("Ann"), &json!("both_attack")));
        assert!(v.as_object().unwrap().contains_key("last_played"));
        let (_, list) = send(&app, Method::GET, "/players", None, json!({})).await;
        assert_eq!(position_in_list(&list, ann), "both_attack");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn user_key_sets_only_its_linked_player() {
        let (_g, path) = db::test_env_db("pos_user");
        let (conn, ann, bob) = seed(&path);
        let (_, uk) = create_key(&conn, "U", Role::User, Some(ann)).unwrap();
        let app = test_app().await;
        let (s, _) = send(&app, Method::PUT, &format!("/players/{ann}/position"), Some(&uk), json!({"position": "defence"})).await;
        assert_eq!(s, 200);
        let (s, v) = send(&app, Method::PUT, &format!("/players/{bob}/position"), Some(&uk), json!({"position": "defence"})).await;
        assert_eq!(s, 403);
        assert_eq!(v["error"], "You can only set your own player's position.");
        let (_, list) = send(&app, Method::GET, "/players", None, json!({})).await;
        assert_eq!(position_in_list(&list, ann), "defence");
        assert_eq!(position_in_list(&list, bob), Value::Null);
        let (_, me) = send(&app, Method::GET, "/auth/me", Some(&uk), json!({})).await;
        assert_eq!(me["player_id"], ann);
        assert_eq!(me["name"], "U");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn user_key_without_player_gets_403() {
        let (_g, path) = db::test_env_db("pos_unlinked");
        let (conn, ann, _) = seed(&path);
        let (_, uk) = create_key(&conn, "U", Role::User, None).unwrap();
        let app = test_app().await;
        let (s, _) = send(&app, Method::PUT, &format!("/players/{ann}/position"), Some(&uk), json!({"position": "attack"})).await;
        assert_eq!(s, 403);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn position_requires_key() {
        let (_g, path) = db::test_env_db("pos_nokey");
        let (conn, ann, _) = seed(&path);
        let app = test_app().await;
        let (s, _) = send(&app, Method::PUT, &format!("/players/{ann}/position"), None, json!({"position": "attack"})).await;
        assert_eq!(s, 401);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn unknown_position_value_is_400() {
        let (_g, path) = db::test_env_db("pos_bad");
        let (conn, ann, _) = seed(&path);
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (s, _) = send(&app, Method::PUT, &format!("/players/{ann}/position"), Some(&ak), json!({"position": "goalie"})).await;
        assert_eq!(s, 400);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn position_for_unknown_player_is_404() {
        let (_g, path) = db::test_env_db("pos_404");
        let (conn, _, _) = seed(&path);
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (s, _) = send(&app, Method::PUT, "/players/9999/position", Some(&ak), json!({"position": "attack"})).await;
        assert_eq!(s, 404);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn null_clears_position() {
        let (_g, path) = db::test_env_db("pos_clear");
        let (conn, ann, _) = seed(&path);
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let app = test_app().await;
        let uri = format!("/players/{ann}/position");
        send(&app, Method::PUT, &uri, Some(&ak), json!({"position": "both"})).await;
        let (_, d) = send(&app, Method::GET, &format!("/players/{ann}"), None, json!({})).await;
        assert_eq!(d["position"], "both");
        let (s, _) = send(&app, Method::PUT, &uri, Some(&ak), json!({"position": null})).await;
        assert_eq!(s, 200);
        let (_, d) = send(&app, Method::GET, &format!("/players/{ann}"), None, json!({})).await;
        assert_eq!(d["position"], Value::Null);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_keeps_target_position_else_takes_source() {
        let (path, mut conn) = db::open_temp("merge_position");
        models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["Jhon"]), &s(&["Ann"]), None).unwrap();
        models::insert_session(&mut conn, "2026-12-02 18:00:00", None, &s(&["John"]), &s(&["Bob"]), None).unwrap();
        let (jhon, john, ann, bob) = (id_of(&conn, "Jhon"), id_of(&conn, "John"), id_of(&conn, "Ann"), id_of(&conn, "Bob"));
        // Target has none: takes the source's.
        models::set_player_position(&conn, jhon, Some(Position::Attack)).unwrap();
        models::merge_players(&conn, jhon, john).unwrap().unwrap();
        assert_eq!(models::player_positions(&conn).unwrap().get(&john), Some(&Position::Attack));
        // Target has one: keeps it.
        models::set_player_position(&conn, ann, Some(Position::Defence)).unwrap();
        models::set_player_position(&conn, bob, Some(Position::Both)).unwrap();
        models::merge_players(&conn, ann, bob).unwrap().unwrap();
        assert_eq!(models::player_positions(&conn).unwrap().get(&bob), Some(&Position::Both));
        assert!(!models::set_player_position(&conn, 9999, None).unwrap());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn id_of(conn: &rusqlite::Connection, name: &str) -> i64 {
        models::find_player_by_name(conn, name).unwrap().unwrap().id
    }

    #[test]
    fn rename_allows_case_change_and_refuses_clash() {
        let (path, mut conn) = crate::db::open_temp("rename_player");
        models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["Jhon"]), &s(&["Ann"]), None).unwrap();
        let jhon = id_of(&conn, "Jhon");
        let ann = id_of(&conn, "Ann");
        assert!(matches!(models::rename_player(&conn, jhon, " John ").unwrap(), RenamePlayer::Renamed(p) if p.name == "John"));
        assert!(matches!(models::rename_player(&conn, jhon, "JOHN").unwrap(), RenamePlayer::Renamed(_)));
        assert!(matches!(models::rename_player(&conn, jhon, "ann").unwrap(), RenamePlayer::NameTaken(p) if p.id == ann));
        assert_eq!(models::rename_player(&conn, 999, "X").unwrap(), RenamePlayer::NotFound);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_moves_everything_and_rerates() {
        let (path, mut conn) = crate::db::open_temp("merge_player");
        // Session 1: the typo "Jhon" plays; session 2: the real "John" plays.
        let s1 = models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["Jhon"]), &s(&["Ann"]), None).unwrap();
        let s2 = models::insert_session(&mut conn, "2026-12-02 18:00:00", None, &s(&["John"]), &s(&["Ann"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        models::insert_match(&tx, s1, &[], &[], Some(10), Some(2), Some(1)).unwrap();
        models::insert_match(&tx, s2, &[], &[], Some(10), Some(4), Some(1)).unwrap();
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
        let (jhon, john) = (id_of(&conn, "Jhon"), id_of(&conn, "John"));
        let key = crate::auth::create_key(&conn, "k", crate::auth::Role::User, Some(jhon)).unwrap().0;

        let tx = conn.transaction().unwrap();
        let merged = models::merge_players(&tx, jhon, john).unwrap().unwrap();
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
        assert_eq!(merged.name, "John");

        assert!(models::get_player(&conn, jhon).unwrap().is_none());
        let count = |sql: &str, id: i64| -> i64 { conn.query_row(sql, [id], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM match_players WHERE player_id = ?1", john), 2);
        assert_eq!(count("SELECT COUNT(*) FROM match_ratings WHERE player_id = ?1", john), 2);
        assert_eq!(count("SELECT COUNT(*) FROM session_players WHERE player_id = ?1", john), 2);
        assert_eq!(count("SELECT COUNT(*) FROM session_lineup WHERE player_id = ?1", john), 2);
        assert_eq!(count("SELECT COUNT(*) FROM api_keys WHERE player_id = ?1", john), 1);
        assert_eq!(count("SELECT COUNT(*) FROM api_keys WHERE id = ?1 AND player_id IS NOT NULL", key.id), 1);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn head_to_head_splits_with_and_against() {
        let (path, mut conn) = crate::db::open_temp("head_to_head");
        let sid = models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A", "B"]), &s(&["C", "D"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        models::insert_match(&tx, sid, &[], &[], Some(10), Some(5), Some(1)).unwrap(); // AB beat CD
        models::insert_match(&tx, sid, &[], &[], Some(10), Some(10), None).unwrap(); // draw
        models::insert_match(&tx, sid, &s(&["A", "C"]), &s(&["B", "D"]), Some(3), Some(10), Some(2)).unwrap(); // AC lose
        tx.commit().unwrap();
        let rows = models::head_to_head(&conn, id_of(&conn, "A")).unwrap();
        let get = |n: &str| rows.iter().find(|r| r.player.name == n).unwrap();
        let rec = |m, w, l, d| models::Record { matches: m, wins: w, losses: l, draws: d };
        assert_eq!(get("B").with, rec(2, 1, 0, 1));
        assert_eq!(get("B").against, rec(1, 0, 1, 0));
        assert_eq!(get("C").with, rec(1, 0, 1, 0));
        assert_eq!(get("C").against, rec(2, 1, 0, 1));
        assert_eq!(get("D").with, rec(0, 0, 0, 0));
        assert_eq!(get("D").against, rec(3, 1, 1, 1));
        // All three shared 3 matches with A: ties go by name.
        assert_eq!(rows.iter().map(|r| r.player.name.as_str()).collect::<Vec<_>>(), ["B", "C", "D"]);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_refuses_players_from_the_same_match() {
        let (path, mut conn) = crate::db::open_temp("merge_refused");
        let sid = models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A", "B"]), &s(&["C"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        let mid = models::insert_match(&tx, sid, &[], &[], Some(10), Some(2), Some(1)).unwrap();
        tx.commit().unwrap();
        let (a, b) = (id_of(&conn, "A"), id_of(&conn, "B"));
        assert_eq!(models::merge_players(&conn, a, b).unwrap(), Err(MergeRefused::PlayedTogether(vec![mid])));
        assert_eq!(models::merge_players(&conn, a, a).unwrap(), Err(MergeRefused::SamePlayer));
        assert_eq!(models::merge_players(&conn, a, 999).unwrap(), Err(MergeRefused::NotFound(999)));
        assert!(models::get_player(&conn, a).unwrap().is_some());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_repoints_event_team_members() {
        let (path, mut conn) = crate::db::open_temp("merge_event_member");
        let teams = vec![["Jhon".to_string(), "Bob".to_string()], ["Cy".to_string(), "Dan".to_string()]];
        let ev = crate::events::store::create_event(&mut conn, "E", &teams, "2026-12-10 18:00:00").unwrap();
        models::get_or_create_player(&conn, "John").unwrap();
        let (jhon, john) = (id_of(&conn, "Jhon"), id_of(&conn, "John"));
        assert!(models::merge_players(&conn, jhon, john).unwrap().is_ok());
        let v = crate::events::store::load_event(&conn, ev, "x").unwrap().unwrap();
        assert_eq!(v.teams[0].members[0].id, john);
        assert_eq!(v.teams[0].members[0].name, "John");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_refuses_two_members_of_one_event() {
        let (path, mut conn) = crate::db::open_temp("merge_event_refused");
        let teams = vec![["Ann".to_string(), "Bob".to_string()], ["Cy".to_string(), "Dan".to_string()]];
        let ev = crate::events::store::create_event(&mut conn, "E", &teams, "2026-12-10 18:00:00").unwrap();
        let (ann, cy) = (id_of(&conn, "Ann"), id_of(&conn, "Cy"));
        assert_eq!(models::merge_players(&conn, ann, cy).unwrap(), Err(MergeRefused::InSameEvent(ev)));
        assert!(models::get_player(&conn, ann).unwrap().is_some());
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM event_team_members WHERE player_id = ?1", [ann], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn merge_where_both_in_one_session_roster_keeps_target_place() {
        let (path, mut conn) = crate::db::open_temp("merge_roster");
        // Both in the roster, never in a match together.
        let sid = models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &s(&["A", "X"]), &s(&["B"]), None).unwrap();
        let (a, b) = (id_of(&conn, "A"), id_of(&conn, "B"));
        assert!(models::merge_players(&conn, a, b).unwrap().is_ok());
        let teams: Vec<i64> = conn
            .prepare("SELECT team FROM session_players WHERE session_id = ?1 AND player_id = ?2").unwrap()
            .query_map([sid, b], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(teams, vec![2]);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
