# Player positions Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Record attacker/defender per player on starting teams, the current lineup and matches; enter them with an A/D grid.

**Architecture:** A nullable `position` column on `session_players`, `session_lineup`, `match_players`. Writes keep their existing `&[String]` functions (100+ callers, events, tests) and gain `*_with_positions` siblings taking a `PositionsByName` map; the old ones delegate with an empty map. Reads keep `Player` and add per-player position maps to `Session`/`Match`; views turn them into `TeamPlayer { id, name, position }`. Frontend: one reusable A/D grid component for create, lineup edit and match edit.

**Tech Stack:** Rust, actix-web, rusqlite, serde (untagged enum), utoipa; plain JS frontend.

**Spec:** `docs/superpowers/specs/2026-12-14-player-positions-design.md`

## Global Constraints
- Position values on the wire and in the DB: `"attack"` | `"defence"`; unknown = `null` / SQL NULL.
- Keep apart from `crate::position::Position` (preferred position). New enum: `PlayPosition`.
- Positions only stored for a team of exactly 2 players; otherwise dropped silently.
- Two attackers or two defenders on one team → 400 `"Team 1 has two attackers."` (or `defenders`, `Team 2`).
- Existing request shapes (`["Alice","Bob"]`) keep working unchanged.
- Migration: additive `ALTER TABLE ... ADD COLUMN position TEXT CHECK (position IN ('attack','defence'))`, only if missing.
- Events are unchanged (they call the old functions → positions unknown).
- CHANGELOG `[Unreleased]` gets an Added line.

## Review Focus
1. Adding a match with empty teams (old mobile app, desktop "Add") must carry the lineup's positions onto the match and keep them on the lineup. — test in Task 2.
2. Moving a player across sides in match edit / lineup edit must not keep a stale position. — test in Task 2 (`replace_match_teams_with_positions`).
3. Names differing only in case/whitespace (`" alice "` vs `"Alice"`) must still match their position. — test in Task 1 (`collect`).
4. A request mixing string and object entries in one team. — test in Task 1.
5. Grid: tapping a taken slot replaces its holder and the holder disappears from the team (no 3-player team by accident). — manual check in Task 5.

---

### Task 1: `PlayPosition`, `TeamEntry`, collect/validate

**Files:**
- Create: `src/play_position.rs` (register `mod play_position;` in `src/main.rs`)

**Interfaces:**
- Produces:
  - `enum PlayPosition { Attack, Defence }` — `Serialize/Deserialize/ToSchema`, `rename_all = "snake_case"` but `Defence` serialises as `"defence"`; `as_str(self) -> &'static str`, `parse(&str) -> Option<Self>`, `rusqlite::ToSql`/`FromSql` (via as_str/parse).
  - `#[serde(untagged)] enum TeamEntry { Name(String), Member { name: String, #[serde(default)] position: Option<PlayPosition> } }` with `ToSchema`; `fn name(&self) -> &str`, `fn position(&self) -> Option<PlayPosition>`.
  - `type PositionsByName = HashMap<String, PlayPosition>` keyed by `name_key(&str) -> String` (= `trim().to_lowercase()`).
  - `type PositionsById = HashMap<i64, PlayPosition>`.
  - `fn collect(team1: &[TeamEntry], team2: &[TeamEntry]) -> Result<(Vec<String>, Vec<String>, PositionsByName), String>` — names untrimmed as given (existing validators trim), positions only for 2-player teams, error text per Global Constraints.

- [ ] **Step 1: Tests** in `src/play_position.rs`:
  - `entry_parses_string_and_object`: `serde_json::from_str::<Vec<TeamEntry>>(r#"["A", {"name":"B","position":"defence"}, {"name":"C"}]"#)` → names A,B,C; positions None, Some(Defence), None.
  - `collect_keeps_positions_of_pairs_only`: team1 `[A attack, B defence]`, team2 `[C attack]` → map `{a: Attack, b: Defence}`, no `c`.
  - `collect_rejects_two_attackers`: team2 `[C attack, D attack]` → `Err("Team 2 has two attackers.")`.
  - `collect_keys_are_trimmed_lowercase`: `" Alice "` attack → key `"alice"`.
  - `unknown_position_value_is_rejected`: `{"name":"A","position":"goalie"}` fails to deserialize.
- [ ] **Step 2:** `cargo test play_position` → fails (module missing).
- [ ] **Step 3:** Implement the module.
- [ ] **Step 4:** `cargo test play_position` → pass.
- [ ] **Step 5:** Commit `feat: PlayPosition and team entry parsing`.

### Task 2: Schema + storage (sessions, lineup, matches)

**Files:**
- Modify: `src/db.rs` (`migrate_add_play_positions`, called in `migrate` after `migrate_add_api_key_event`; `get_session_teams` unchanged)
- Modify: `src/lineup.rs`, `src/models/sessions.rs`, `src/models/matches.rs`, `src/models/mod.rs`

**Interfaces:**
- Consumes: Task 1 types.
- Produces:
  - `lineup::set_lineup_with_positions(conn, session_id, team1: &[String], team2: &[String], positions: &PositionsByName) -> Result<()>`; `set_lineup` delegates with an empty map.
  - `lineup::lineup_positions(conn, session_id) -> Result<PositionsById>`.
  - `models::insert_session_with_positions(conn, started_at, duration_s, team1, team2, tournament_id, positions: &PositionsByName) -> Result<i64>`; `insert_session` delegates. Writes positions into `session_players` and the initial lineup.
  - `models::session_positions(conn, session_id) -> Result<PositionsById>` (starting teams).
  - `models::insert_match_with_positions(tx, session_id, team1, team2, t1s, t2s, winner, positions: &PositionsByName) -> Result<i64>`; `insert_match` delegates. A side given explicitly uses `positions`; a side taken from the lineup uses the lineup's positions. The lineup then becomes the match's teams **with** those positions.
  - `models::replace_match_teams_with_positions(conn, match_id, team1, team2, positions) -> Result<()>`; `replace_match_teams` delegates. Every placed player's row gets `positions.get(name_key)` (or NULL).
  - `models::match_positions(conn, match_ids: &[i64]) -> Result<HashMap<i64, PositionsById>>`.
  - New fields: `Session.positions: PositionsById`, `Session.lineup_positions: PositionsById`, `Match.positions: PositionsById` — filled by `get_session`, `list_sessions_page`, `get_matches_for_session`.

- [ ] **Step 1: Tests** (in the existing test modules, `db::open_temp`):
  - `migrate_adds_position_columns_idempotently` (db.rs): run migrate twice on a temp path; `pragma_table_info` of the three tables has `position`.
  - `session_positions_round_trip` (sessions.rs): create with `{a: Attack, b: Defence}`, teams `[A,B]` vs `[C,D]` → `session_positions` and `lineup_positions` = `{A.id: Attack, B.id: Defence}`.
  - `blank_match_carries_lineup_positions` (matches.rs): session as above; `insert_match(.., &[], &[], ..)` → `match_positions[m]` = `{A: Attack, B: Defence}`, lineup positions unchanged.
  - `explicit_side_uses_given_positions` (matches.rs): `insert_match_with_positions(.., team1 [B,A], team2 [], {b: Attack, a: Defence})` → match and lineup have B Attack, A Defence; team2 keeps none.
  - `moving_player_drops_stale_position` (matches.rs): match `[A att,B def]` vs `[C,D]`; `replace_match_teams_with_positions(m, [A,C], [B,D], {})` → no positions for that match.
- [ ] **Step 2:** `cargo test` → new tests fail.
- [ ] **Step 3:** Implement. Writes set `position` as the row is inserted (`INSERT ... (.., position) VALUES (.., ?)`), no separate UPDATE pass. `get_matches_for_session` calls `match_positions` once for all ids (like `match_sides`). Fix the two `Session {..}` constructors and the test one in `handlers/sessions.rs`.
- [ ] **Step 4:** `cargo test` → all pass.
- [ ] **Step 5:** Commit `feat: store attacker/defender on teams, lineup and matches`.

### Task 3: API in / out

**Files:**
- Modify: `src/handlers/mod.rs`, `src/handlers/sessions.rs`, `src/handlers/matches.rs`, `src/handlers/docs.rs` (register `TeamEntry`, `TeamPlayer`, `PlayPosition` schemas if listed explicitly), `src/handlers/players.rs`

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces:
  - `CreateSession.team1/team2`, `SetLineup.team1/team2`, `CreateMatch.team1/team2`, `UpdateMatch.team1/team2`: `Vec<TeamEntry>` (`#[serde(default)]` stays where it is). Handlers call `play_position::collect` first (`Err(msg)` → `ApiError::BadRequest(msg)`), then the existing validators on the names, then the `*_with_positions` functions.
  - `#[derive(Serialize, ToSchema)] struct TeamPlayer { id: i64, name: String, position: Option<PlayPosition> }` (position always serialised, `null` when unknown).
  - `SessionView.team1/team2`, `LineupView.team1/team2`, `MatchView.team1/team2`: `Vec<TeamPlayer>`; built in `session_view` / `match_view` from the `Player` lists and the position maps.
  - `PlayerListItem.last_played: Option<String>` — latest `sessions.started_at` the player appears in (match_players or session_players); used by the grid to sort.

- [ ] **Step 1: Tests** (actix test helpers in `handlers/matches.rs` `Fx`/`send`):
  - `create_session_with_positions_shows_them`: POST `/sessions` `{"team1":[{"name":"Alice","position":"attack"},{"name":"Bob","position":"defence"}],"team2":["Carl","Dan"]}` → GET `/sessions/{id}`: `session.team1[*].position` = attack/defence (by name), `team2[*].position` = null, `lineup.team1` same as team1.
  - `two_attackers_is_400`: same POST with both team1 attack → 400, body error `"Team 1 has two attackers."`.
  - `blank_match_via_api_carries_positions`: then POST `/sessions/{id}/matches` `{"score":{"team1":10,"team2":5}}` → match `team1` positions attack/defence.
  - `old_string_payload_still_works`: existing tests pass unchanged (they send string arrays).
  - `players_list_has_last_played`: after creating the session, `/players` entry for Alice has `last_played` = the session's `started_at`.
- [ ] **Step 2:** `cargo test` → new tests fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test` → pass; `cargo clippy --all-targets` clean of new warnings.
- [ ] **Step 5:** Commit `feat: positions in session, lineup and match API`.

### Task 4: Frontend — A/D grid component + session creation

**Files:**
- Modify: `frontend/index.html` (replace the two comma inputs with `<div id="create-grid"></div>`), `frontend/js/sessions.js`, `frontend/app.css`

**Interfaces:**
- Produces (on `app`, in `sessions.js`, replacing `renderTeamPicker/drawTeamPicker/movePickerPlayer/readTeamPicker`; keep `refreshPickerButtons` semantics with `data-picker-save`):
  - `renderPositionGrid(containerId, names: string[], team1: TeamPlayer[], team2: TeamPlayer[])` — state in `this.pickers[containerId] = { names, slots: {t1a, t1d, t2a, t2d}: name|null, extra: [] (team members without a slot, e.g. 3+ legacy teams or unknown positions), filter }`.
  - `readPositionGrid(containerId) -> { team1: TeamEntry[], team2: TeamEntry[] }` (objects `{name, position}`; members without known position as `{name}`).
  - Rules: tap empty slot → set; tap own selected slot → clear; tap a slot held by another → replace; a name holds at most one slot (selecting clears its other slot). Search input filters rows; Enter / "Add" with an unknown name adds a row and selects nothing. Valid when each team has ≥ 1 player.
  - Existing team members with unknown position (old data) go into `extra` for their team: the row shows both of that team's A/D buttons outlined in the team colour (member, position unknown). Tapping A or D assigns that slot (and removes them from `extra`). Saving sends them as `{name}`, so no position is invented. A slot holder replaced by someone else is removed from the team (not moved to `extra`). Valid = (slots + extra) per team ≥ 1.
- Create form: rows = `this.players` sorted by `last_played` desc (nulls last), then name. Payload uses `readPositionGrid('create-grid')`.

- [ ] **Step 1:** Implement grid + create form.
- [ ] **Step 2:** Run `cargo run`, create a session in Chrome (desktop width and ~390px mobile width): check rules from Review Focus 5, created session shows positions in API (`/sessions/{id}`).
- [ ] **Step 3:** Commit `feat: A/D grid for session creation`.

### Task 5: Frontend — lineup edit, match edit, display

**Files:**
- Modify: `frontend/js/sessions.js`, `frontend/app.css`, `CHANGELOG.md`

- [ ] **Step 1:** Lineup edit and match edit use `renderPositionGrid` with rows = unique names of session starting teams + lineup + all session matches, plus add-player input. Save payloads use `readPositionGrid`.
- [ ] **Step 2:** `teamNames()` and match cards show `⚔` before the attacker and `🛡` before the defender (title "Attack"/"Defence"); nothing for unknown. Add-mode match summary shows the same.
- [ ] **Step 3:** CHANGELOG `[Unreleased]` → Added: "Record who played attack and defence: pick A/D per team when creating a session, in the lineup and when editing a match; match cards show ⚔/🛡. The API accepts `{\"name\", \"position\"}` team entries and returns `position` on team members."
- [ ] **Step 4:** Manual check in Chrome: swap positions in lineup → add blank match → card shows new positions; edit a match moving a player → positions as chosen; an old match (no positions) displays without markers and edits fine. Stop the dev server afterwards.
- [ ] **Step 5:** `cargo test` green; commit `feat: positions in lineup and match editing, match cards`.
