# Event Page Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Run a one-evening, one-table tournament (round robin, then a play-off) from an Event view inside tftimer, with lineup changes, a server-enforced lock and an optional event-scoped key.

**Architecture:** An event is a tournament (`competitions`, kind `tournament`) plus new tables keyed by `competition_id`. Pure logic (order, standings, play-off) lives in `src/events/` with unit tests; storage and the read model in `src/events/store.rs`; HTTP in `src/handlers/events.rs`. Every fixture's result is derived from its session's matches; every match write goes through `write_and_rerate`.

**Tech Stack:** Rust, Actix-web 4, rusqlite (bundled SQLite), single-file `frontend.html` (vanilla JS).

**Spec:** `docs/superpowers/specs/2026-12-11-event-page-design.md` (read it; section numbers below refer to it).

## Global Constraints

- Read `AGENTS.md` first. Dev DB only (`data/dev/tftimer.db`); never touch `data/stable/` or production; default port stays 8082.
- Every write that changes matches runs inside `handlers::matches::write_and_rerate` (one transaction with `elo::recalculate_in`).
- Schema changes only through `db::migrate`: additive (`CREATE TABLE IF NOT EXISTS`, `ALTER TABLE … ADD COLUMN`), idempotent, safe unattended on production; foreign keys stay OFF during migration.
- Event id == its `competitions.id` (kind `tournament`) everywhere in the API.
- Teams are exactly two players. Round-robin fixtures are best of 1; play-off ties best of 1|3|5, decided at `ceil(best_of/2)` wins.
- Errors: 400 invalid input, 403 wrong key, 404 unknown id, 409 state conflicts (closed event, event-owned session, tie already decided, …), JSON `{"error": "<message>"}` via `ApiError`.
- Every user-visible change gets a line under `## [Unreleased]` → `Added` in `CHANGELOG.md` (one line per task that adds something visible).
- Commits end with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Don't commit `Kapustnica 2026/` or any `.env`.
- Kill any orphan dev `tftimer.exe` on 8082 after running dev.

## Review Focus

1. **Double Start / double score** (two clicks, two tabs) on one fixture must not create two sessions: start/score reuse an existing session. Test in Task 5.
2. **A player in two active teams** (swap or add-team names someone already playing in another active team, or the same person twice in one team) must be refused with 400. Test in Task 6.
3. **Scoring a dropped fixture or one whose side isn't known yet** must answer 409, not create a session with a missing team. Test in Task 5 and Task 7.
4. **Deleting or re-scoring a round-robin fixture after the play-off has started** would change seeding under a running bracket: refuse with 409. Test in Task 7.
5. **An event key after close/reopen** must stay dead (closing revoked it; reopen doesn't revive it). Test in Task 9.

---

## File Structure

- Create `src/events/mod.rs`: shared types (`Stage`, `FixtureStatus`, `Side`, `EventError`) and `pub mod order; pub mod standings; pub mod playoff; pub mod store;`.
- Create `src/events/order.rs`: round-robin pairings and ordering (pure).
- Create `src/events/standings.rs`: round-robin table and tie-breaks (pure).
- Create `src/events/playoff.rs`: tie scoring rules, seeding, bracket sides (pure).
- Create `src/events/store.rs`: SQL for the event tables, the `EventView` read model, the 7a session guard queries.
- Create `src/handlers/events.rs`: all `/events` routes.
- Modify `src/db.rs` (migration), `src/main.rs` (`mod events;` + routes), `src/auth.rs` (event-scoped keys), `src/handlers/mod.rs` (`pub mod events;`), `src/handlers/{sessions,matches}.rs` and `src/competition_handlers.rs` (guard), `frontend.html`, `CHANGELOG.md`.

---

### Task 1: Round-robin order

**Files:** Create `src/events/mod.rs` (types only for now), `src/events/order.rs`; Modify `src/main.rs` (`mod events;`).

**Interfaces:**
- Produces:
  - `pub fn pairings(teams: &[i64]) -> Vec<(i64, i64)>`: every unordered pair once, lower team id/number first, in lexicographic order.
  - `pub fn plan(history: &[(i64, i64)], pending: &[(i64, i64)], late: &[i64]) -> Vec<(i64, i64)>`: returns `pending` reordered. `history` is the already played/started fixtures in play order (only its last two matter, for continuity). Fixtures involving a team in `late` come after all others (both groups ordered by the same cost). Cost, lexicographic: (number of three-in-a-row appearances, number of back-to-back appearances), counted over `history`'s tail + the result. Deterministic: same input → same output; ties broken by the input order of `pending`.
  - `pub fn cost(seq: &[(i64, i64)]) -> (usize, usize)`: (triples, back-to-backs) of a sequence; exported for tests and Task 6.

- [ ] **Step 1: Write the failing tests** in `src/events/order.rs` `#[cfg(test)]`:
  - `pairings_count`: `pairings(&[1,2,3,4,5,6]).len() == 15`, and for 7 teams `== 21`; no duplicates; `(1,2)` present, `(2,1)` absent.
  - `no_back_to_back_for_5_to_8`: for n in 5..=8, `cost(&plan(&[], &pairings(1..=n), &[])) == (0, 0)` (orders without any back-to-back exist for these sizes).
  - `no_triples_for_4`: `cost(&plan(&[], &pairings(&[1,2,3,4]), &[])).0 == 0`.
  - `deterministic`: two calls with the same input are equal.
  - `continuity_with_history`: `history = [(1,2)]`, pending = remaining 14 of 6 teams → first returned fixture involves neither 1 nor 2, and `cost(history ++ result) == (0,0)`.
  - `late_team_last`: 6 teams, `late = [5]` → every fixture containing 5 comes after every fixture without 5; `cost(..).0 == 0`.
  - `fast_enough`: n = 8 runs in under 200 ms (`std::time::Instant`).
- [ ] **Step 2: Run** `cargo test events::order` → FAIL (not defined).
- [ ] **Step 3: Implement** `pairings`, `cost`, `plan`. A depth-first search over the remaining fixtures with pruning on the current cost and a node budget (e.g. 200 000 nodes; return the best order found) is enough for ≤ 28 fixtures; try candidates in `pending` order for determinism.
- [ ] **Step 4: Run** `cargo test events::order` → PASS; `cargo test` → all pass.
- [ ] **Step 5: Commit** `feat: event round-robin ordering`.

### Task 2: Standings

**Files:** Create `src/events/standings.rs`.

**Interfaces:**
- Produces:
  - `pub struct RrResult { pub team_a: i64, pub team_b: i64, pub a: i64, pub b: i64 }` (a played round-robin fixture).
  - `#[derive(Serialize)] pub struct StandingRow { pub team: i64, pub played: u32, pub won: u32, pub drawn: u32, pub lost: u32, pub goals_for: i64, pub goals_against: i64 }`.
  - `pub fn table(teams: &[i64], results: &[RrResult]) -> Vec<StandingRow>`: ranked (spec §6): most wins, then goal difference, then head-to-head between exactly two tied teams (whoever won their match), then goals for, then lower team number. `teams` includes left teams (they keep their results).

- [ ] **Step 1: Write the failing tests**: `ranks_by_wins_then_difference`; `head_to_head_breaks_two_way_tie` (two teams equal on wins and difference, B beat A → B above A); `three_way_tie_skips_head_to_head` (falls through to goals for, then number); `draws_counted`; `team_with_no_matches_listed` (played 0, last); `kapustnica_2026` (real data, teams 1–7; `(team_a, team_b, a, b)`): `(1,2,10,8) (1,4,10,4) (2,3,5,10) (1,6,4,10) (1,3,3,10) (2,4,4,10) (3,6,10,3) (1,5,10,2) (2,6,6,10) (4,5,10,4) (5,6,4,10) (3,4,10,4) (2,5,10,4) (4,6,3,10) (3,5,10,0) (7,1,3,10) (7,4,4,10) (7,3,8,10) (7,6,4,10) (7,2,4,10) (7,5,3,10)` → order `[3, 6, 1, 4, 2, 5, 7]`; team 3 is 6-0 with 60:23; team 7 is 0-6 with 26:60.
- [ ] **Step 2: Run** `cargo test events::standings` → FAIL.
- [ ] **Step 3: Implement** `table`.
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat: event standings`.

### Task 3: Play-off rules

**Files:** Create `src/events/playoff.rs`; add `Side { A, B }` to `src/events/mod.rs`.

**Interfaces:**
- Produces:
  - `pub fn wins_needed(best_of: u8) -> u8` (= `best_of / 2 + 1`).
  - `pub enum TieState { Open { a: u8, b: u8 }, Decided { winner: Side, a: u8, b: u8 } }` and `pub fn tie_state(games: &[(i64, i64)], best_of: u8) -> TieState` (games in order; each `(a, b)` goals).
  - `pub fn check_game(games: &[(i64, i64)], best_of: u8, game: u8, a: i64, b: i64) -> Result<(), String>`: `game` is 1-based. Refuse: `a == b` ("A play-off game needs a winner."); `game == 0 || game > best_of`; `game > games.len() + 1` ("Enter game N first."); a new game when the tie is already decided ("The tie is already decided."); an edit that would make the tie decided before a later game that already exists ("This result would end the tie before game N; delete the tie and enter it again.").
  - `pub fn seeds(ranked: &[i64], size: u8) -> Vec<(i64, i64)>`: size 2 → `[(r1, r2)]`; size 4 → `[(r1, r4), (r2, r3)]`. `ranked` already excludes left teams.
  - `pub fn final_and_third(semi1: Option<(i64, i64)>, semi2: Option<(i64, i64)>) -> ((Option<i64>, Option<i64>), (Option<i64>, Option<i64>))`: each semi given as `(winner, loser)`; returns (final sides, third-place sides); side A comes from semi 1, side B from semi 2.

- [ ] **Step 1: Write the failing tests**: `best_of_1_3_5_decided_at_right_game` (1 → after 1 game; 3 → 2:0 and 2:1; 5 → 3:1, 3:2, not at 2:2); `no_draw`; `no_skipping`; `no_game_after_decided` (best of 3 at 2:0, game 3 refused); `edit_cannot_end_tie_early` (3 games 1:1 then game 3 exists; editing game 2 to make it 2:0 is refused); `edit_same_winner_allowed`; `seeding_top4_and_top2`; `bracket_fills_per_semi` (only semi 2 decided → final `(None, Some(w2))`, third `(None, Some(l2))`).
- [ ] **Step 2: Run** `cargo test events::playoff` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** → PASS.
- [ ] **Step 5: Commit** `feat: event play-off rules`.

### Task 4: Schema, create, read

**Files:** Modify `src/db.rs`; create `src/events/store.rs`, `src/handlers/events.rs`; modify `src/handlers/mod.rs`, `src/main.rs` (routes), `CHANGELOG.md`.

**Interfaces:**
- Consumes: Task 1 `pairings`, `plan`; Task 2 `table`; Task 3 `tie_state`, `final_and_third`.
- Produces:
  - Migration `migrate_add_events(conn)` called from `migrate`, creating (all `IF NOT EXISTS`):
    - `events(competition_id INTEGER PRIMARY KEY REFERENCES competitions(id) ON DELETE CASCADE, playoff_size INTEGER, best_of INTEGER, final_best_of INTEGER, third_place INTEGER, closed_at TEXT, reopened_by TEXT, reopened_at TEXT)`;
    - `event_teams(id INTEGER PRIMARY KEY AUTOINCREMENT, competition_id INTEGER NOT NULL REFERENCES events(competition_id) ON DELETE CASCADE, number INTEGER NOT NULL, status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','left')), late INTEGER NOT NULL DEFAULT 0, UNIQUE (competition_id, number))`;
    - `event_team_members(team_id INTEGER NOT NULL REFERENCES event_teams(id) ON DELETE CASCADE, slot INTEGER NOT NULL CHECK (slot IN (1,2)), player_id INTEGER NOT NULL REFERENCES players(id), PRIMARY KEY (team_id, slot))`;
    - `event_fixtures(id INTEGER PRIMARY KEY AUTOINCREMENT, competition_id INTEGER NOT NULL REFERENCES events(competition_id) ON DELETE CASCADE, stage TEXT NOT NULL CHECK (stage IN ('rr','semi','third','final')), seq INTEGER NOT NULL, team_a INTEGER REFERENCES event_teams(id), team_b INTEGER REFERENCES event_teams(id), best_of INTEGER NOT NULL DEFAULT 1, session_id INTEGER REFERENCES sessions(id) ON DELETE SET NULL, status TEXT NOT NULL DEFAULT 'open' CHECK (status IN ('open','dropped')))`.
  - `store::create_event(conn: &mut Connection, name: &str, teams: &[[String; 2]], now: &str) -> Result<i64, EventError>`: creates the tournament via `competitions::create(conn, Kind::Tournament, name, now)`, the event row, teams numbered 1..n in input order, members via `models::get_or_create_player`, and `rr` fixtures from `plan(&[], &pairings(..), &[])` with `seq` 1..; one transaction. Validation: 2..=12 teams; names validated like player names; no player twice across teams (case-insensitive, as `get_or_create_player` matches).
  - `store::load_event(conn: &Connection, id: i64, now: &str) -> Result<Option<EventView>, EventError>` and `store::list_events(conn, now) -> Result<Vec<EventSummary>, EventError>` (`EventSummary { id, name, starts_at, closed_at, teams: usize, played: usize, total: usize }`, newest first, open ones first).
  - `EventView` (Serialize): `id, name, starts_at, closed_at, reopened_by, reopened_at, playoff: Option<PlayoffSettings { size, best_of, final_best_of, third_place }>, teams: Vec<TeamView { id, number, status, late, members: Vec<MemberView { id, name, rating }> }>, fixtures: Vec<FixtureView { id, stage, seq, team_a, team_b, best_of, status, session_id, started_at, games: Vec<GameView { match_id, a, b }>, result: Option<[i64; 2]>, winner: Option<i64>, players_a: Vec<String>, players_b: Vec<String> }>, standings: Vec<StandingRow>, winner: Option<i64>, minutes_left: i64`.
    - `result` = the one game's score for `rr`, games won for a decided tie, `None` otherwise; `winner` = winning team id.
    - `players_a/b` come from the fixture's session (who actually played); empty until it has one.
    - Play-off sides that wait on a semi are resolved on read with `final_and_third` (team_a/team_b stay NULL in the table until the tie gets a session; see Task 7).
    - `rating` = current global Elo, the same number `GET /players` shows.
    - `minutes_left` (spec §10): average `duration_s` of the most recent 50 sessions that hold exactly one match and have `duration_s > 0`, else 600 s; times the remaining expected games: 1 per open unplayed `rr` fixture; for an undecided tie `max((best_of + wins_needed)/2 − games played, 1)` as a float; plus, while no play-off exists, nothing. Rounded up to a multiple of 5 minutes.
  - `EventError { NotFound(String), Invalid(String), Conflict(String), Db(rusqlite::Error) }` → `ApiError` 404/400/409/500.
  - Routes: `GET /events` → `Vec<EventSummary>`; `GET /events/{id}` → `EventView`; `POST /events` (admin) body `{ "name": String, "teams": [[String, String], …] }` → 201 + `EventView`. `PUT /events/{id}/teams` (admin) same `teams` body: replaces all teams and fixtures; 409 once any fixture has a session.

- [ ] **Step 1: Write the failing tests**
  - `db.rs`: `events_migration_is_idempotent` (migrate twice on `open_temp`; the four tables exist).
  - `store.rs`: `create_builds_teams_members_fixtures` (6 teams → 15 `rr` fixtures, `cost` == (0,0) over seq order, members resolved to player ids, a competition of kind tournament named as given); `create_rejects_player_in_two_teams` (`["Ann","Bob"],["ann","Cy"]` → `Invalid`); `create_rejects_one_team`; `view_round_trip` (load returns 15 fixtures, 6 teams, empty standings rows with played 0, `minutes_left == 150` on an empty DB: 15 × 10 min).
  - `handlers/events.rs` (via `auth::test_app()` + `db::test_env_db`, pattern from `handlers/teams.rs` tests): `post_events_requires_admin` (user key 403, admin 201); `put_teams_after_first_session_is_409` (create a session for fixture 1 directly through `store`, then PUT → 409).
- [ ] **Step 2: Run** `cargo test events` → FAIL.
- [ ] **Step 3: Implement** migration, store functions, handlers, routes. CHANGELOG: "Events: set up a one-evening tournament with fixed teams and a match order (`/events`)."
- [ ] **Step 4: Run** `cargo test` → PASS. Run dev (`./run-dev.sh`) on the dev DB: startup migrates without error; `curl -s localhost:8082/events` → `[]`. Kill dev.
- [ ] **Step 5: Commit** `feat: event storage, create and read`.

### Task 5: Scores

**Files:** Modify `src/events/store.rs`, `src/handlers/events.rs`, `src/handlers/matches.rs` (make `write_and_rerate` `pub(crate)`), `src/handlers/sessions.rs` (make `compute_elapsed_duration` `pub(crate)`).

**Interfaces:**
- Consumes: Task 3 `check_game`, `tie_state`; Task 4 store/view.
- Produces:
  - `store::ensure_session(conn: &mut Connection, event: i64, fixture: i64, key_id: i64, now: &str) -> Result<i64, EventError>`: returns the fixture's session, creating it if missing with `models::insert_session(conn, now, None, members(team_a), members(team_b), Some(event))` and `set_session_creator`. 409 if the fixture is `dropped`, if a side is unknown, or if the event is closed.
  - Routes (admin, or a key scoped to this event — Task 9 adds the scope; until then admin only):
    - `POST /events/{id}/fixtures/{fid}/start` → `EventView`.
    - `PUT /events/{id}/fixtures/{fid}/score` body `{ "a": i64, "b": i64, "game": u8? }`. `rr`: `game` absent or 1; draws allowed; scores 0..=99. Ties: `game` required, validated with `check_game` against the session's existing games. Creates or updates the match (`insert_match` / `update_match` with `winner` set from the scores) inside `write_and_rerate`. When an `rr` fixture gets its score or a tie becomes decided, set the session duration once (elapsed since start, `compute_elapsed_duration`; 60 s if that fails), as the helper did. → `EventView`.
    - `DELETE /events/{id}/fixtures/{fid}`: deletes the fixture's session with its matches (`models::delete_session(…, true)` inside `write_and_rerate`); fixture returns to unplayed. → `EventView`.

- [ ] **Step 1: Write the failing tests** (HTTP, admin key): `score_creates_session_and_match_and_rates` (session tagged with the tournament, one match, `match_ratings` rows exist, view `result == [10, 8]`); `rescore_updates_same_match` (match id unchanged); `start_twice_reuses_session` and `score_after_start_reuses_session` (Review Focus 1); `score_out_of_order_allowed` (fixture 5 before 1); `rr_draw_allowed`; `score_range_400` (-1, 100); `delete_returns_fixture_to_unplayed` (session gone, ratings recomputed); `dropped_fixture_score_409` (set status `dropped` via SQL; Review Focus 3); `user_key_403`; `elo_equals_manual_entry` (same scores entered through `POST /sessions` + `POST /sessions/{id}/matches` on a second temp DB give identical `match_ratings`).
- [ ] **Step 2: Run** `cargo test events` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` → PASS.
- [ ] **Step 5: Commit** `feat: event score entry`. CHANGELOG: "Events: enter scores in any order; each match is saved as a session in the event's tournament and counts for Elo."

### Task 6: Lineup changes during the evening

**Files:** Modify `src/events/store.rs`, `src/handlers/events.rs`.

**Interfaces:**
- Consumes: Task 1 `plan`, `pairings`; Task 5 sessions.
- Produces (all admin; 409 when closed; 409 once the play-off exists unless noted):
  - `PUT /events/{id}/teams/{tid}/members` `{ "players": [String, String] }`: rewrites `event_team_members` only. Allowed during the play-off too (affects ties without a session). 400 if a name is already in another *active* team or both names are the same player (Review Focus 2).
  - `POST /events/{id}/teams` `{ "players": [String, String] }`: next `number`, `late = 1`, adds `rr` fixtures against every active team, re-plans.
  - `POST /events/{id}/teams/{tid}/later`: sets `late = 1`, re-plans.
  - `POST /events/{id}/teams/{tid}/leave`: `status = 'left'`, its `rr` fixtures without a session → `dropped`. 409 if the team is in a play-off tie that has a session.
  - Re-plan (shared helper `store::replan(conn, event)`): `history` = fixtures with a session ordered by `seq`; `pending` = open `rr` fixtures without a session; `late` = teams with `late = 1`; write `seq` = history positions unchanged, then `plan(..)` results after the last history `seq`. Played/started fixtures never move.
  - Every response → `EventView`.

- [ ] **Step 1: Write the failing tests**: `swap_keeps_played_players` (score fixture 1 with Ann+Bob, swap Bob→Lukas, score a later fixture of that team: fixture 1's `players_a` still Ann+Bob and its `match_players` unchanged; the later one has Lukas; Elo for fixture 1 unchanged by the swap); `swap_rejects_player_in_other_team` and `swap_rejects_same_player_twice` (400); `add_team_appends_fixtures_late` (6 teams, 3 played, add team 7 → 21 fixtures, the 6 new ones after all other unplayed ones, played ones keep their `seq`, no triples); `later_moves_team_to_end`; `leave_drops_unplayed_keeps_results` (team 2 played 2 then leaves → its other 3 fixtures `dropped`, standings still show its 2 results, other teams' played counts reflect dropped fixtures not counting); `add_team_after_playoff_409`.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implement.** **Step 4: Run** `cargo test` → PASS.
- [ ] **Step 5: Commit** `feat: event lineup changes`. CHANGELOG: "Events: swap a player, add a team, push a late team's matches to the end, or drop a leaving team's remaining matches."

### Task 7: Play-off

**Files:** Modify `src/events/store.rs`, `src/handlers/events.rs`.

**Interfaces:**
- Consumes: Task 2 `table`; Task 3 `seeds`, `final_and_third`, `tie_state`; Task 5 scoring (ties use `game`).
- Produces:
  - `POST /events/{id}/playoff` (admin) `{ "size": 2|4, "best_of": 1|3|5, "final_best_of": 1|3|5 (default = best_of), "third_place": bool (ignored for size 2) }`. 409 unless every `rr` fixture has a result or is `dropped`; 409 if fewer active teams than `size`. Seeds from `table` with left teams removed. Size 4: fixtures `semi` (1v4, seq n+1), `semi` (2v3, n+2), `third` (if on, NULL sides, n+3), `final` (NULL sides, last). Size 2: one `final` with the top two. Stores settings on `events`.
  - `DELETE /events/{id}/playoff` (admin): removes play-off fixtures and settings; 409 if any tie has a session.
  - Third/final sides: resolved on read (Task 4 view). When such a tie gets its session (`ensure_session`), its resolved sides are written into `team_a/team_b` so they're fixed from then on; 409 while a side is unknown (Review Focus 3).
  - Guards: while any later tie (third/final) has a session, a semi can't be deleted and can't be re-scored so that its winner changes (409, "Match N is already set up from this semi-final; delete it first."). While a play-off exists, `rr` fixtures can't be scored, re-scored or deleted (409; Review Focus 4).
  - `EventView.winner` = the final's winner.

- [ ] **Step 1: Write the failing tests**: `playoff_needs_finished_round_robin`; `seeds_top4_from_standings` (Task 2's `kapustnica_2026` results → semis 3v4 and 6v1); `top2_single_final`; `best_of_3_series_in_one_session` (three games are three matches in one session); `final_waits_for_both_semis` (409, then sides fill: after semi 2 only, view shows final `team_b` resolved and `team_a` null); `semi_winner_flip_refused_after_final_started`; `semi_same_winner_rescore_ok`; `final_best_of_5_differs`; `rr_change_after_playoff_409`; `cancel_playoff_only_before_any_tie`; `left_team_not_seeded`.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implement.** **Step 4: Run** `cargo test` → PASS.
- [ ] **Step 5: Commit** `feat: event play-off`. CHANGELOG: "Events: play-off for the top 2 or 4 after the round robin, best of 1, 3 or 5, with an optional 3rd-place match."

### Task 8: Event sessions guard, close, reopen

**Files:** Modify `src/events/store.rs`, `src/handlers/events.rs`, `src/handlers/sessions.rs`, `src/handlers/matches.rs`, `src/competition_handlers.rs`.

**Interfaces:**
- Produces:
  - `store::event_of_session(conn, session_id) -> rusqlite::Result<Option<(i64, String)>>` (event id, name) and `store::is_event(conn, competition_id) -> rusqlite::Result<bool>`.
  - `pub(crate) fn guard_event_session(conn: &Connection, session_id: i64) -> Result<(), ApiError>` in `handlers/events.rs`: 409 `"This session belongs to event '{name}'. Change it on the event page."`.
  - Guard calls (spec §7a), before any write: `update_session`, `set_session_started_at`, `delete_session`, `set_session_lineup`, `create_match`, `update_match`, `delete_match`; `set_session_tournament` when the session is in an event or the target tournament is an event; `create_session` when `tournament_id` is an event.
  - `POST /events/{id}/close` (admin): sets `events.closed_at` and the tournament's `ended_at` (now); revokes the event's keys (Task 9 adds them; until then a no-op query). `POST /events/{id}/reopen` (admin): clears both, sets `reopened_by` (the admin key's name) and `reopened_at`. Every event write route answers 409 `"This event is closed."` while closed. `PATCH`/`DELETE /competitions/{id}` → 409 while its event is closed.

- [ ] **Step 1: Write the failing tests**: one test per guarded ordinary route on an event session → 409 (a table-driven test is fine); ordinary sessions unaffected (a non-event session still updates); `create_session_into_event_tournament_409`; `close_locks_event_routes` (score, start, delete fixture, members, add team, playoff → 409); `close_blocks_competition_patch_delete`; `reopen_records_who` (view shows `reopened_by` = admin key name); `elo_recalculate_still_works_when_closed`.
- [ ] **Step 2: Run** → FAIL. **Step 3: Implement.** **Step 4: Run** `cargo test` → PASS.
- [ ] **Step 5: Commit** `feat: event lock and session guard`. CHANGELOG: "Events: close an event to lock its results (admins can reopen); event matches can only be changed from the event page."

### Task 9: Event key

**Files:** Modify `src/db.rs`, `src/auth.rs`, `src/handlers/events.rs`, `src/events/store.rs`.

**Interfaces:**
- Produces:
  - Migration: `ALTER TABLE api_keys ADD COLUMN event_id INTEGER REFERENCES competitions(id) ON DELETE CASCADE` (guarded by `pragma_table_info`, like `migrate_add_player_position`).
  - `AuthUser` gains `pub event_id: Option<i64>` (filled by `resolve_key`; update every constructor, including tests).
  - `auth::event_key_allows(event_id: i64, method: &Method, path: &str) -> bool`: true only for `POST /events/{event_id}/fixtures/{n}/start`, `PUT /events/{event_id}/fixtures/{n}/score`, `DELETE /events/{event_id}/fixtures/{n}`. In `gate`, a scoped key on a protected request that isn't allowed → 403 `"This key can only enter scores for its event."`.
  - Score/start/delete-fixture handlers accept admin or `user.event_id == Some(event)`; everything else stays admin-only.
  - `POST /events/{id}/key` (admin) → 201 `{ "key": "tft_…", "name": "Event: <event name>" }`; role `user`, `event_id` set; shown once. 409 when closed. Close revokes every unrevoked key with that `event_id`; reopen does not restore them.
  - The admin keys list (`GET /keys`) shows the event keys like any other (revocable by hand).

- [ ] **Step 1: Write the failing tests**: `event_key_can_score_own_event`; `event_key_403_on_other_event`; `event_key_403_on_other_write_routes` (`POST /sessions`, `POST /events`, `POST /events/{id}/close`, `PUT /events/{id}/teams/{tid}/members`); `event_key_reads_ok`; `close_revokes_event_key` (then 401 "Invalid or revoked API key."), `reopen_does_not_revive_key` (Review Focus 5); `event_key_allows_unit` (path matching, including `/events/12/fixtures/3/score` vs event 1 → false).
- [ ] **Step 2: Run** → FAIL. **Step 3: Implement.** **Step 4: Run** `cargo test` → PASS.
- [ ] **Step 5: Commit** `feat: event-scoped key`. CHANGELOG: "Events: optional event key for a shared device; it can only enter that event's scores and stops working when the event is closed."

### Task 10: Event view: list, create, run the round robin

**Files:** Modify `frontend.html`.

**Interfaces:**
- Consumes: the routes of Tasks 4–5 and the `EventView` JSON.
- Produces (UI):
  - Nav button **Events** after Teams (`app.show('events')`), view `#events`, `loadEventsView()`.
  - List: open events first, each with progress `played/total`; **New event** form (name + team rows of two names; add/remove row).
  - Teams view: each balancer option card gets **Use for an event**, opening the new-event form pre-filled with that option's pairs.
  - Event page: header (name, `N of M played · ~X min left`); team cards (number, members, combined Elo); fixtures list in `seq` order: number, both teams (names from `players_a/b` once played, else current members), score boxes (debounced save ~900 ms after both boxes hold 0..99, as on the Kapustnica sheet), Start / "Started hh:mm" / "Saved ✓" + Delete (two-click confirm, no `confirm()` dialog); "Playing now" = first open fixture without a result, "Next" = the one after; otherwise the favourite's win chance from members' `rating` with `1 / (1 + 10^((avgB − avgA)/400))`; dropped fixtures shown struck through; results grid and standings (Place, Team, Played, Won, Drawn only if any, Lost, Goals, +/−).
  - Editing teams before the first score (`PUT /events/{id}/teams`).
  - Read-only for anonymous/user keys; errors shown inline per row.
  - Phone width: 16px gutter, no horizontal page scroll (tables in `.table-scroll`).
- [ ] **Step 1: Run dev** (`./run-dev.sh`), create an event of 6 teams via the UI, enter scores out of order, fix one, delete one; check grid and standings; check at 400px width (no horizontal scroll). Use Chrome if the extension is connected; otherwise headless Chrome `--dump-dom` against dev to check rendered rows.
- [ ] **Step 2: Implement** until the walk-through passes; kill dev.
- [ ] **Step 3: Commit** `feat: Events view` (CHANGELOG line: "Events view: run an event from the app: match order, scores, results grid and standings.").

### Task 11: Event view: changes, play-off, close, key, print, copy

**Files:** Modify `frontend.html`.

**Interfaces:**
- Consumes: Tasks 6–9 routes.
- Produces (UI, admin only):
  - Action bar: **Swap player** (team + two names), **Add team**, **Later** and **Leave** per team (two-click confirm), **Start play-off** (visible when the round robin is finished: size 2/4, games per tie 1/3/5, final's games 1/3/5 defaulting to the tie setting, 3rd-place checkbox), **Cancel play-off** (only before any tie), **Event key** (shows the key once with a copy button), **Close event** / **Reopen**, **Print**, **Copy results as text**.
  - Play-off section: one row per tie with a G1..Gn score pair each, opened one at a time; game boxes beyond the deciding game stay disabled; sides read "Winner of match N" / "Loser of match N" until known; tie shows "games a:b"; the event winner is shown when the final is decided.
  - Closed events: everything read-only; banner "Closed hh:mm"; reopen note "Reopened by X at hh:mm" when set.
  - Print: A4 white stylesheet (`@media print`) like the Kapustnica sheet: teams, fixtures with scores, grid, standings, play-off.
  - Copy: plain text — results list (`n. A a:b B`, play-off lines with stage and game scores), round-robin standings, `Winner: …`.
- [ ] **Step 1: Run dev**; walk through: swap, add team (new fixtures at the end), later, leave; finish the round robin; start a top-4 best-of-3 play-off with best-of-5 final; finals' sides fill per semi; finish; copy text; print preview; close (scores read-only), reopen (note shown); create an event key, use it with curl to score, close, and confirm the key now gets 401.
- [ ] **Step 2: Implement** until the walk-through passes; kill dev.
- [ ] **Step 3: Commit** `feat: Events view actions and play-off`.

---

## Self-review notes

- Spec coverage: §1 → T4; §2 → T4 (+T10 for the Teams button); §3 → T5; §4 → T1/T6; §5 → T6; §6 → T2; §7 → T3/T7; §7a → T8; §8 → T8; §9 → T9; §10 → T10/T11 (+`minutes_left` in T4); §11 → T4; §12 → tests across T1–T9.
- Added on top of the spec (my calls, consistent with it): adding a team marks it `late` so its matches go last (as at Kapustnica); `rr` fixtures are frozen once a play-off exists; event-key name "Event: <name>".
