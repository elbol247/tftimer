use super::*;
use crate::balance::{self, weights, Current, Outcome, Person, PersonRef, Problem, Scored, Weights};
use crate::position::Position;
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Request / response DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, ToSchema)]
pub struct BalancePlayer {
    /// Registered player id.
    pub id: i64,
    /// Points added to the player's Elo for this balancing (may be negative).
    #[serde(default)]
    pub rating_adjust: Option<f64>,
    /// Overrides the stored position for this balancing; unset players count as `both`.
    #[serde(default)]
    pub position: Option<Position>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BalanceGuest {
    /// Guest name (1-50 characters); must differ from every other person present, ignoring case.
    pub name: String,
    pub rating: f64,
    /// Defaults to `both`.
    #[serde(default)]
    pub position: Option<Position>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BalanceCurrent {
    /// The previous result's pairs; still valid ones are kept.
    #[serde(default)]
    pub pairs: Vec<(PersonRef, PersonRef)>,
    /// The previous result's team 7 fixed member.
    #[serde(default)]
    pub team7: Option<PersonRef>,
}

/// People present, and the rules to balance them by.
#[derive(Debug, Deserialize, ToSchema)]
pub struct BalanceRequest {
    #[serde(default)]
    pub players: Vec<BalancePlayer>,
    #[serde(default)]
    pub guests: Vec<BalanceGuest>,
    /// Pairs that must be on one team.
    #[serde(default)]
    pub together: Vec<(PersonRef, PersonRef)>,
    /// Pairs that must not be on one team.
    #[serde(default)]
    pub apart: Vec<(PersonRef, PersonRef)>,
    /// Re-balance keeping the previous result's pairs where possible.
    #[serde(default)]
    pub current: Option<BalanceCurrent>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceMember {
    #[serde(rename = "ref")]
    pub person: PersonRef,
    pub name: String,
    /// Elo (plus any adjustment) the balancer used.
    pub rating: f64,
    pub position: Position,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceRecord {
    pub wins: u32,
    pub losses: u32,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceTeam {
    /// 1..n by strength, strongest first; team 7 is last.
    pub number: usize,
    pub team7: bool,
    /// Team 7 lists only its fixed member.
    pub members: Vec<BalanceMember>,
    pub rating: f64,
    /// Sum of win chances against every other team.
    pub expected_wins: f64,
    pub same_side: bool,
    pub position_cost: f64,
    /// The pair's record together (registered players only, 2v2 matches with a winner).
    pub record: Option<BalanceRecord>,
    pub bad_record: bool,
    /// Pair carried over from `current`.
    pub kept: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceMatchup {
    /// The two team numbers.
    pub teams: [usize; 2],
    pub favourite: usize,
    /// Favourite's win chance, in percent.
    pub percent: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceScore {
    /// Lower is better.
    pub total: f64,
    pub evenness: f64,
    pub positions: f64,
    pub records: f64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceOption {
    pub kind: balance::OptionKind,
    pub teams: Vec<BalanceTeam>,
    /// Up to 3 people who suit team 7 as its borrowed partner; empty without team 7.
    pub team7_borrow: Vec<String>,
    pub closest: BalanceMatchup,
    pub most_one_sided: BalanceMatchup,
    pub score: BalanceScore,
    pub kept_pairs: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BalanceResponse {
    pub options: Vec<BalanceOption>,
    pub notes: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WeightsResponse {
    pub weights: Weights,
    pub defaults: Weights,
}

// ---------------------------------------------------------------------------
// Building the problem
// ---------------------------------------------------------------------------

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::BadRequest(msg.into())
}

fn build_problem(conn: &Connection, req: &BalanceRequest) -> Result<Problem, ApiError> {
    let elo: HashMap<i64, (String, f64)> = crate::elo::get_elo_ratings(conn)
        .ctx("Failed to load ratings")?
        .into_iter()
        .map(|e| (e.player.id, (e.player.name, e.rating)))
        .collect();
    let positions = models::player_positions(conn).ctx("Failed to load positions")?;

    let mut people = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    for p in &req.players {
        let Some((name, rating)) = elo.get(&p.id) else {
            return Err(bad(format!("Player #{} does not exist.", p.id)));
        };
        let adjust = p.rating_adjust.unwrap_or(0.0);
        if !adjust.is_finite() || !(-1000.0..=1000.0).contains(&adjust) {
            return Err(bad("rating_adjust must be a number between -1000 and 1000."));
        }
        taken.insert(name.to_lowercase());
        people.push(Person {
            id: PersonRef::Player(p.id),
            name: name.clone(),
            rating: rating + adjust,
            position: p.position.or_else(|| positions.get(&p.id).copied()).unwrap_or(Position::Both),
        });
    }
    // Canonical guest names, by lowercase, so rules may spell them loosely.
    let mut guest_names: HashMap<String, String> = HashMap::new();
    for g in &req.guests {
        let name = g.name.trim();
        if name.is_empty() || name.chars().count() > 50 {
            return Err(bad("A guest's name must be 1 to 50 characters."));
        }
        if !g.rating.is_finite() || !(0.0..=4000.0).contains(&g.rating) {
            return Err(bad(format!("{name}'s rating must be a number between 0 and 4000.")));
        }
        if !taken.insert(name.to_lowercase()) {
            return Err(bad(format!("{name} is listed more than once (or clashes with a player's name).")));
        }
        guest_names.insert(name.to_lowercase(), name.to_string());
        people.push(Person {
            id: PersonRef::Guest(name.to_string()),
            name: name.to_string(),
            rating: g.rating,
            position: g.position.unwrap_or(Position::Both),
        });
    }

    let canon = |r: &PersonRef| match r {
        PersonRef::Guest(n) => PersonRef::Guest(guest_names.get(&n.trim().to_lowercase()).cloned().unwrap_or_else(|| n.clone())),
        p => p.clone(),
    };
    let rules = |v: &[(PersonRef, PersonRef)]| v.iter().map(|(a, b)| (canon(a), canon(b))).collect::<Vec<_>>();
    Ok(Problem {
        people,
        together: rules(&req.together),
        apart: rules(&req.apart),
        current: req.current.as_ref().map(|c| Current {
            pairs: rules(&c.pairs),
            team7: c.team7.as_ref().map(canon),
        }),
        records: models::pair_records(conn).ctx("Failed to load pair records")?,
        weights: weights::load(conn).ctx("Failed to load weights")?,
    })
}

// ---------------------------------------------------------------------------
// Building the response
// ---------------------------------------------------------------------------

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

fn member(p: &Person) -> BalanceMember {
    BalanceMember { person: p.id.clone(), name: p.name.clone(), rating: round1(p.rating), position: p.position }
}

fn matchup(strengths: &[f64], pick: impl Fn(f64, f64) -> bool) -> BalanceMatchup {
    let mut best: Option<BalanceMatchup> = None;
    for i in 0..strengths.len() {
        for j in i + 1..strengths.len() {
            let e = crate::elo::expected_score(strengths[i], strengths[j]);
            let (fav, percent) = if e >= 0.5 { (i, e) } else { (j, 1.0 - e) };
            if best.as_ref().is_none_or(|b| pick(percent * 100.0, b.percent)) {
                best = Some(BalanceMatchup { teams: [i + 1, j + 1], favourite: fav + 1, percent: percent * 100.0 });
            }
        }
    }
    let mut m = best.expect("at least two teams");
    m.percent = round1(m.percent);
    m
}

fn option_view(p: &Problem, kind: balance::OptionKind, s: &Scored) -> BalanceOption {
    // Team entries as (pair or fixed member, strength); strongest pair first, team 7 last.
    let mut order: Vec<usize> = (0..s.pairs.len()).collect();
    order.sort_by(|&a, &b| s.strengths[b].total_cmp(&s.strengths[a]));
    let mut strengths: Vec<f64> = order.iter().map(|&i| s.strengths[i]).collect();
    if s.team7.is_some() {
        strengths.push(s.strengths[s.pairs.len()]);
    }
    let kept_pair = |a: &PersonRef, b: &PersonRef| {
        p.current.as_ref().is_some_and(|c| c.pairs.iter().any(|(x, y)| (x, y) == (a, b) || (x, y) == (b, a)))
    };
    let expected_wins = |i: usize| {
        (0..strengths.len()).filter(|&j| j != i).map(|j| crate::elo::expected_score(strengths[i], strengths[j])).sum::<f64>()
    };

    let mut teams: Vec<BalanceTeam> = order
        .iter()
        .enumerate()
        .map(|(n, &i)| {
            let (a, b) = (&p.people[s.pairs[i].0], &p.people[s.pairs[i].1]);
            let (cost, same_side) = balance::pair_cost(a.position, b.position, &p.weights);
            let record = match (&a.id, &b.id) {
                (PersonRef::Player(x), PersonRef::Player(y)) => p.records.get(&(*x.min(y), *x.max(y))).copied(),
                _ => None,
            };
            BalanceTeam {
                number: n + 1,
                team7: false,
                members: vec![member(a), member(b)],
                rating: round1(strengths[n]),
                expected_wins: round1(expected_wins(n)),
                same_side,
                position_cost: cost,
                record: record.map(|r| BalanceRecord { wins: r.wins, losses: r.losses }),
                bad_record: record.is_some_and(balance::is_bad_record),
                kept: kept_pair(&a.id, &b.id),
            }
        })
        .collect();
    if let Some(f) = s.team7 {
        let n = teams.len();
        let fixed = &p.people[f];
        teams.push(BalanceTeam {
            number: n + 1,
            team7: true,
            members: vec![member(fixed)],
            rating: round1(strengths[n]),
            expected_wins: round1(expected_wins(n)),
            same_side: false,
            position_cost: 0.0,
            record: None,
            bad_record: false,
            kept: p.current.as_ref().and_then(|c| c.team7.as_ref()) == Some(&fixed.id),
        });
    }
    BalanceOption {
        kind,
        teams,
        team7_borrow: balance::borrow_suggestions(p, s).into_iter().map(|i| p.people[i].name.clone()).collect(),
        closest: matchup(&strengths, |new, old| new < old),
        most_one_sided: matchup(&strengths, |new, old| new > old),
        score: BalanceScore {
            total: round1(s.score()),
            evenness: round1(s.evenness),
            positions: round1(s.position_cost),
            records: round1(s.record_cost),
        },
        kept_pairs: s.kept_pairs,
    }
}

fn response(p: &Problem, out: &Outcome) -> BalanceResponse {
    BalanceResponse {
        options: out.options.iter().map(|(k, s)| option_view(p, *k, s)).collect(),
        notes: out.notes.clone(),
    }
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/teams/balance",
    request_body = BalanceRequest,
    responses(
        (status = 200, description = "One or more balanced splits into fixed 2-player teams", body = BalanceResponse),
        (status = 400, description = "Unusable request (too few people, contradicting rules, unknown player, ...)", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
/// Propose balanced fixed 2-player teams from the players present and guests.
/// Needs no API key; stores nothing.
pub async fn balance_teams(data: web::Json<BalanceRequest>) -> Result<HttpResponse, ApiError> {
    let req = data.into_inner();
    let resp = web::block(move || -> Result<BalanceResponse, ApiError> {
        let conn = connect()?;
        let problem = build_problem(&conn, &req)?;
        let out = balance::balance(&problem).map_err(|e| bad(e.to_string()))?;
        Ok(response(&problem, &out))
    })
    .await
    .map_err(|e| ApiError::Internal(format!("Balancing failed: {e}")))??;
    Ok(HttpResponse::Ok().json(resp))
}

fn weights_response(conn: &Connection) -> Result<HttpResponse, ApiError> {
    let weights = weights::load(conn).ctx("Failed to load weights")?;
    Ok(HttpResponse::Ok().json(WeightsResponse { weights, defaults: Weights::default() }))
}

#[utoipa::path(
    get,
    path = "/teams/weights",
    responses(
        (status = 200, description = "Current balancer weights and the defaults", body = WeightsResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn get_balance_weights() -> Result<HttpResponse, ApiError> {
    weights_response(&connect()?)
}

#[utoipa::path(
    put,
    path = "/teams/weights",
    security(("api_key" = [])),
    request_body = weights::WeightsPatch,
    responses(
        (status = 200, description = "Weights after the change", body = WeightsResponse),
        (status = 400, description = "A weight is not a number from 0 to 50", body = ErrorResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
/// Set any subset of the balancer weights (0 to 50 each). Admin only.
pub async fn put_balance_weights(user: AuthUser, data: web::Json<weights::WeightsPatch>) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    data.validate().map_err(bad)?;
    let conn = connect()?;
    weights::save(&conn, &data).ctx("Failed to save weights")?;
    weights_response(&conn)
}

#[utoipa::path(
    delete,
    path = "/teams/weights",
    security(("api_key" = [])),
    responses(
        (status = 200, description = "Weights after the reset (the defaults)", body = WeightsResponse),
        (status = 401, description = "Missing or invalid API key", body = ErrorResponse),
        (status = 403, description = "Admin key required", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
/// Reset the balancer weights to the defaults. Admin only.
pub async fn delete_balance_weights(user: AuthUser) -> Result<HttpResponse, ApiError> {
    user.require_admin()?;
    let conn = connect()?;
    weights::reset(&conn).ctx("Failed to reset weights")?;
    weights_response(&conn)
}

#[cfg(test)]
mod tests {
    use crate::auth::{create_key, test_app, Role};
    use crate::{db, models};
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

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn id_of(conn: &rusqlite::Connection, name: &str) -> i64 {
        models::find_player_by_name(conn, name).unwrap().unwrap().id
    }

    /// Buko and Ann beat Cid and Dan `wins` times (then once the other way).
    fn seed(conn: &mut rusqlite::Connection, wins: usize) {
        let s = models::insert_session(conn, "2026-12-01 18:00:00", None, &names(&["Buko", "Ann"]), &names(&["Cid", "Dan"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        for _ in 0..wins {
            models::insert_match(&tx, s, &[], &[], Some(10), Some(4), Some(1)).unwrap();
        }
        models::insert_match(&tx, s, &[], &[], Some(3), Some(10), Some(2)).unwrap();
        crate::elo::recalculate_in(&tx).unwrap();
        tx.commit().unwrap();
    }

    fn pl(id: i64) -> Value {
        json!({ "id": id })
    }

    /// Four seeded players plus 2 guests: a 6-person request body.
    fn six(conn: &rusqlite::Connection) -> Value {
        json!({
            "players": [pl(id_of(conn, "Buko")), pl(id_of(conn, "Ann")), pl(id_of(conn, "Cid")), pl(id_of(conn, "Dan"))],
            "guests": [{"name": "Fedo", "rating": 1280, "position": "defence"}, {"name": "Gus", "rating": 1150}]
        })
    }

    fn rating_of(v: &Value, who: &Value) -> Option<f64> {
        v["options"][0]["teams"].as_array().unwrap().iter()
            .flat_map(|t| t["members"].as_array().unwrap())
            .find(|m| &m["ref"] == who)
            .map(|m| m["rating"].as_f64().unwrap())
    }

    #[actix_web::test]
    async fn balance_needs_no_key() {
        let (_g, path) = db::test_env_db("teams_nokey");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 3);
        let app = test_app().await;
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, six(&conn)).await;
        assert_eq!(s, 200, "{v}");
        assert!(!v["options"].as_array().unwrap().is_empty());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn balance_uses_elo_positions_and_guests() {
        let (_g, path) = db::test_env_db("teams_elo");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 3);
        let buko = id_of(&conn, "Buko");
        let elo = crate::elo::get_elo_ratings(&conn).unwrap();
        let buko_elo = elo.iter().find(|e| e.player.id == buko).unwrap().rating;
        assert!(buko_elo > 1200.0);
        models::set_player_position(&conn, buko, Some(crate::position::Position::Defence)).unwrap();
        let app = test_app().await;
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, six(&conn)).await;
        assert_eq!(s, 200, "{v}");
        let r = rating_of(&v, &json!({"player": buko})).unwrap();
        assert!((r - buko_elo).abs() < 0.06, "{r} vs {buko_elo}");
        let teams = v["options"][0]["teams"].as_array().unwrap();
        assert_eq!(teams.len(), 3);
        let members: Vec<&Value> = teams.iter().flat_map(|t| t["members"].as_array().unwrap()).collect();
        let fedo = members.iter().find(|m| m["ref"] == json!({"guest": "Fedo"})).unwrap();
        assert_eq!(fedo["rating"].as_f64().unwrap(), 1280.0);
        assert_eq!(fedo["name"], "Fedo");
        assert_eq!(fedo["position"], "defence");
        let b = members.iter().find(|m| m["ref"] == json!({"player": buko})).unwrap();
        assert_eq!(b["name"], "Buko");
        assert_eq!(b["position"], "defence", "stored position used");
        let gus = members.iter().find(|m| m["ref"] == json!({"guest": "Gus"})).unwrap();
        assert_eq!(gus["position"], "both", "guest default");
        assert_eq!(v["options"][0]["team7_borrow"], json!([]));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn rating_adjust_changes_rating_used() {
        let (_g, path) = db::test_env_db("teams_adjust");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 3);
        let ann = id_of(&conn, "Ann");
        let app = test_app().await;
        let mut body = six(&conn);
        let (_, base) = send(&app, Method::POST, "/teams/balance", None, body.clone()).await;
        body["players"][1] = json!({"id": ann, "rating_adjust": 50});
        let (s, adj) = send(&app, Method::POST, "/teams/balance", None, body).await;
        assert_eq!(s, 200, "{adj}");
        let who = json!({"player": ann});
        let d = rating_of(&adj, &who).unwrap() - rating_of(&base, &who).unwrap();
        assert!((d - 50.0).abs() < 0.11, "{d}");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn unrated_player_without_position_is_1200_both() {
        let (_g, path) = db::test_env_db("teams_unrated");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 0);
        models::insert_session(&mut conn, "2026-12-02 18:00:00", None, &names(&["Newbie"]), &names(&["Cid"]), None).unwrap();
        let newbie = id_of(&conn, "Newbie");
        let mut body = six(&conn);
        body["players"].as_array_mut().unwrap().push(pl(newbie));
        let app = test_app().await;
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, body).await;
        assert_eq!(s, 200, "{v}");
        let m = v["options"][0]["teams"].as_array().unwrap().iter()
            .flat_map(|t| t["members"].as_array().unwrap())
            .find(|m| m["ref"] == json!({"player": newbie})).unwrap().clone();
        assert_eq!(m["rating"].as_f64().unwrap(), 1200.0);
        assert_eq!(m["position"], "both");
        // 7 people: team 7 is last and flagged
        let teams = v["options"][0]["teams"].as_array().unwrap();
        assert_eq!(teams.len(), 4);
        assert_eq!(teams[3]["team7"], true);
        assert_eq!(teams[3]["members"].as_array().unwrap().len(), 1);
        assert_eq!(v["options"][0]["team7_borrow"].as_array().unwrap().len(), 3);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn guest_name_clashing_with_player_is_rejected() {
        let (_g, path) = db::test_env_db("teams_clash");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 1);
        let app = test_app().await;
        let mut body = six(&conn);
        body["guests"][0]["name"] = json!("buko");
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, body).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("buko"), "{v}");
        // two guests with the same name
        let mut body = six(&conn);
        body["guests"][1]["name"] = json!("FEDO");
        assert_eq!(send(&app, Method::POST, "/teams/balance", None, body).await.0, 400);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn unknown_player_id_is_400() {
        let (_g, path) = db::test_env_db("teams_unknown");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 1);
        let app = test_app().await;
        let mut body = six(&conn);
        body["players"][0] = pl(9999);
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, body).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("9999"), "{v}");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn balance_errors_are_400_with_message() {
        let (_g, path) = db::test_env_db("teams_errors");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 1);
        let (buko, ann, cid) = (id_of(&conn, "Buko"), id_of(&conn, "Ann"), id_of(&conn, "Cid"));
        let app = test_app().await;
        let post = |b: Value| send(&app, Method::POST, "/teams/balance", None, b);

        // too few
        let (s, v) = post(json!({"players": [pl(buko), pl(ann)]})).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("At least 4"), "{v}");

        // contradiction
        let mut b = six(&conn);
        b["together"] = json!([[{"player": buko}, {"player": ann}]]);
        b["apart"] = json!([[{"player": ann}, {"player": buko}]]);
        let (s, v) = post(b).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("together"), "{v}");

        // no team-7 candidate: everyone pure, 5 people
        let mut b = json!({"players": [
            {"id": buko, "position": "attack"}, {"id": ann, "position": "defence"},
            {"id": cid, "position": "attack"}, {"id": id_of(&conn, "Dan"), "position": "defence"}],
            "guests": [{"name": "Fedo", "rating": 1200, "position": "attack"}]});
        let (s, v) = post(b.clone()).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("team 7"), "{v}");

        // empty guest name
        b["guests"][0]["name"] = json!("   ");
        let (s, v) = post(b).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("name"), "{v}");

        // person listed twice
        let mut b = six(&conn);
        b["players"].as_array_mut().unwrap().push(pl(buko));
        let (s, v) = post(b).await;
        assert_eq!(s, 400);
        assert!(v["error"].as_str().unwrap().contains("more than once"), "{v}");
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn response_numbers_teams_strongest_first() {
        let (_g, path) = db::test_env_db("teams_numbering");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 3);
        let app = test_app().await;
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, six(&conn)).await;
        assert_eq!(s, 200, "{v}");
        let o = &v["options"][0];
        let teams = o["teams"].as_array().unwrap();
        let numbers: Vec<i64> = teams.iter().map(|t| t["number"].as_i64().unwrap()).collect();
        assert_eq!(numbers, vec![1, 2, 3]);
        let ratings: Vec<f64> = teams.iter().map(|t| t["rating"].as_f64().unwrap()).collect();
        assert!(ratings.windows(2).all(|w| w[0] >= w[1]), "{ratings:?}");
        // expected wins: sum of win chances against the 2 others, so the sum over teams is 3
        let total: f64 = teams.iter().map(|t| t["expected_wins"].as_f64().unwrap()).sum();
        assert!((total - 3.0).abs() < 0.2, "{total}");
        assert!(teams[0]["expected_wins"].as_f64().unwrap() >= teams[2]["expected_wins"].as_f64().unwrap());
        // matchup summaries reference team numbers
        assert_eq!(o["closest"]["teams"].as_array().unwrap().len(), 2);
        let fav = o["most_one_sided"]["favourite"].as_i64().unwrap();
        assert!(o["most_one_sided"]["teams"].as_array().unwrap().iter().any(|t| t.as_i64() == Some(fav)));
        assert!(o["most_one_sided"]["percent"].as_f64().unwrap() >= o["closest"]["percent"].as_f64().unwrap());
        assert!(o["score"]["total"].as_f64().is_some());
        assert_eq!(o["kind"], "no_clash");
        assert_eq!(v["notes"], json!([]));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn weights_default_then_admin_put_then_reset() {
        let (_g, path) = db::test_env_db("teams_weights");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let (_, uk) = create_key(&conn, "U", Role::User, None).unwrap();
        let app = test_app().await;
        let (s, v) = send(&app, Method::GET, "/teams/weights", None, json!({})).await;
        assert_eq!(s, 200);
        assert_eq!(v["weights"], v["defaults"]);
        assert_eq!(v["defaults"]["same_side_pure"], 6.0);
        assert_eq!(send(&app, Method::PUT, "/teams/weights", Some(&uk), json!({"bad_record": 3})).await.0, 403);
        assert_eq!(send(&app, Method::PUT, "/teams/weights", None, json!({"bad_record": 3})).await.0, 401);
        let (s, v) = send(&app, Method::PUT, "/teams/weights", Some(&ak), json!({"bad_record": 3})).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["weights"]["bad_record"], 3.0);
        assert_eq!(v["weights"]["both_both"], 0.5);
        let (_, v) = send(&app, Method::GET, "/teams/weights", None, json!({})).await;
        assert_eq!(v["weights"]["bad_record"], 3.0);
        assert_eq!(v["defaults"]["bad_record"], 1.0);
        for bad in ["-1", "51", "NaN", "\"x\""] {
            let req = awtest::TestRequest::put()
                .uri("/teams/weights")
                .insert_header(("content-type", "application/json"))
                .insert_header(("authorization", format!("Bearer {ak}")))
                .set_payload(format!("{{\"both_both\": {bad}}}"))
                .to_request();
            assert_eq!(awtest::call_service(&app, req).await.status().as_u16(), 400, "{bad}");
        }
        let (_, v) = send(&app, Method::GET, "/teams/weights", None, json!({})).await;
        assert_eq!(v["weights"]["both_both"], 0.5, "rejected values are not stored");
        assert_eq!(send(&app, Method::DELETE, "/teams/weights", Some(&uk), json!({})).await.0, 403);
        let (s, v) = send(&app, Method::DELETE, "/teams/weights", Some(&ak), json!({})).await;
        assert_eq!(s, 200);
        assert_eq!(v["weights"], v["defaults"]);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn saved_weights_change_the_result() {
        let (_g, path) = db::test_env_db("teams_saved");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let app = test_app().await;
        // Same pool as the balancer's "shows clashing split only when clearly better" case.
        let g = |n: &str, r: i64, p: &str| json!({"name": n, "rating": r, "position": p});
        let body = json!({"guests": [
            g("D1", 1225, "defence"), g("D2", 1175, "defence"), g("A1", 1205, "attack"),
            g("A2", 1195, "attack"), g("BA", 1202, "both_attack"), g("BD", 1198, "both_defence")]});
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, body.clone()).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["options"].as_array().unwrap().len(), 2, "{v}");
        assert_eq!(v["options"][1]["kind"], "best_overall");
        let (s, _) = send(&app, Method::PUT, "/teams/weights", Some(&ak), json!({"clearly_better": 50})).await;
        assert_eq!(s, 200);
        let (_, v) = send(&app, Method::POST, "/teams/balance", None, body).await;
        assert_eq!(v["options"].as_array().unwrap().len(), 1);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn out_of_range_ratings_are_400() {
        let (_g, path) = db::test_env_db("teams_rating_range");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 1);
        let app = test_app().await;
        let post = |b: Value| send(&app, Method::POST, "/teams/balance", None, b);
        for r in [json!(1e300), json!(4001), json!(-1)] {
            let mut b = six(&conn);
            b["guests"][0]["rating"] = r.clone();
            let (s, v) = post(b).await;
            assert_eq!(s, 400, "{r}: {v}");
            assert!(v["error"].as_str().unwrap().contains("between 0 and 4000"), "{v}");
        }
        for a in [json!(1e300), json!(1001), json!(-1001)] {
            let mut b = six(&conn);
            b["players"][0]["rating_adjust"] = a.clone();
            let (s, v) = post(b).await;
            assert_eq!(s, 400, "{a}: {v}");
            assert!(v["error"].as_str().unwrap().contains("-1000 and 1000"), "{v}");
        }
        let mut b = six(&conn);
        b["guests"][0]["rating"] = json!(4000);
        b["players"][0]["rating_adjust"] = json!(-1000);
        assert_eq!(post(b).await.0, 200);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn current_pairs_are_kept_and_reported() {
        let (_g, path) = db::test_env_db("teams_current");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 1);
        let (buko, cid) = (id_of(&conn, "Buko"), id_of(&conn, "Cid"));
        let app = test_app().await;
        let mut b = six(&conn);
        b["current"] = json!({"pairs": [[{"player": buko}, {"player": cid}]]});
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, b).await;
        assert_eq!(s, 200, "{v}");
        for o in v["options"].as_array().unwrap() {
            assert_eq!(o["kept_pairs"], 1, "{o}");
            let kept: Vec<&Value> = o["teams"].as_array().unwrap().iter().filter(|t| t["kept"] == true).collect();
            assert_eq!(kept.len(), 1, "{o}");
            let refs: Vec<&Value> = kept[0]["members"].as_array().unwrap().iter().map(|m| &m["ref"]).collect();
            assert!(refs.contains(&&json!({"player": buko})) && refs.contains(&&json!({"player": cid})), "{refs:?}");
        }
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn bad_pair_record_is_reported_when_forced_together() {
        let (_g, path) = db::test_env_db("teams_bad_record");
        let mut conn = db::open(path.to_str().unwrap()).unwrap();
        seed(&mut conn, 4); // Cid + Dan: 1 win, 4 losses together (20%)
        let (cid, dan) = (id_of(&conn, "Cid"), id_of(&conn, "Dan"));
        let app = test_app().await;
        let mut b = six(&conn);
        b["together"] = json!([[{"player": cid}, {"player": dan}]]);
        let (s, v) = send(&app, Method::POST, "/teams/balance", None, b).await;
        assert_eq!(s, 200, "{v}");
        for o in v["options"].as_array().unwrap() {
            let t = o["teams"].as_array().unwrap().iter().find(|t| {
                let refs: Vec<&Value> = t["members"].as_array().unwrap().iter().map(|m| &m["ref"]).collect();
                refs.contains(&&json!({"player": cid})) && refs.contains(&&json!({"player": dan}))
            }).expect("cid and dan are together");
            assert_eq!(t["record"], json!({"wins": 1, "losses": 4}), "{t}");
            assert_eq!(t["bad_record"], true, "{t}");
        }
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[actix_web::test]
    async fn unknown_weight_key_is_400() {
        let (_g, path) = db::test_env_db("teams_weight_typo");
        let conn = db::open(path.to_str().unwrap()).unwrap();
        let (_, ak) = create_key(&conn, "A", Role::Admin, None).unwrap();
        let app = test_app().await;
        let (s, _) = send(&app, Method::PUT, "/teams/weights", Some(&ak), json!({"bad_recrd": 3})).await;
        assert_eq!(s, 400);
        let (_, v) = send(&app, Method::GET, "/teams/weights", None, json!({})).await;
        assert_eq!(v["weights"], v["defaults"]);
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn pair_records_count_two_player_sides_only() {
        let (path, mut conn) = db::open_temp("teams_pair_records");
        let s = models::insert_session(&mut conn, "2026-12-01 18:00:00", None, &names(&["A", "B"]), &names(&["C", "D"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        models::insert_match(&tx, s, &[], &[], Some(10), Some(1), Some(1)).unwrap();
        models::insert_match(&tx, s, &[], &[], Some(10), Some(1), Some(1)).unwrap();
        models::insert_match(&tx, s, &[], &[], Some(1), Some(10), Some(2)).unwrap();
        models::insert_match(&tx, s, &[], &[], Some(5), Some(5), None).unwrap(); // draw
        models::insert_match(&tx, s, &names(&["A"]), &names(&["C"]), Some(10), Some(1), Some(1)).unwrap(); // 1v1
        tx.commit().unwrap();
        let (a, b, c, d) = (id_of(&conn, "A"), id_of(&conn, "B"), id_of(&conn, "C"), id_of(&conn, "D"));
        let r = models::pair_records(&conn).unwrap();
        assert_eq!(r.len(), 2, "{r:?}");
        let ab = r[&(a.min(b), a.max(b))];
        assert_eq!((ab.wins, ab.losses), (2, 1));
        let cd = r[&(c.min(d), c.max(d))];
        assert_eq!((cd.wins, cd.losses), (1, 2));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
