# Team Balancer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Players get a position preference, admins get editable balancing weights, and a keyless `POST /teams/balance` plus a Teams view propose balanced fixed 2-player teams.

**Architecture:** A pure, DB-free search module (`src/balance/`) scores and enumerates splits; a thin handler loads ratings, positions, pair records and weights, validates the request, and runs the search inside `web::block`. Positions and weights are additive schema changes applied by `db::migrate`. The UI is a new view in `frontend.html`.

**Tech Stack:** Rust, Actix-web 4, rusqlite (bundled SQLite), serde, utoipa; vanilla JS in `frontend.html`.

**Spec:** `docs/superpowers/specs/2026-12-10-team-balancer-design.md`

## Global Constraints

- Migrations are additive only (`ALTER TABLE ... ADD COLUMN`, `CREATE TABLE IF NOT EXISTS`), idempotent, run with foreign keys off inside `db::migrate`.
- Position values, verbatim: `attack`, `defence`, `both`, `both_attack`, `both_defence`; `NULL` = not set = treated as `both`.
- Weight defaults, verbatim: `same_side_pure` 6, `same_side_leaning` 2, `both_both` 0.5, `bad_record` 1, `clearly_better` 2; valid range finite, ≥ 0, ≤ 50.
- Bad record: at least 4 matches together and under 25% wins.
- Win chance = `elo::expected_score(avg_a, avg_b)` (same as `/elo/predict`); do not duplicate the formula.
- Pool size 4..=17 people; 17 only with team 7.
- Guest levels in the UI: beginner 1060, casual 1130, decent 1200, strong 1280.
- `POST /teams/balance` and every `GET` need no key; every other new route needs one.
- No change to Elo computation, session creation, or the shared `models::Player` struct.
- Every user-visible change gets a line under `## [Unreleased]` → `### Added` in `CHANGELOG.md` in the same commit.
- Tests use `db::open_temp` / `db::test_env_db`; never a real DB. Run tests with `cargo test`.

## Review Focus

1. A present player with no matches and no position set → rated `elo::INITIAL_RATING`, position `both`, no error (Task 4 test `unrated_player_without_position_is_1200_both`).
2. A guest whose name equals a present player's name ignoring case → 400, not two "Fedo"s in the result (Task 4 test `guest_name_clashing_with_player_is_rejected`).
3. `current` pairs naming someone no longer present, or now contradicted by `apart` → that pair is ignored, the rest still kept (Task 3 test `stale_current_pairs_are_ignored`).
4. Odd pool where the only flexible player is locked "together" with someone → clear error that nobody can be team 7 (Task 3 test `odd_pool_without_free_flexible_player_errors`).
5. A pool where every split has a same-side pair (e.g. six pure defenders among 8) → one `best_overall` option with a note, never an empty list (Task 3 test `all_splits_clash_returns_single_option_with_note`).

---

### Task 1: Schema — `players.position` and `balancer_weights`

**Files:**
- Modify: `src/db.rs` (`migrate`, `init_schema`, new `migrate_add_player_position`)
- Test: `src/db.rs` (existing `#[cfg(test)]` module, or `mod test_db` in `src/main.rs` where migration tests live)

**Interfaces:**
- Produces: column `players.position TEXT NULL` with `CHECK (position IN ('attack','defence','both','both_attack','both_defence'))`; table `balancer_weights(name TEXT PRIMARY KEY, value REAL NOT NULL)`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn migrate_adds_player_position_and_weights_table() {
    // build a DB with the pre-1.2.0 players table (id, name) and one player, then migrate
    // assert: pragma_table_info('players') has 'position'; existing player's position IS NULL
    // assert: balancer_weights exists and is empty
}
#[test]
fn migrate_twice_is_a_no_op() {
    // migrate, set one position, migrate again: no error, position unchanged
}
#[test]
fn position_check_rejects_unknown_value() {
    // UPDATE players SET position='goalie' → Err
}
```

- [ ] **Step 2: Run** `cargo test migrate_adds_player_position` — Expected: FAIL (no column).

- [ ] **Step 3: Implement** `fn migrate_add_player_position(conn: &Connection) -> Result<()>` in `src/db.rs`, same shape as `migrate_add_session_tournament` (check `pragma_table_info`, then one `ALTER TABLE players ADD COLUMN position TEXT CHECK (...)`); call it from `migrate` after `migrate_add_attribution`. Add `CREATE TABLE IF NOT EXISTS balancer_weights (...)` to `init_schema`.

- [ ] **Step 4: Run** `cargo test` — Expected: all pass.

- [ ] **Step 5: Commit** `git commit -am "feat(db): player position column and balancer weights table"` (no changelog: nothing user-visible yet).

---

### Task 2: Position preference — model, endpoint, player views, player page

**Files:**
- Create: `src/position.rs` (enum + parsing), register `mod position;` in `src/main.rs`
- Modify: `src/models.rs` (get/set, merge), `src/auth.rs` (key → player lookup), `src/handlers/players.rs`, `src/handlers/mod.rs` (views), `src/main.rs` (route), `src/handlers/docs.rs`, `frontend.html` (player detail), `CHANGELOG.md`
- Test: `src/handlers/players.rs` tests module (HTTP via `crate::auth::test_app` and a local `send` helper like `src/handlers/admin.rs:189`)

**Interfaces:**
- Produces:
  - `pub enum Position { Attack, Defence, Both, BothAttack, BothDefence }` with `#[serde(rename_all = "snake_case")]` (`"attack"`, `"defence"`, `"both"`, `"both_attack"`, `"both_defence"`), `ToSchema`, `Copy, Eq, Hash`; `fn as_str(self) -> &'static str`; `fn parse(s: &str) -> Option<Position>`.
  - `models::player_positions(conn) -> rusqlite::Result<HashMap<i64, Position>>` (only players with a value set).
  - `models::set_player_position(conn, id: i64, pos: Option<Position>) -> rusqlite::Result<bool>` (false = no such player).
  - `auth::key_player_id(conn, key_id: i64) -> rusqlite::Result<Option<i64>>` (the `api_keys.player_id` of the key behind `AuthUser.id`).
  - `PUT /players/{id}/position`, body `{"position": "<value>" | null}`, 200 → `{"id":..,"name":..,"position":..|null}`.
  - `GET /players` items gain `"position": <value>|null` via a new `PlayerListItem { id, name, position: Option<Position> }`; `PlayerDetailView` gains `position: Option<Position>`. `models::Player` stays `{id, name}`.

- [ ] **Step 1: Write the failing tests**

```rust
#[actix_web::test] async fn admin_sets_any_players_position()          // 200, GET /players shows it
#[actix_web::test] async fn user_key_sets_only_its_linked_player()    // own: 200; other player: 403
#[actix_web::test] async fn user_key_without_player_gets_403()
#[actix_web::test] async fn position_requires_key()                   // no key: 401
#[actix_web::test] async fn unknown_position_value_is_400()           // "goalie"
#[actix_web::test] async fn position_for_unknown_player_is_404()
#[actix_web::test] async fn null_clears_position()                    // then GET /players/{id} → position null
#[test] fn merge_keeps_target_position_else_takes_source()            // models::merge_players
```

- [ ] **Step 2: Run** `cargo test position` — Expected: FAIL.

- [ ] **Step 3: Implement** `src/position.rs`, the model functions, `auth::key_player_id`, and `set_player_position` handler (`user: AuthUser`; allowed if `user.is_admin()` or `key_player_id == Some(id)`; 403 message "You can only set your own player's position."). In `models::merge_players`, after moving matches: `UPDATE players SET position = COALESCE(position, (SELECT position FROM players WHERE id = source))` on the target before deleting the source. Register the route and add it plus `Position`, `PlayerListItem` to `docs.rs`.

- [ ] **Step 4: Run** `cargo test` — Expected: all pass (including the existing `requires_key_table`; add `(Method::PUT, "/players/1/position")` to its `PROTECTED` list and bump the array length).

- [ ] **Step 5: UI.** In the player detail view (`showPlayerDetail`, `frontend.html:1453`) show "Position: <label>" (labels: Attacker, Defender, Both, Both, prefers attack, Both, prefers defence, Not set). When signed in as admin, or as a key whose player is this player (`/auth/me` + key's player; extend `GET /auth/me` with `player_id` if needed), show a select with the six choices that `PUT`s on change and shows the error inline on failure.

- [ ] **Step 6: Verify on dev:** `./run-dev.sh`, open http://127.0.0.1:8082, set a position as admin, reload, see it persisted; with no key the select is absent.

- [ ] **Step 7: Changelog + commit.** Under `[Unreleased]` → `### Added`: "Players have a preferred position (attacker, defender, both, or both with a preference). A player sets their own on their player page with a key linked to them; admins can set anyone's. `PUT /players/{id}/position`; `GET /players` and `GET /players/{id}` include it." Then `git commit -am "feat: player position preference"`.

---

### Task 3: Balancing core (pure, no DB)

**Files:**
- Create: `src/balance/mod.rs` (types, `balance`), `src/balance/score.rs` (pair cost, evenness), `src/balance/search.rs` (enumeration); register `mod balance;` in `src/main.rs`
- Modify: `src/elo.rs` (`fn expected_score` → `pub(crate) fn expected_score`)
- Test: unit tests inside `src/balance/*.rs`

**Interfaces:**
- Consumes: `crate::position::Position`, `crate::elo::expected_score`.
- Produces:

```rust
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PersonRef { Player(i64), Guest(String) }          // JSON: {"player":5} / {"guest":"Fedo"}

pub struct Person { pub id: PersonRef, pub name: String, pub rating: f64, pub position: Position }
#[derive(Clone, Copy)] pub struct PairRecord { pub wins: u32, pub losses: u32 }
#[derive(Clone, Copy, Serialize, Deserialize, ToSchema)]
pub struct Weights { pub same_side_pure: f64, pub same_side_leaning: f64, pub both_both: f64,
                     pub bad_record: f64, pub clearly_better: f64 }   // impl Default with the Global Constraints values
pub struct Current { pub pairs: Vec<(PersonRef, PersonRef)>, pub team7: Option<PersonRef> }
pub struct Problem { pub people: Vec<Person>, pub together: Vec<(PersonRef, PersonRef)>,
                     pub apart: Vec<(PersonRef, PersonRef)>, pub current: Option<Current>,
                     pub records: HashMap<(i64, i64), PairRecord>,   // key: (smaller id, larger id)
                     pub weights: Weights }

pub enum OptionKind { NoClash, BestOverall, Ranked }       // serialize "no_clash" / "best_overall" / "ranked"
pub struct Scored { pub pairs: Vec<(usize, usize)>,        // indices into Problem::people
                    pub team7: Option<usize>,
                    pub strengths: Vec<f64>,               // per team, same order as pairs, team 7 last
                    pub evenness: f64, pub position_cost: f64, pub record_cost: f64,
                    pub same_side_pairs: usize, pub kept_pairs: usize }
pub struct Outcome { pub options: Vec<(OptionKind, Scored)>, pub notes: Vec<String> }
pub enum BalanceError { TooFew, TooMany, Duplicate(String), Contradiction(String),
                        Infeasible(String), NoTeam7Candidate }   // impl Display with user-facing messages

pub fn balance(p: &Problem) -> Result<Outcome, BalanceError>;
pub fn pair_cost(a: Position, b: Position, w: &Weights) -> (f64, bool /* same_side_pure */);
pub fn borrow_suggestions(p: &Problem, s: &Scored) -> Vec<usize>;   // up to 3 indices
```

Scoring, as decided in the spec (all in points of win chance, lower is better):

```text
team strength   = average rating of its two members
team 7 strength = (fixed member's rating + mean rating of all other people) / 2
evenness = 100*(expected_score(max_s, min_s) - 0.5)
         + 0.5 * mean_i |100*(expected_score(s_i, mean_s) - 0.5)|
pair_cost: attack+attack, defence+defence                    -> same_side_pure (flag true)
           same-way leaning: both_attack+both_attack, both_defence+both_defence,
           attack+both_attack, defence+both_defence           -> same_side_leaning
           both+both                                          -> both_both
           everything else                                    -> 0
record_cost = bad_record per pair of two registered players with wins+losses >= 4
              and wins/(wins+losses) < 0.25
score          = evenness + position_cost + record_cost
score_no_clash = score - same_side_pure * same_side_pairs
```

Option selection:

```text
candidates = all valid splits (together/apart honoured; odd pool: fixed member of team 7 is
             any person with position both/both_attack/both_defence not in a `together` rule)
if current given: keep only candidates with the maximum kept_pairs
             (a current pair counts only if both people are present and it doesn't break `apart`;
              team 7 counts as kept if the same fixed member)
if 4 people: options = every candidate as Ranked, by score ascending
else:
  clean = best by score among candidates with same_side_pairs == 0
  if clean exists:
     options = [NoClash clean]
     over = best by score_no_clash among candidates with same_side_pairs > 0
     if over exists and score_no_clash(clean) - score_no_clash(over) >= clearly_better:
        options.push(BestOverall over)
  else:
     options = [BestOverall best by score]; notes.push("Every split pairs two players of the same side ...")
```

- [ ] **Step 1: Write the failing tests** (in `src/balance/mod.rs`; a helper `fn person(id: i64, rating: f64, pos: Position) -> Person` and `fn problem(people) -> Problem` with default weights and no records)

```rust
#[test] fn four_players_give_three_ranked_splits()            // len 3, kinds all Ranked, scores ascending
#[test] fn pair_cost_table()                                   // every row of the table above, incl. symmetry
#[test] fn evenness_of_equal_teams_is_zero()
#[test] fn together_is_always_honoured()                       // even when it clashes; clash flagged
#[test] fn apart_is_never_broken()
#[test] fn avoids_two_pure_defenders_when_cheap()              // only NoClash returned
#[test] fn shows_clashing_split_only_when_clearly_better()     // construct pool where it's 3 points better -> 2 options;
                                                               // set clearly_better = 5 -> 1 option
#[test] fn all_splits_clash_returns_single_option_with_note()  // 6 defence + 2 both among 8
#[test] fn odd_pool_gets_flexible_team7()                      // 5 people; team7 position is a both*
#[test] fn odd_pool_without_free_flexible_player_errors()      // only flexible one is in `together` -> NoTeam7Candidate
#[test] fn bad_record_breaks_a_tie()                           // two Elo-equal splits; the one avoiding a 1-6 pair wins
#[test] fn keeps_unaffected_current_pairs_after_a_swap()       // 12 people, swap one for a much stronger player:
                                                               // the 5 unaffected pairs are all kept
#[test] fn stale_current_pairs_are_ignored()                   // pair with an absent person, and one now in `apart`
#[test] fn validation_errors()                                 // 3 people, 18 people, duplicate id, a-b in both
                                                               // together and apart, one person in two together pairs
#[test] #[ignore] fn sixteen_players_within_budget()           // release: cargo test --release -- --ignored; < 2 s
#[test] #[ignore] fn seventeen_players_with_team7_within_budget()
```

- [ ] **Step 2: Run** `cargo test balance` — Expected: FAIL (module missing).

- [ ] **Step 3: Implement** `pair_cost` and evenness in `score.rs`; the enumeration in `search.rs`: recursive perfect matching over the remaining indices (take the lowest unpaired index, pair it with each allowed partner; pre-pair `together` people as fixed units; skip `apart` partners), scoring at the leaf and keeping only what option selection needs (best clean, best clashing by `score_no_clash`, best overall; all leaves when 4 people). Run once per team 7 candidate for odd pools. `borrow_suggestions`: people outside team 7 ordered by `|(fixed.rating + r)/2 - mean_s|`, skipping those whose `pair_cost` with the fixed member is same-side pure, first 3.

- [ ] **Step 4: Run** `cargo test balance` — Expected: PASS; then `cargo test --release balance -- --ignored` — Expected: PASS within budget. If not, add pruning first (bound: the evenness of a partial split's extreme strengths can only grow), threads (`std::thread::scope`) only if still over.

- [ ] **Step 5: Commit** `git commit -am "feat: team balancing search"` (no changelog: not reachable yet).

---

### Task 4: `POST /teams/balance` and weights endpoints

**Files:**
- Create: `src/handlers/teams.rs` (handlers + DTOs), `src/balance/weights.rs` (load/save/reset)
- Modify: `src/handlers/mod.rs` (`mod teams; pub use`), `src/main.rs` (routes), `src/auth.rs` (`requires_key`), `src/models.rs` (`pair_records`), `src/handlers/docs.rs`, `CHANGELOG.md`
- Test: `src/handlers/teams.rs` tests module

**Interfaces:**
- Consumes: Task 2 `models::player_positions`; Task 3 `balance`, `Problem`, `PersonRef`, `Weights`, `Outcome`, `borrow_suggestions`; `elo::get_elo_ratings`.
- Produces:
  - `weights::load(conn) -> rusqlite::Result<Weights>` (defaults for missing rows); `weights::save(conn, &WeightsPatch) -> rusqlite::Result<()>`; `weights::reset(conn) -> rusqlite::Result<()>`.
  - `models::pair_records(conn) -> rusqlite::Result<HashMap<(i64, i64), PairRecord>>`: over all matches with exactly two players on a side and a known winner, wins/losses of each (min id, max id) pair; draws ignored.
  - `GET /teams/weights` → `{"weights": Weights, "defaults": Weights}`; `PUT /teams/weights` (admin) body: any subset of the five fields; `DELETE /teams/weights` (admin) = reset.
  - `POST /teams/balance` (no key). Request:

```json
{ "players": [{"id": 5, "rating_adjust": 50, "position": "both"}],
  "guests":  [{"name": "Fedo", "rating": 1280, "position": "defence"}],
  "together": [[{"player": 1}, {"guest": "Fedo"}]],
  "apart":    [[{"player": 2}, {"player": 3}]],
  "current":  {"pairs": [[{"player": 1}, {"player": 4}]], "team7": {"player": 9}} }
```

  Guest `position` optional (missing = `both`); `rating_adjust` and player `position` optional. Response:

```json
{ "options": [{
    "kind": "no_clash",
    "teams": [{ "number": 1, "team7": false,
                "members": [{"ref": {"player": 5}, "name": "Buko", "rating": 1326.2, "position": "defence"}],
                "rating": 1272.7, "expected_wins": 2.9,
                "same_side": false, "position_cost": 0.0,
                "record": {"wins": 2, "losses": 0}, "bad_record": false, "kept": true }],
    "team7_borrow": ["Tomas", "Peter"],
    "closest":        {"teams": [2, 5], "favourite": 5, "percent": 50.4},
    "most_one_sided": {"teams": [1, 6], "favourite": 1, "percent": 57.1},
    "score": {"total": 9.1, "evenness": 8.1, "positions": 0.5, "records": 0.5},
    "kept_pairs": 5 }],
  "notes": [] }
```

  Teams are numbered 1..n by strength, strongest first; team 7 (if any) is last with `"team7": true` and `members` holding only the fixed member. `expected_wins` = sum of win chances against every other team. `team7_borrow` empty when no team 7.

- [ ] **Step 1: Write the failing tests**

```rust
#[actix_web::test] async fn balance_needs_no_key()                       // 200 without Authorization
#[actix_web::test] async fn balance_uses_elo_positions_and_guests()      // seeded matches; rating values in response
#[actix_web::test] async fn rating_adjust_changes_rating_used()
#[actix_web::test] async fn unrated_player_without_position_is_1200_both()
#[actix_web::test] async fn guest_name_clashing_with_player_is_rejected() // "buko" vs player "Buko" → 400
#[actix_web::test] async fn unknown_player_id_is_400()
#[actix_web::test] async fn balance_errors_are_400_with_message()        // too few, contradiction, no team-7 candidate,
                                                                          // empty guest name, person listed twice
#[actix_web::test] async fn response_numbers_teams_strongest_first()
#[actix_web::test] async fn weights_default_then_admin_put_then_reset()  // GET shows defaults; user PUT 403; admin PUT 200;
                                                                          // negative / 51 / NaN → 400; DELETE → defaults
#[actix_web::test] async fn saved_weights_change_the_result()           // clearly_better 50 → second option disappears
#[test] fn pair_records_count_two_player_sides_only()                   // 1v1 matches and draws ignored
```

- [ ] **Step 2: Run** `cargo test teams` — Expected: FAIL.

- [ ] **Step 3: Implement.** `requires_key` also returns false for `POST /teams/balance` (add to the `requires_key_table` test; add `PUT`/`DELETE /teams/weights` to `PROTECTED`). The balance handler loads ratings (`get_elo_ratings`, unrated → `elo::INITIAL_RATING`), positions, pair records and weights on one connection, builds `Problem` (guest names compared case-insensitively with each other and with present players), then runs `balance` inside `web::block`. Map `BalanceError` to `ApiError::BadRequest(e.to_string())`. Register all three routes and schemas in `docs.rs`.

- [ ] **Step 4: Run** `cargo test` — Expected: all pass.

- [ ] **Step 5: Changelog + commit.** Under `### Added`: "Team balancer API: `POST /teams/balance` proposes balanced fixed 2-player teams from the players present and guests, weighing win chances, positions and pairs' records together; supports keep-together / keep-apart, an odd number of players (a team 7 with a borrowed partner) and re-balancing that keeps current pairs. No key needed. Admins can tune its weights (`GET`/`PUT`/`DELETE /teams/weights`)." Then `git commit -am "feat: team balancer endpoint and weights"`.

---

### Task 5: Teams view and admin weights section (UI)

**Files:**
- Modify: `frontend.html`, `CHANGELOG.md`

**Interfaces:**
- Consumes: `GET /players` (with `position`), `GET /elo/ratings`, `POST /teams/balance`, `GET`/`PUT`/`DELETE /teams/weights` (Task 4 shapes).
- Produces: nav button `Teams` calling `show('teams')`; a `<div id="teams">` view; `loadTeamsView()` hooked in `show()`; an admin section `<div id="admin-weights">` loaded from `loadAdminView()`.

- [ ] **Step 1: Teams view.**
  - **Picking people:** a checklist of players showing name, Elo and position.
  - **Guests:** "Add guest" with a name, a level select (beginner 1060, casual 1130, decent 1200, strong 1280, exact…) and a position select (unknown = both).
  - **Per-person "adjust":** an Elo nudge and a position for this run only.
  - **Rules:** "Keep together" and "Keep apart" rows, each with two selects over the people picked.
  - **Buttons:** **Balance**, and **Re-balance keeping current pairs** (enabled after a result; sends `current` from the shown option chosen as "current", by default the first).
  - **Results:** option cards side by side (stacked under 700px). Each card shows:
    - a title: "Best without same-side pairs", "More even, with same-side pairs" or "Split N" for 4 players;
    - "Closest X% · most one-sided Y%";
    - the teams, with members and positions, team Elo, expected wins, and badges for same side, bad record W–L, and kept;
    - team 7 with "Good borrowed partners: …";
    - the notes.
  - **Copy as text:** a button on each card.
  - **Errors:** shown inline from the 400 message.
  - **Draft:** the draft (picked people, guests, adjustments, rules, last result) is kept in `localStorage` key `tftimer-teams-draft`, inside try/catch.

- [ ] **Step 2: Admin weights section.** In the admin view, one number input per weight with its explanation from the spec's table (§2), **Save** (`PUT` changed fields) and **Reset to defaults** (`DELETE`), errors inline.

- [ ] **Step 3: Verify on dev.** `./run-dev.sh`; on http://127.0.0.1:8082 without a key:
  - Teams: tick 4 players → three ranked splits.
  - Tick 12 with two pure defenders likely together → one or two cards.
  - Add a guest → appears with chosen Elo.
  - Keep together → honoured.
  - Odd count → team 7 card.
  - Remove one player and Re-balance keeping current pairs → other pairs unchanged.
  - Reload → draft restored.

  As admin: change `clearly_better`, Balance again shows the effect; Reset restores defaults. Check at a 400px-wide window that nothing scrolls sideways.

- [ ] **Step 4: Changelog + commit.** Under `### Added`: "A Teams view proposes balanced teams for the players present: add guests, nudge ratings, keep pairs together or apart, re-balance after someone joins or leaves, copy the teams as text. Admins can tune the balancer's weights in the admin view." Then `git commit -am "feat: Teams view and balancer weights in admin"`.
