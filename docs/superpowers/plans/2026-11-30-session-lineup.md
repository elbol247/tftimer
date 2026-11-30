# Session Current Lineup Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Store a per-session current lineup that new matches default to, that is changed with one click-to-move action, and that the UI shows and predicts for.

**Architecture:** New `session_lineup` table owned by a new `src/lineup.rs` module (read, replace, backfill). `models::insert_match` defaults to and updates the lineup. A `PUT /sessions/{id}/lineup` endpoint and a `lineup` field on `SessionView` expose it; `frontend.html` gets a lineup block, a chip-based team editor, and server-side prediction via `POST /elo/predict`.

**Tech Stack:** Rust, actix-web, rusqlite (bundled SQLite), utoipa, vanilla JS in `frontend.html`.

**Spec:** `docs/superpowers/specs/2026-11-30-session-lineup-design.md`

## Global Constraints

- Read `AGENTS.md` first. Never touch `data/stable/` or `target/release/`; never run `cargo build --release`; never start/stop the stable server (port 8081).
- Dev only: `./run-dev.sh` (port 8082, `data/dev/tftimer.db`). Tests use `db::open_temp`.
- `session_players` keeps meaning **starting teams**; do not change what it stores (daily summary depends on it).
- Lineup writes never trigger Elo recalculation; match writes still go through `handlers::write_and_rerate`.
- Editing or deleting a match never changes the current lineup.
- Every schema step in `db::open` must be idempotent and run before `PRAGMA foreign_keys`.
- Commit messages end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. Lineup PUT with the same player on both sides (any case, e.g. `alice`/`Alice`) → 400, lineup unchanged. Test in Task 3.
2. Lineup PUT with an empty team → 400. Test in Task 3.
3. Backfill on an existing DB: a session with matches gets the **last** match's lineup, a session with no matches gets its starting teams, and re-running `open` does not duplicate or overwrite rows (including a lineup changed after backfill). Tests in Task 1.
4. Deleting or editing the last match leaves the lineup alone (new match still uses the lineup, not the remaining last match). Test in Task 2.
5. Change-teams UI with a team emptied out (all players moved to one side) → Save disabled, nothing sent. Manual check in Task 4.

---

### Task 1: Lineup storage, read/replace, backfill

**Files:**
- Create: `src/lineup.rs`
- Modify: `src/main.rs:1-7` (add `mod lineup;`), `src/db.rs` (`init_schema` table, `open` calls backfill), `src/models.rs` (`insert_session` writes lineup)

**Interfaces:**
- Produces:
  - `lineup::get_lineup(conn: &Connection, session_id: i64) -> rusqlite::Result<(Vec<Player>, Vec<Player>)>` — (team1, team2), each ordered by player id.
  - `lineup::set_lineup(conn: &Connection, session_id: i64, team1: &[String], team2: &[String]) -> rusqlite::Result<()>` — deletes the session's rows, then inserts via `models::get_or_create_player`. No own transaction; caller supplies one when atomicity with other writes matters.
  - `lineup::backfill(conn: &Connection) -> rusqlite::Result<()>` — only for sessions with zero `session_lineup` rows.

- [ ] **Step 1: Write failing tests** in `src/lineup.rs` `#[cfg(test)] mod tests` (use `db::open_temp`, clean up the file like `competitions.rs` tests):
  - `set_then_get_roundtrip`: insert session via `models::insert_session(team1=["A","B"], team2=["C","D"])`; assert `get_lineup` == (A,B) vs (C,D) names; `set_lineup(["A","C"],["B","D"])`; assert new names; assert `db::get_session_teams` still returns (A,B) vs (C,D).
  - `backfill_uses_last_match_then_starting_teams`: insert two sessions via raw SQL into `sessions` + `session_players` only (no lineup rows); session 1 gets two matches via raw SQL (`matches` + `match_players`), the second with lineup (A,C) vs (B,D); session 2 none. `DELETE FROM session_lineup`, call `backfill`; assert session 1 lineup = (A,C) vs (B,D), session 2 = its starting teams.
  - `backfill_is_idempotent_and_keeps_changes`: after backfill, `set_lineup` session 1 to (A,D) vs (B,C), call `backfill` again; assert unchanged and `SELECT COUNT(*) FROM session_lineup WHERE session_id=1` == 4.

- [ ] **Step 2: Run** `cargo test lineup` — Expected: FAIL (module/functions missing).

- [ ] **Step 3: Implement.** Table in `init_schema`:
  ```sql
  CREATE TABLE IF NOT EXISTS session_lineup (
      session_id INTEGER NOT NULL,
      player_id  INTEGER NOT NULL,
      team       INTEGER NOT NULL,  -- 1 or 2 (current lineup)
      PRIMARY KEY (session_id, player_id),
      FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE,
      FOREIGN KEY (player_id)  REFERENCES players(id)
  );
  ```
  Backfill as two `INSERT ... SELECT` statements restricted to `session_id NOT IN (SELECT session_id FROM session_lineup)`: first from `match_players` of each session's `MAX(matches.id)`, then from `session_players` for sessions still without rows (use `INSERT OR IGNORE`; skip `team NOT IN (1,2)` legacy rows). Call `crate::lineup::backfill(&conn)?` in `db::open` after the existing migrations, before the `foreign_keys` pragma. In `insert_session`, call `lineup::set_lineup(&tx, session_id, team1, team2)?` before commit.

- [ ] **Step 4: Run** `cargo test` — Expected: all PASS.

- [ ] **Step 5: Commit** `feat: session_lineup table, read/replace, backfill`

### Task 2: Matches default to and update the lineup

**Files:**
- Modify: `src/models.rs` (`insert_match`)
- Test: `src/lineup.rs` tests module

**Interfaces:**
- Consumes: `lineup::get_lineup`, `lineup::set_lineup` (Task 1).
- Produces: `insert_match` signature unchanged; behavior: empty team → that side from current lineup; after insert, `set_lineup(session, resolved_team1, resolved_team2)`.

- [ ] **Step 1: Write failing tests:**
  - `blank_match_uses_lineup_not_starting_teams`: session (A,B) vs (C,D); `set_lineup` (A,C) vs (B,D); `insert_match(&conn, sid, &[], &[], Some(10), Some(5), Some(1))`; assert `get_matches_for_session` last match team names == (A,C) vs (B,D).
  - `explicit_match_teams_become_lineup`: `insert_match` with (A,D) vs (B,C); assert `get_lineup` == (A,D) vs (B,C).
  - `delete_and_edit_do_not_touch_lineup`: after an explicit (A,D) vs (B,C) match, `set_lineup` to (A,B) vs (C,D); `models::replace_match_players` on that match to (A,C)/(B,D) and then `models::delete_match` it; assert `get_lineup` still (A,B) vs (C,D).

- [ ] **Step 2: Run** `cargo test lineup` — Expected: first two FAIL.

- [ ] **Step 3: Implement** in `insert_match`: replace `db::get_session_teams` with `lineup::get_lineup`; after inserting match players, `lineup::set_lineup(tx, session_id, &resolved_team1, &resolved_team2)?`. Update the doc comment. Leave `db::get_session_teams` for starting teams.

- [ ] **Step 4: Run** `cargo test` — Expected: all PASS.

- [ ] **Step 5: Commit** `feat: new matches default to and update the current lineup`

### Task 3: Lineup in the API

**Files:**
- Modify: `src/models.rs` (`Session` gains `lineup_team1`, `lineup_team2: Vec<Player>`, filled in `get_session` and `list_sessions` via `lineup::get_lineup(...).unwrap_or_default()`), `src/handlers.rs` (DTOs, view, handler, OpenAPI registration), `src/main.rs` (route)

**Interfaces:**
- Produces:
  - `SessionView.lineup: LineupView` where `#[derive(Serialize, ToSchema)] pub struct LineupView { pub team1: Vec<Player>, pub team2: Vec<Player> }`.
  - `#[derive(Deserialize, ToSchema)] pub struct SetLineup { pub team1: Vec<String>, pub team2: Vec<String> }` (both required — missing field = 400).
  - `fn validate_lineup(team1: &[String], team2: &[String]) -> Result<(), HttpResponse>`: each team non-empty (`"Provide at least one player in team1."` / `team2`), then `validate_match_input(team1, team2, &None, None)`.
  - `pub async fn set_session_lineup(path: web::Path<i64>, data: web::Json<SetLineup>) -> impl Responder` at `PUT /sessions/{id}/lineup`: validate → 404 if session missing → `set_lineup` in a transaction → 200 with `session_view` of reloaded session.

- [ ] **Step 1: Write failing tests** in `handlers.rs` (new `#[cfg(test)] mod test_lineup`):
  - `validate_lineup_rejects_empty_team`: `validate_lineup(&[], &["B".into()])` is Err with status 400; same for empty team2.
  - `validate_lineup_rejects_player_on_both_sides`: `(["Alice"], ["alice"])` → Err 400.
  - `validate_lineup_accepts_valid`: `(["A","B"],["C"])` → Ok.
  - `set_lineup_requires_both_fields`: `serde_json::from_str::<SetLineup>(r#"{"team1":["A"]}"#)` is Err.
  - `session_view_includes_lineup`: build a `Session` with distinct starting/lineup players; `serde_json::to_value(session_view(&s))` has `lineup.team1[0].name` == lineup name and `team1[0].name` == starting name.

- [ ] **Step 2: Run** `cargo test test_lineup` — Expected: FAIL to compile (missing items).

- [ ] **Step 3: Implement** the items above; register the handler and `SetLineup`, `LineupView` in the utoipa `OpenApi` derive next to `set_session_tournament`'s neighbors; add the route next to `/sessions/{id}/tournament` in `main.rs`.

- [ ] **Step 4: Run** `cargo test` — Expected: all PASS. Then `./run-dev.sh` (background) and verify with curl on 8082: create a session, `PUT /sessions/{id}/lineup` swapping two players → 200 with new `lineup`; same player both sides → 400; `POST /sessions/{id}/matches` with `{}` teams → match uses new lineup.

- [ ] **Step 5: Commit** `feat: PUT /sessions/{id}/lineup and lineup in session responses`

### Task 4: Frontend — current lineup block, change teams, prediction

**Files:**
- Modify: `frontend.html` (`renderSessionCard` ~line 788, `showSessionDetail` ~800-1045)

**Interfaces:**
- Consumes: `session.lineup.{team1,team2}` (Task 3), `PUT /sessions/{id}/lineup`, `POST /elo/predict` (`{team1:[ids],team2:[ids]}` → `{team1_win_prob, team2_win_prob}` as 0–1 fractions).
- Produces (reused by Task 5): `renderTeamPicker(containerId, team1Players, team2Players)` — renders two columns of chips; clicking a chip moves it to the other column; `readTeamPicker(containerId) -> {team1: [names], team2: [names]}`.

- [ ] **Step 1: Session card** shows `session.lineup` instead of `session.team1/team2`.
- [ ] **Step 2: Overview** replaces the Team 1/Team 2 box and the client-side prediction block (the `team1Players`/`playerRatings`/`calcTeamAvg` code and the `/elo/ratings` fetch) with a "Current lineup" block: both teams, the prediction from `/elo/predict` for the lineup ids (keep the existing percentage/colour styling; show nothing if the call fails), a **Change teams** button, and a "Started as: …" line only when the lineup's team sets differ from `team1/team2`.
- [ ] **Step 3: Change teams** opens the picker inline with the lineup; **Save** (disabled while either column is empty) PUTs `readTeamPicker` and re-renders via `showSessionDetail(id)` + `loadSessions()`; **Cancel** restores the block. Show the API error in the block on failure.
- [ ] **Step 4: Verify** on dev (8082) in the browser: swap two players → prediction and card update immediately and survive a page reload; move all players to one side → Save disabled; unchanged lineup → no "Started as" line.
- [ ] **Step 5: Commit** `feat: current lineup block with team picker and server prediction`

### Task 5: Frontend — match form without retyping

**Files:**
- Modify: `frontend.html` (match form markup ~lines 312-355, `addMatch` ~1250-1360, `editMatch` ~1469)

**Interfaces:**
- Consumes: `renderTeamPicker`, `readTeamPicker` (Task 4).

- [ ] **Step 1: Add mode:** remove the `match-team1`/`match-team2` text inputs; show the current lineup read-only (e.g. "Alice, Bob vs Carol, Dave") above the score; `addMatch` POSTs with `team1: [], team2: []` so the server uses the lineup.
- [ ] **Step 2: Edit mode:** `editMatch` shows a `renderTeamPicker` with that match's players in place of the read-only line; `addMatch` in edit mode PUTs `readTeamPicker` teams. Resetting the form (after save) returns to add mode.
- [ ] **Step 3: Verify** on dev: add three matches without typing names after a swap → all use the swapped lineup; edit an old match's teams via chips → that match changes, lineup block does not; delete the latest match → lineup unchanged.
- [ ] **Step 4: Run** `cargo test` — Expected: all PASS (no Rust changes, sanity).
- [ ] **Step 5: Commit** `feat: match form uses current lineup; chip editor for match teams`
