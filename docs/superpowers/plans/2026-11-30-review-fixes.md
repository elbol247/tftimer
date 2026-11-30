# Review fixes — implementation plan

Source: project review of 2026-11-30 (backend read by the controller, frontend
read by a review subagent). The user asked to fix everything EXCEPT
"winner = NULL is rated as a draw" — that is by design, including for scores
like 6-3 with no winner selected. Instead, add a server check that a manually
selected winner does not contradict the score.

No separate spec exists; this plan is the authority, together with AGENTS.md.

## Global Constraints

- Follow `AGENTS.md` strictly. NEVER read/touch `data/stable/` (DB, frontend
  copy, backups). NEVER run `cargo build --release`. NEVER start/stop the
  stable server (port 8081). Dev server is `./run-dev.sh` on 8082 with
  `data/dev/tftimer.db`; you may start/stop it. Stopping the run-dev task can
  leave an orphan debug `tftimer.exe` listening on 8082 — kill it by port.
- Ad-hoc regression servers: use ports 8083/8084 on COPIES of the dev DB
  with `TFTIMER_DISABLE_BACKUP=1`.
- `cargo test` must pass after every task. Do not bump the version, do not
  tag, do not touch `Cargo.toml` version.
- Work on `master` (the repo's working branch; local only, never push).
- Commit messages: conventional style already used in the repo
  (`fix: ...`, `refactor: ...`, `feat: ...`), ending with the line
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.
- Preserve existing API behavior (routes, status codes, JSON shapes, error
  message wording) unless a task explicitly changes it. Error bodies are
  always `{"error": "<message>"}`.
- Every match write keeps going through `handlers::write_and_rerate`
  (single transaction with `elo::recalculate_in`).
- `PRAGMA foreign_keys` must stay enabled only AFTER migrations have run.
- Frontend: `frontend.html` (root) only. No frameworks, no build step, no new
  external dependencies. Keep the existing look.

## Task 1: Player names — trim on store, Unicode case-insensitive lookup

Files: `src/models.rs` (`get_or_create_player`), tests in `src/models.rs`.

Bugs:
- SQLite's built-in `lower()` is ASCII-only. `get_or_create_player` compares
  `lower(name)` in SQL to Rust's `name.to_lowercase()`. For a name with a
  non-ASCII capital (e.g. "Šimon"), the lookup misses, the INSERT hits
  `UNIQUE(name)`, and the request fails with a 500 the second time that
  name is used. Verified: SQLite `lower('Šimon')` = `'Šimon'`, Rust gives
  `"šimon"`.
- Names are validated after `trim()` but stored untrimmed, so `" Alice"`
  creates a second player distinct from `"Alice"`.

Required behavior:
- `get_or_create_player` trims the incoming name before anything else, and
  stores the trimmed name for new players.
- Lookup is case-insensitive with full Unicode lowercasing and ignores
  surrounding whitespace on BOTH sides (incoming name and stored names, so
  pre-existing untrimmed rows still match). Do it in Rust: load
  `SELECT id, name FROM players ORDER BY id` and pick the first row whose
  `name.trim().to_lowercase()` equals the key. (The players table is small.)
  No schema change, no data migration.
- The returned `Player` for an existing player carries the stored name.

Tests (TDD — write them first and see them fail):
- Creating "Šimon" then looking up "Šimon" returns the same id (no error).
- "ŠIMON" / "šimon" resolve to the same player as "Šimon".
- " Alice " is stored as "Alice"; "alice" later resolves to it.
- A pre-existing row inserted directly as " Bob" (untrimmed) is found by "bob".

## Task 2: Backend input validation

Files: `src/handlers.rs`, `src/competitions.rs` (visibility only, if
needed), tests.

1. **Winner must not contradict the score.** In `validate_match_input`
   (used by create and update match): when `winner` is `Some(w)` AND both
   `score.team1` and `score.team2` are `Some`, then `w == 1` requires
   `team1 > team2` and `w == 2` requires `team2 > team1`; otherwise respond
   400 with `{"error": "winner contradicts the score"}` (if the scores are
   equal, the same error). `winner = None` with any score stays valid (draw by
   design). A winner with a missing/half score stays valid.
2. **Validate `started_at` on session create.** `POST /sessions` currently
   stores `started_at` unvalidated. Reuse `competitions::normalize_timestamp`
   (make it `pub(crate)` if needed): accept the same forms it accepts, store
   the normalized `YYYY-MM-DD HH:MM:SS` value, and echo the normalized value
   in the response. Invalid → 400
   `{"error": "Invalid started_at '<input>': use YYYY-MM-DD or YYYY-MM-DD HH:MM:SS"}`.
3. **No overflow in `parse_duration`.** Use checked arithmetic
   (`checked_mul` / `checked_add`); overflow → `None` (→ the existing
   "Invalid duration" 400). Must not panic in debug builds.

Tests: unit tests for each rule (winner 1 with 3-10 rejected, winner 2 with
10-3 rejected, equal scores with a winner rejected, winner with consistent
score accepted, no winner with 6-3 accepted, winner with half score accepted;
`parse_duration("99999999999999999h")` is `None`; bad/good `started_at`
normalization at the function level).

## Task 3: Run schema setup once at startup, not on every request

Files: `src/db.rs`, `src/main.rs`, `src/handlers.rs` (`connect`, `db_path`),
`src/models.rs` / `src/db.rs` (`session_exists` duplicate), `AGENTS.md`,
`README.md` if it documents this.

Today `handlers::connect()` calls `db::open`, which on EVERY request runs the
backup check, `init_schema`, all migrations, and the lineup backfill check.

Required:
- Split `db::open` into:
  - `db::migrate(path) -> Result<()>`: backup (unchanged semantics: once per
    process, skipped by `TFTIMER_DISABLE_BACKUP`), open, `init_schema`, the
    three migrations, and the first-time lineup backfill — exactly the
    current logic and order. Foreign keys stay OFF during this.
  - `db::open(path) -> Result<Connection>`: open, `busy_timeout(5s)`,
    `PRAGMA foreign_keys = ON`. Nothing else.
- Move `db_path()` into `db` as `pub fn db_path()` (same env var, same
  default) and use it from handlers and main.
- `main` calls `db::migrate(&db::db_path())` once before starting the
  HTTP server; on error, print it to stderr and exit with a non-zero code
  (`std::process::exit(1)`), without binding the port.
- `db::open_temp` (tests) runs `migrate` then `open` so tests behave as before.
- Remove the duplicate `session_exists`: keep the one in `db.rs`, remove the
  one in `models.rs`, update callers.
- Update `AGENTS.md` (the "Critical invariants / gotchas" bullets saying
  `db::open` runs `init_schema` + migrations on EVERY open, and the
  foreign-keys bullet) and `README.md` if it says the same, so they describe
  the new behavior: migrations run once at startup via `db::migrate`;
  each request still opens its own connection via `db::open`.
- Test: a test that `migrate` on a fresh temp file followed by `open` gives a
  connection with `foreign_keys = 1` and all tables present; existing
  `test_foreign_keys_enforced_and_cascade` keeps passing.

Explicitly out of scope (controller rulings): WAL journal mode (would make
the plain `fs::copy` startup backup unsafe), `PRAGMA user_version`
migrations, connection pools, `web::block`.

## Task 4: `ApiError` type, JSON extractor errors, clippy clean

Files: `src/handlers.rs`, `src/competition_handlers.rs`, `src/main.rs`, any
file clippy flags.

1. Introduce `ApiError` (in a new `src/api_error.rs`) with variants for
   400, 404, 500 and 503, each carrying the message string, implementing
   `actix_web::ResponseError` so it renders `{"error": "<message>"}` with the
   matching status. Provide small helpers so call sites stay short, e.g. an
   extension trait `.ctx("Failed to load session")?` on `Result<T, E: Display>`
   that produces a 500 with `"<context>: <err>"` (the current wording of
   `server_error`).
2. Convert every handler in `handlers.rs` and `competition_handlers.rs` to
   return `Result<HttpResponse, ApiError>` and use `?`. Remove the
   `match connect() { Ok(c) => c, Err(e) => return e }` boilerplate and the
   `HttpResponse`-as-error helpers (`not_found`, `server_error`, validators
   returning `Result<(), HttpResponse>` → `Result<(), ApiError>`).
   **Every status code and every error message must stay byte-identical.**
3. Register `JsonConfig`, `QueryConfig` and `PathConfig` error handlers in
   `main.rs` so malformed JSON bodies, bad query strings and non-numeric path
   ids return 400 `{"error": "<actix's error text>"}` instead of plain text.
4. `cargo clippy --all-targets` must produce zero warnings (fix them; do not
   blanket-`allow`). The "Err-variant is very large" warnings should go away
   with `ApiError`.
5. Regression check per AGENTS.md: build the pre-task binary and the new one
   (debug builds are fine — `cargo build`, copy `target/debug/tftimer.exe`
   aside before and after), run them on ports 8083/8084 on two COPIES of the
   dev DB with `TFTIMER_DISABLE_BACKUP=1`, and diff the responses of every
   GET route plus a set of failing requests (404 session, 400 bad lineup,
   400 bad duration, 404 match in wrong session, bad competition). Only the
   extractor-error responses (item 3) may differ. Put the diff summary in the
   report. Clean up the copies and stop the servers afterwards.

## Task 5: Split `handlers.rs` into modules

Files: `src/handlers.rs` → `src/handlers/` directory, `src/main.rs`.

Pure move, no behavior change. Create `src/handlers/mod.rs` plus focused
submodules: `sessions.rs` (session CRUD, lineup), `matches.rs` (match
create/update/delete, `write_and_rerate`, match validation), `stats.rs`
(player/global/team stats, sorting, goal ratio), `elo.rs` (elo ratings,
match ratings, predict, recalculate), `players.rs` (list/get player, match
history), `docs.rs` (version, openapi.json, swagger-ui, the `OpenApi`
derive), `daily.rs` (daily summary). Shared DTOs/views/helpers go where they
are used, or in `mod.rs` if used by several. Each existing test module moves
with the code it tests. `main.rs` route registration keeps the same paths
and handler functions (paths like `handlers::create_session` may become
`handlers::sessions::create_session`, or be re-exported — either is fine).
The OpenAPI document (`/openapi.json`) must be identical before and after —
verify by diffing it from the old and new dev binaries.

## Task 6: Frontend — safe HTML and one fetch helper

File: `frontend.html`.

1. **Escaping.** Replace `esc()` (~line 2160) with a real escaper for `&`,
   `<`, `>`, `"`, `'`. Run every user-derived string interpolated into HTML
   through it: player names, team names/keys, session/competition names,
   duration strings, ranges, avg match time, global stats strings. Known
   spots (line numbers approximate): 761-762 `renderPlayers`, 1167/1169
   `renderPlayerMatch`, 1451/1456 `renderMatch`, 1637 `renderPlayerStat`,
   1727 `renderTeamStat`, 1827 `renderDailyPlayer`, 1872 `renderDailyTeam`,
   807/853/861/890, 1591/1692/1957, 1965-1989. Search for all other
   `innerHTML`/template interpolations of server data too.
2. **No user data inside inline JS.** The player chips (761) build
   `onclick="app.addPlayerToTeam1('<name>')"`. Replace with
   `data-name="<escaped>"` and one delegated listener on the container.
   Apply the same pattern anywhere else a user string is put inside an
   inline handler.
3. **`api(url, opts)` helper.** One async function that performs `fetch`,
   parses JSON when the body is JSON, tolerates non-JSON bodies, and on
   `!res.ok` throws an `Error` whose message is the server's `error` field,
   else the response text, else `HTTP <status>`. Convert all fetch call
   sites to it. Every call site that failed silently or only to the console
   must surface the message in the relevant on-page error element:
   `loadSessions` (650), `loadPlayers` (670), `showSessionDetail` (833 — and
   `#sessions-error` does not exist: add an error element to the sessions
   view), `loadGlobalStats` (1911), `showPlayerDetail` (1044/1051), and the
   competition create/update/delete functions (2289/2312/2338), which
   currently have no try/catch at all.

Verification: extract the `<script>` contents and run `node --check` on
them; run the dev server and exercise the API with a player named
`<img src=x onerror=alert(1)>"'\` via curl, then confirm via the served
HTML/JS logic that it would render as text (describe how you checked).

## Task 7: Frontend — races, stale state and small bugs

File: `frontend.html`. (Line numbers approximate, from before Task 6.)

1. Double-submit: `addMatch` (1181), `createSession` (591), `finishSession`
   (1292), `saveLineup` (2080) disable their button (real `disabled`
   attribute) for the duration of the request and re-enable in `finally`.
2. Use `this.currentSession.id` instead of parsing `Session #N` out of the
   modal title (1185, 1294, 1942).
3. Stale responses: `showSessionDetail` and `loadLineupPrediction` must
   ignore responses for a session that is no longer the open one (request
   token / compare against current id). The global filter and stats refresh
   loads must ignore responses superseded by a newer request.
4. `finishSession` checks `this.currentSession`, not the sessions list, and
   the Finish button uses the real `disabled` attribute when finished.
5. Remove the close-then-reopen flicker at 1341-1351.
6. `clearErrors()` must only clear errors within the view/section being
   reloaded, not every `.error` on the page.
7. Remove the dead `.match-error, .finish-error` class removal (966-968);
   instead hide/clear `#match-error` and `#finish-error` when a session
   detail opens.
8. Switching to the Player tab must not leave the team table out of sync
   with a cleared `team-player-filter` (1026): reload or keep the filter.
9. `updatePlayerList` (794-802) must keep players known from `/players`
   (cache that list) instead of rebuilding from session teams only.
10. `show('daily')` (583-587) only defaults the date to today when no date
    is set yet.
11. Success-message timers (632, 1273, 1343): clear the previous timer before
    setting a new one. Hide `daily-success` the same way. Replace
    `alert('Match deleted successfully!')` (1373) with an on-page success
    message.
12. "Today" must use the LOCAL date, not `toISOString()` (585, 1743). Add one
    local-date helper and use it.
13. Parse `YYYY-MM-DD HH:MM:SS` timestamps explicitly (806/852) instead of
    `new Date(string)`; one helper.
14. Guard `.toFixed` on possibly-null values: 1733 `t.elo_rating`, 1834
    `p.elo_delta`, 2047 prediction probabilities (show "–" instead of NaN).
15. Score entry: require both scores or neither on the client (show an
    error), and `editMatch` (1404-1410) must preserve existing scores.
    Keep the existing "infer winner when a side has exactly 10" behavior —
    it is by design. Server-side errors (e.g. "winner contradicts the
    score") must be shown in `#match-error`.
16. Fix the invalid `<input>` inside `<button id="finish-session-btn">` (361):
    put the input next to the button.
17. Remove the dead `show('global')` branch (581).
18. Replace the sequential post-mutation reload chains (1278-1286, 1376-1384,
    1935-1946) with one `refreshAll()` that runs the independent loads with
    `Promise.all`.

Verification: `node --check` on the extracted script; exercise the flows on
the dev server (describe what you checked).

## Task 8: Frontend — accessibility, mobile, de-duplication

File: `frontend.html`.

1. Player chips: keep click = Team 1 and right-click = Team 2 as shortcuts,
   but give every chip two explicit, focusable controls (e.g. small "+1" /
   "+2" buttons with `aria-label="Add <name> to Team 1"`), so touch and
   keyboard users can add to either team. Team membership indicators must
   not rely on colour alone (show "1"/"2" text).
2. Clickable `<span>`/`<div>` elements (session cards ~812, picker chips
   ~2136) become `<button>`s or get `role="button"`, `tabindex="0"` and
   Enter/Space handlers. `<a href="#">` used as a button (1637) becomes a
   button styled as a link.
3. Modals (305, 513): `role="dialog"`, `aria-modal="true"`,
   `aria-labelledby` the title; Escape closes; focus moves into the modal on
   open and returns to the opener on close; × buttons get
   `aria-label="Close"`.
4. Form labels (254-273, 381-445, 489-504) are associated with their inputs
   (`for`/`id`).
5. Mobile: `.nav` wraps (`flex-wrap`); wide tables (1598, 1699, 2272) get an
   `overflow-x: auto` wrapper like the Daily tables; the player-modal stat
   grid (1066) uses `repeat(auto-fit, minmax(...))`.
6. De-duplicate: `addPlayerToTeam1/2` → `addPlayerToTeam(n)`; one Elo-delta
   formatter (1146-1151, 1446-1453, 1507-1511, 1834); one local
   `YYYY-MM-DD HH:MM:SS` formatter (2245-2247, 2308-2310 — reuse Task 7's
   helper if it fits); the Range `<select>` options (222, 388, 422)
   generated from one list; one stats-URL builder (1557-1567, 1653-1667,
   1891-1899); move repeated stat-tile inline styles (1066-1093,
   1765-1777) into CSS classes.

Verification: `node --check`; check the layout at ~375px width if a browser
tool is available, otherwise describe the CSS reasoning.
