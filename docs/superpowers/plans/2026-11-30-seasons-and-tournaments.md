# Seasons and Tournaments Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add seasons (back-to-back date periods) and tournaments (explicitly tagged sessions) with their own standings and on-demand Elo, while global stats and global Elo stay exactly as they are.

**Architecture:** A new `competitions` table plus a nullable `sessions.tournament_id`. A competition resolves to a set of session ids (season: `[starts_at, next season's starts_at)`; tournament: tag), wrapped in a `Scope` that also carries competition Elo computed by replaying that scope's matches through the same Elo core used for global ratings. Stats functions take `Option<&Scope>`; `None` is today's code path, unchanged.

**Tech Stack:** Rust 2024, actix-web 4, rusqlite 0.32 (bundled SQLite), utoipa 5, serde; vanilla JS in `frontend.html`.

**Spec:** `docs/superpowers/specs/2026-11-30-seasons-and-tournaments-design.md`

## Global Constraints

- Follow `AGENTS.md`: dev only — port 8082, `data/dev/tftimer.db`. Never open, read or touch anything under `data/stable/`. No `cargo build --release` without the user's explicit permission.
- Schema changes are additive and idempotent (they run on every `db::open`). `PRAGMA foreign_keys` stays enabled *after* migrations.
- Match writes keep going through `handlers::write_and_rerate`. No competition ratings are stored anywhere.
- Tests use `db::open_temp`; never a real DB.
- Timestamps are local time strings `YYYY-MM-DD HH:MM:SS`, same as `sessions.started_at`.
- Without `competition`, every stats/Elo response is byte-for-byte what it is today. New response fields are `#[serde(skip_serializing_if = "Option::is_none")]`.
- Season membership: a session belongs to the latest season with `starts_at <= session.started_at`; before the first season → no season.
- Competition Elo: everyone starts at 1200, only that competition's matches, ordered by match id, same K / MOV / draw / team-average math as global. Never range-limited.
- `/stats/teams` keeps ignoring `range`, scoped or not.
- Tournament matches count in tournament, season and global.

## Review Focus

1. A session starting **exactly** at a season's `starts_at` → belongs to the new season, not the previous one. (Task 1 test `season_boundary_is_inclusive`)
2. A season created with a **future** `starts_at` → not current yet; sessions until then stay in the previous season. (Task 1 test `future_season_is_not_current`)
3. **Deleting a tournament** that has tagged sessions → sessions become untagged and still count in their season and globally; no error. (Task 1 test `deleting_tournament_untags_sessions`)
4. A competition with **no matches yet** (a freshly started season) → 200 with an empty leaderboard, not an error or a division by zero. (Task 2 test `competition_ratings_empty`, Task 4 test `scoped_stats_empty_competition`)
5. **Date-only or malformed `starts_at`** (`2026-12-01`, `12/01/2026`) → date-only is accepted as midnight; anything else is 400. (Task 1 test `normalize_timestamp_forms`)

---

## File Structure

- Create `src/competitions.rs` — competition types, CRUD, validation, season/tournament membership, `Scope`.
- Create `src/competition_handlers.rs` — HTTP handlers for `/competitions` and `PUT /sessions/{id}/tournament`.
- Modify `src/db.rs` — `competitions` table, `sessions.tournament_id` migration.
- Modify `src/elo.rs` — shared replay core; `competition_ratings`.
- Modify `src/models.rs` — `Session` carries tournament; `insert_session` takes it; stats functions take `Option<&Scope>`.
- Modify `src/handlers.rs` — `StatsQuery.competition`, scoped stats/Elo handlers, `create_session` tournament, `SessionView` fields, OpenAPI registration.
- Modify `src/main.rs` — `mod` declarations, routes.
- Modify `frontend.html` — pickers, tournament on create/detail, management tab.
- Modify `README.md`, `AGENTS.md` (API list only), `Cargo.toml` (release task).

---

### Task 1: Schema and competitions model

**Files:**
- Modify: `src/db.rs` (`init_schema`, new `migrate_add_session_tournament`, call it in `open` before the `foreign_keys` pragma)
- Create: `src/competitions.rs`
- Modify: `src/main.rs` (`mod competitions;`)
- Modify: `src/models.rs` (`Session`, `get_session`, `list_sessions`, `insert_session`)
- Test: `#[cfg(test)] mod tests` in `src/competitions.rs`

**Interfaces:**
- Produces (in `src/competitions.rs`):
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)] #[serde(rename_all = "lowercase")] pub enum Kind { Season, Tournament }` stored as `'season'`/`'tournament'`.
  - `#[derive(Debug, Clone, Serialize, ToSchema)] pub struct Competition { pub id: i64, pub kind: Kind, pub name: String, pub starts_at: String, pub ended_at: Option<String>, pub ends_at: Option<String>, pub current: bool }` — `ends_at` = next season's `starts_at` (seasons only, else `None`); `current` = is the current season (always `false` for tournaments; tournaments are active iff `ended_at` is `None`).
  - `pub enum CompetitionError { Invalid(String), NotFound, Db(rusqlite::Error) }` with `From<rusqlite::Error>` and `Display`.
  - `pub fn normalize_timestamp(s: &str) -> Option<String>`
  - `pub fn create(conn: &Connection, kind: Kind, name: &str, starts_at: &str) -> Result<i64, CompetitionError>`
  - `pub fn list(conn: &Connection, kind: Option<Kind>, now: &str) -> rusqlite::Result<Vec<Competition>>` — newest `starts_at` first.
  - `pub fn get(conn: &Connection, id: i64, now: &str) -> rusqlite::Result<Option<Competition>>`
  - `#[derive(Default)] pub struct CompetitionPatch { pub name: Option<String>, pub starts_at: Option<String>, pub ended_at: Option<Option<String>> }`
  - `pub fn update(conn: &Connection, id: i64, patch: &CompetitionPatch) -> Result<(), CompetitionError>`
  - `pub fn delete(conn: &Connection, id: i64) -> rusqlite::Result<bool>`
  - `pub fn session_ids(conn: &Connection, c: &Competition) -> rusqlite::Result<Vec<i64>>` — ascending.
  - `pub fn set_session_tournament(conn: &Connection, session_id: i64, tournament_id: Option<i64>, require_active: bool) -> Result<(), CompetitionError>`
  - `pub fn now_string() -> String` (local now, `%Y-%m-%d %H:%M:%S`).
- Produces (in `src/models.rs`): `Session` gains `pub tournament_id: Option<i64>, pub tournament_name: Option<String>`; `insert_session(conn, started_at, duration_s, team1, team2, tournament_id: Option<i64>) -> Result<i64>`.

Validation rules (all → `CompetitionError::Invalid`): name trimmed non-empty, ≤ 50 chars; `starts_at` must normalize; a season's `starts_at` must not equal another season's; `ended_at` only for tournaments and must normalize; `set_session_tournament` target must be kind `Tournament` (and active when `require_active`). Unknown competition or session → `NotFound`.

- [ ] **Step 1: Write the failing tests** in `src/competitions.rs`. Helper `fn session_at(conn, ts) -> i64` inserts a session row directly.

```rust
#[test] fn normalize_timestamp_forms() {
    assert_eq!(normalize_timestamp("2026-12-01").as_deref(), Some("2026-12-01 00:00:00"));
    assert_eq!(normalize_timestamp(" 2026-12-01 18:30:00 ").as_deref(), Some("2026-12-01 18:30:00"));
    assert_eq!(normalize_timestamp("12/01/2026"), None);
    assert_eq!(normalize_timestamp("2026-13-01"), None);
    assert_eq!(normalize_timestamp(""), None);
}
#[test] fn migration_is_idempotent() {
    // open_temp twice on the same path; sessions has exactly one tournament_id column
}
#[test] fn season_membership_and_ends_at() {
    // seasons S1 @ 2026-01-01, S2 @ 2026-06-01; sessions @ 2025-12-31, 2026-03-01, 2026-07-01
    // session_ids(S1) == [2026-03-01 session]; session_ids(S2) == [2026-07-01 session]
    // get(S1).ends_at == Some("2026-06-01 00:00:00"); get(S2).ends_at == None
}
#[test] fn season_boundary_is_inclusive() {
    // S1 @ 2026-01-01, S2 @ 2026-06-01 00:00:00, session @ 2026-06-01 00:00:00 → in S2 only
}
#[test] fn future_season_is_not_current() {
    // S1 @ 2026-01-01, S2 @ 2027-01-01, now = "2026-11-30 12:00:00"
    // list(..).current: S1 true, S2 false; session @ 2026-11-30 is in S1
}
#[test] fn duplicate_season_start_rejected() {
    // second season with same starts_at → Err(Invalid(_)); tournament with same starts_at → Ok
}
#[test] fn tournament_membership_and_tagging() {
    // T active; set_session_tournament(s, Some(T), true) ok → session_ids(T) == [s]
    // set_session_tournament(s, Some(season_id), false) → Invalid
    // set_session_tournament(s, Some(999), false) → NotFound; (999 session) → NotFound
    // finish T (ended_at = Some(Some(..))): require_active=true → Invalid; require_active=false → Ok
    // set_session_tournament(s, None, false) → untagged, session_ids(T) == []
}
#[test] fn deleting_tournament_untags_sessions() {
    // tag session to T, delete(T) == true; models::get_session(s).tournament_id == None; session still in its season
}
#[test] fn ended_at_rejected_for_season() {
    // update(season, ended_at: Some(Some("2026-12-01"))) → Invalid
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test competitions::`
Expected: compile errors / FAIL (module items not defined).

- [ ] **Step 3: Implement**
  - `db.rs`: add the `competitions` table from the spec to `init_schema` (`CREATE TABLE IF NOT EXISTS`). Add `migrate_add_session_tournament`: if `pragma_table_info('sessions')` has no `tournament_id`, run `ALTER TABLE sessions ADD COLUMN tournament_id INTEGER REFERENCES competitions(id) ON DELETE SET NULL`. Call it after the existing migrations and before the `foreign_keys` pragma.
  - `competitions.rs`: season membership via `ends_at` — `started_at >= starts_at AND (ends_at IS NULL OR started_at < ends_at)`; compute `ends_at` as `SELECT MIN(starts_at) FROM competitions WHERE kind='season' AND starts_at > ?`. `current` = season whose `starts_at <= now` and (`ends_at` is None or `now < ends_at`).
  - `models.rs`: select `s.tournament_id, c.name` via `LEFT JOIN competitions c ON c.id = s.tournament_id` in `get_session`/`list_sessions`; `insert_session` writes `tournament_id`. Update existing callers to pass `None` (handlers change in Task 3).

- [ ] **Step 4: Run all tests**

Run: `cargo test`
Expected: all pass (previous 18 + new).

- [ ] **Step 5: Commit**

```bash
git add src/db.rs src/competitions.rs src/main.rs src/models.rs src/handlers.rs
git commit -m "feat: competitions table, season/tournament membership"
```

---

### Task 2: Shared Elo replay core and competition Elo

**Files:**
- Modify: `src/elo.rs`
- Test: `#[cfg(test)] mod tests` in `src/elo.rs`

**Interfaces:**
- Produces:
  - `pub struct ReplayMatch { pub id: i64, pub team1: Vec<i64>, pub team2: Vec<i64>, pub team1_score: Option<i64>, pub team2_score: Option<i64>, pub winner: Option<i64> }`
  - `pub fn load_replay_matches(conn: &Connection, session_ids: Option<&[i64]>) -> Result<Vec<ReplayMatch>>` — ordered by match id; `None` = all matches.
  - `pub fn replay(matches: &[ReplayMatch], on_snapshot: impl FnMut(i64 /*match_id*/, i64 /*player_id*/, f64 /*unrounded rating*/)) -> HashMap<i64, (f64, u32)>` — player id → (unrounded rating, matches played); matches with an empty team are skipped.
  - `pub fn competition_ratings(conn: &Connection, session_ids: &[i64]) -> Result<Vec<EloRating>>` — ratings rounded to 2 dp, only players with ≥ 1 match, sorted rating desc then name asc.
- `recalculate_in` keeps its signature and stored output; it becomes `load_replay_matches(conn, None)` + `replay(...)` writing rounded snapshots.

- [ ] **Step 1: Write the failing tests**

```rust
#[test] fn competition_ratings_match_global_over_everything() {
    // seed 1v1 with three matches, recalc; competition_ratings over all session ids
    // == get_elo_ratings filtered to matches > 0 (same ids, same ratings, same match counts)
}
#[test] fn competition_ratings_start_fresh() {
    // two sessions; Alice wins every match. competition_ratings(&[second session]) gives Alice
    // exactly INITIAL_RATING + K_FACTOR / 2.0 after one 10-9 win, regardless of session 1
}
#[test] fn competition_ratings_empty() {
    // competition_ratings(&conn, &[]) is Ok(vec![]); also for a session with no matches
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test elo::`
Expected: compile errors (functions not defined).

- [ ] **Step 3: Implement** the four items above; move the per-match update math out of `recalculate_in` into `replay` unchanged (same expected score, MOV factor, draw handling, team averaging, team1-then-team2 order with expectations computed before any update).

- [ ] **Step 4: Run all tests, then the global regression check**

Run: `cargo test`
Expected: all pass, including the existing Elo tests unchanged.

Regression check (as in AGENTS.md): build the pre-task commit in a scratch worktree, run both binaries on separate copies of `data/dev/tftimer.db` (ports 8083/8084, `TFTIMER_DISABLE_BACKUP=1`), `POST /elo/recalculate` on both, then diff `/elo/ratings`, `/stats`, `/stats?by=elo`, `/stats/teams`, `/stats/global`, and every `/players/{id}`.
Expected: zero differences.

- [ ] **Step 5: Commit**

```bash
git add src/elo.rs
git commit -m "refactor: shared Elo replay core; add competition_ratings"
```

---

### Task 3: Competition API and session tagging

**Files:**
- Create: `src/competition_handlers.rs`
- Modify: `src/main.rs` (`mod competition_handlers;`, routes), `src/handlers.rs` (`CreateSession.tournament_id`, `create_session`, `SessionView`, `session_view`, `CreateSessionResponse`, `ApiDoc` paths/schemas)
- Test: `#[cfg(test)] mod tests` in `src/competition_handlers.rs` for request validation helpers; endpoint behaviour verified against dev in Step 4.

**Interfaces:**
- Consumes: everything Task 1 produces.
- Produces routes:
  - `GET /competitions?kind=season|tournament` → `200 [Competition]` (invalid `kind` → 400)
  - `POST /competitions` body `{kind, name, starts_at?}` → `201 Competition`; `Invalid` → 400
  - `PATCH /competitions/{id}` body `{name?, starts_at?, ended_at?}` where `ended_at: null` reopens → `200 Competition`; 404 / 400
  - `DELETE /competitions/{id}` → `200 {"success": true}`; 404
  - `PUT /sessions/{id}/tournament` body `{"tournament_id": <id>|null}` → `200 SessionView`; `NotFound` → 404, `Invalid` → 400 (`require_active = false`)
  - `POST /sessions` accepts `tournament_id: Option<i64>`; `require_active = true`; unknown → 404, season/finished → 400. Validate before inserting; insert + tag in one transaction.
  - `SessionView` and `CreateSessionResponse` gain `tournament_id: Option<i64>`, `tournament_name: Option<String>`, both `skip_serializing_if = "Option::is_none"`.
- PATCH must tell an absent `ended_at` from `null` without adding dependencies: declare it as `#[serde(default)] ended_at: Option<serde_json::Value>` — absent → leave as is, `Null` → reopen, string → finish (normalized), anything else → 400. Same pattern for `tournament_id` in `PUT /sessions/{id}/tournament` is not needed (the field is required there; `null` untags).

- [ ] **Step 1: Write failing tests** for the pure helper `fn parse_kind(s: Option<&str>) -> Result<Option<Kind>, HttpResponse>`: `None`→`Ok(None)`, `"season"`→`Ok(Some(Season))`, `"Tournament"`→`Ok(Some(Tournament))` (case-insensitive), `"league"`→`Err` with status 400.

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test competition_handlers::`
Expected: FAIL (not defined).

- [ ] **Step 3: Implement** handlers using `connect()`, `not_found`, `server_error` from `handlers.rs` (make them `pub(crate)`), map `CompetitionError` → HTTP as above, register paths and `Competition`/`Kind` schemas in `ApiDoc`, add routes in `main.rs`.

- [ ] **Step 4: Verify against dev**

Run: `cargo test`, then (re)start dev with `./run-dev.sh` and run:
```bash
curl -s -XPOST localhost:8082/competitions -H 'Content-Type: application/json' -d '{"kind":"tournament","name":"Test Cup"}'   # 201
curl -s -XPOST localhost:8082/competitions -H 'Content-Type: application/json' -d '{"kind":"season","name":"S","starts_at":"12/01/2026"}'   # 400
curl -s -XPOST localhost:8082/sessions -H 'Content-Type: application/json' -d '{"team1":["A"],"team2":["B"],"tournament_id":<T>}'   # 201, tournament_name "Test Cup"
curl -s -XPUT localhost:8082/sessions/<S>/tournament -H 'Content-Type: application/json' -d '{"tournament_id":null}'   # 200, no tournament fields
curl -s -XPATCH localhost:8082/sessions/<S> -H 'Content-Type: application/json' -d '{}'   # still ends the session (duration set)
curl -s localhost:8082/sessions | head -c 300   # untagged sessions have no tournament fields
```
Expected: statuses as commented. Delete the test competition afterwards.

- [ ] **Step 5: Commit**

```bash
git add src/competition_handlers.rs src/handlers.rs src/main.rs
git commit -m "feat: competitions API and session tournament tagging"
```

---

### Task 4: Competition-scoped stats and Elo

**Files:**
- Modify: `src/competitions.rs` (`Scope`), `src/models.rs` (`player_full_stats`, `global_stats`, `team_stats`), `src/handlers.rs` (`StatsQuery`, `player_stats`, `global_stats`, `team_stats_handler`, `elo_ratings_handler`, `models_team_stats`, response structs), `src/main.rs` tests (update `team_stats` call sites)
- Test: `#[cfg(test)] mod scope_tests` in `src/models.rs`

**Interfaces:**
- Consumes: `competitions::{get, session_ids, Competition}`, `elo::competition_ratings`.
- Produces:
  - `pub struct Scope { pub competition: Competition, pub session_ids: Vec<i64>, pub ratings: HashMap<i64, f64> }` and `pub fn load_scope(conn: &Connection, id: i64, now: &str) -> rusqlite::Result<Option<Scope>>` in `competitions.rs`; `impl Scope { pub fn sql_ids(&self) -> String }` returns `"(1,2,3)"` (`"()"` when empty — valid in SQLite). Ids are integers from the DB, so inlining is safe.
  - `player_full_stats(conn, range, name, scope: Option<&Scope>)`, `global_stats(conn, range, scope: Option<&Scope>)`, `team_stats(conn, session_id, filter_player_name, scope: Option<&Scope>)`. With `Some(scope)`: sessions restricted by `s.id IN {sql_ids}`, matches by `m.session_id IN {sql_ids}`; `global_stats.players` counts distinct players in scoped matches; team `elo_rating` is the average of `scope.ratings` (1200 for a missing player). With `None`: SQL text identical to today.
  - `StatsQuery.competition: Option<i64>`; `GET /elo/ratings?competition=<id>` (new `EloRatingsQuery { competition: Option<i64> }`).
  - With a competition: the `elo_rating` column and `by=elo` sort use `scope.ratings`; rows with `matches == 0` are dropped; responses carry `competition: Option<Competition>` (`skip_serializing_if = "Option::is_none"`). Unknown id → 404.

- [ ] **Step 1: Write the failing tests** (seed: S1 @ 2026-01-01 and S2 @ 2026-06-01; one session in each; tournament T tagging the S2 session; Alice beats Bob in S1, Bob beats Alice in S2)

```rust
#[test] fn scoped_player_stats() {
    // scope(S2): Alice 0 wins 1 loss, Bob 1 win 0 losses; scope(T) identical to scope(S2)
    // unscoped: Alice 1-1, Bob 1-1 (tournament match counts in season AND global)
}
#[test] fn scoped_ratings_are_fresh() {
    // load_scope(S2).ratings[Bob] == INITIAL_RATING + K_FACTOR / 2.0 (one 1-goal win)
}
#[test] fn scoped_global_stats() {
    // global_stats(range None, scope S1): sessions 1, matches 1, players 2
}
#[test] fn scoped_team_stats_uses_competition_elo() {
    // team_stats(None, None, scope S2): team "Bob" elo_rating == INITIAL_RATING + K_FACTOR / 2.0
}
#[test] fn scoped_stats_empty_competition() {
    // new season S3 @ 2027-01-01 with no sessions: player_full_stats → rows all 0 matches,
    // global_stats → sessions 0, matches 0, avg_match_s 0.0; team_stats → []
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test scope_tests`
Expected: compile errors (new parameters / `Scope` not defined).

- [ ] **Step 3: Implement** the interfaces above; pass `None` at every existing call site.

- [ ] **Step 4: Run tests and the global regression check**

Run: `cargo test` → all pass. Repeat Task 2's regression diff against the pre-feature commit (`a4dee1a`): every unscoped stats/Elo/player response identical. Then on dev: `curl "localhost:8082/stats?competition=999"` → 404; create a season starting now → `curl "localhost:8082/stats?competition=<id>"` → 200 with `"players":[]`.

- [ ] **Step 5: Commit**

```bash
git add src/competitions.rs src/models.rs src/handlers.rs src/main.rs
git commit -m "feat: competition-scoped stats and Elo"
```

---

### Task 5: Frontend

**Files:**
- Modify: `frontend.html`

**Interfaces:**
- Consumes: Task 3 and Task 4 endpoints.
- Produces (in the `app` object): `competitions: []`, `async loadCompetitions()` (fetch `/competitions`, store, then `renderCompetitionPickers()`), `renderCompetitionPickers()`, `async loadCompetitionsView()`, `async createCompetition(e)`, `async updateCompetition(id, patch)`, `async deleteCompetition(id)`, `async setSessionTournament(sessionId, tournamentId)`.
- Element ids: `global-competition`, `stats-competition`, `team-stats-competition` (pickers, first option `""` = "All Time"); `session-tournament` (create form); `session-detail-tournament` (session modal); view `<div id="competitions" class="hidden">` with nav button `app.show('competitions')` labelled "Seasons & Tournaments".

- [ ] **Step 1: Implement**
  - Pickers sit before each existing Range select; options: All Time, then seasons (newest first, `(current)` suffix), then tournaments (`(active)` / `(finished)` suffix). Value = competition id. `loadStats`, `loadTeamStats`, `loadGlobalStats` append `competition=<id>` when set; when a competition is selected, show `"Showing: <name>"` above the table.
  - Create Session: "Tournament" select with "None" + active tournaments; send `tournament_id` only when chosen.
  - Session modal: show the tournament name (or "None") with a select of all tournaments (active first, then finished) + "None"; change calls `PUT /sessions/{id}/tournament` and refreshes the modal.
  - Seasons & Tournaments view: "Start new season" (name, optional start date), "Create tournament" (name, optional start), list each with rename, finish/reopen (tournaments), delete (with `confirm()`); refresh pickers after every change. Show API `error` text in the view's error box.
  - Call `loadCompetitions()` in `init()`.

- [ ] **Step 2: Verify in the browser against dev** (`./run-dev.sh`, http://127.0.0.1:8082)
  1. All pickers default to All Time and the Stats/Global numbers equal what the stable UI shows for the same data (spot-check top 3 players).
  2. Start a season → it appears as `(current)` in all three pickers; selecting it shows an empty leaderboard without errors.
  3. Create tournament "Test Cup", start a session tagged to it, add a 10-5 match → Stats with "Test Cup" selected shows exactly those two teams' players with Elo 1200 ± the match change; the season shows them too; All Time still includes them.
  4. Untag the session from the modal → "Test Cup" leaderboard empties.
  5. Finish "Test Cup" → it disappears from the Create Session dropdown but stays in the session-modal dropdown and the pickers.
  6. Delete the test season and tournament.
  Expected: every check as described, no console errors.

- [ ] **Step 3: Commit**

```bash
git add frontend.html
git commit -m "feat: seasons and tournaments UI"
```

---

### Task 6: Docs and release preparation

**Files:**
- Modify: `README.md` (API section: new endpoints and `competition` param), `AGENTS.md` (one line under "Critical invariants": competition Elo is computed on demand from `elo::replay`, never stored), `Cargo.toml` (`version = "0.4.0"`), `Cargo.lock` (via `cargo build`)

- [ ] **Step 1: Update docs and bump version**; run `cargo build` so `Cargo.lock` updates.

- [ ] **Step 2: Final verification**

Run: `cargo test` → all pass; `cargo clippy` → no new warnings in files this plan created.

- [ ] **Step 3: Commit and tag** (one commit, per AGENTS.md)

```bash
git add README.md AGENTS.md Cargo.toml Cargo.lock
git commit -m "v0.4.0 - seasons and tournaments"
git tag release/0.4.0
```

- [ ] **Step 4: Hand over to the user — do not do these yourself**

Ask the user to:
1. Run `PRAGMA foreign_key_check;` on a **copy** of the stable DB (must return no rows).
2. Approve/run `cargo build --release`.
3. `cp frontend.html data/stable/`.
4. Restart stable (`./run-stable.sh`), then create the new season and the tournament in the Seasons & Tournaments tab.
