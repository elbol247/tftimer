# Seasons and Tournaments — Design

Status: draft for approval · 2026-11-30

## Intent

A tournament is coming up soon, and the group also wants a **new season as a
fresh start for all players**. Both need their own standings (records and
Elo) while **every match keeps counting towards global stats and global Elo
exactly as today**. Seasons and tournaments are extra views over the same
match history, never a reset of it.

A tournament is "like a mini-season": separate standings for a chosen set of
sessions. The app does **not** run the tournament (no brackets, fixtures, or
"who plays next").

## Goals

- Create seasons and tournaments; see standings scoped to one of them.
- Season and tournament standings include their own Elo, starting every
  player at 1200 and computed only from that competition's matches.
- Global stats and global Elo are unchanged by any of this.
- Ready on the stable instance for the upcoming tournament (in about two
  weeks, mid-December 2026), shipped as **one release**.

## Non-goals

- Tournament formats: brackets, fixtures, seeding, elimination, a declared
  winner beyond whoever tops the leaderboard.
- Per-match season/tournament Elo deltas on the session screen (the session
  screen keeps showing global Elo changes only). *Superseded 2026-12-14:*
  the session screen (per-match ratings, win chances, lineup prediction)
  now shows the Elo of the season the session falls in, computed on demand
  (`elo::session_match_ratings`); global before the first season.
- Scoping the player detail modal and the Daily summary (stay global).
- Teams registered to a tournament; tournament membership is per session.

## Anti-goals (would be a failure even if it works)

- Any change to global numbers: global Elo, `/stats` with no competition, the
  Global Statistics card. A regression diff against the pre-change binary on
  a copy of the dev DB must show identical global output.
- Stored competition ratings that can drift out of sync with matches.
- Having to tag every session manually to get season stats.

## Decisions (made with the user)

1. **Seasons are back-to-back date periods.** Starting a new season ends the
   previous one. A session belongs to the season whose period contains its
   `started_at`. No tagging.
2. **Tournaments are explicit.** A session is attached to a tournament by
   choice (casual games on tournament day must stay out).
3. **Tournament matches count in both** the tournament and the season the
   session falls in (and global, as always).
4. **Competition Elo is computed on demand (approach B)**, not stored. Only
   global Elo stays in `match_ratings`.
5. Season "fresh start" includes **season Elo reset to 1200** for everyone.

## Approaches considered

- **A. Store competition Elo** in `match_ratings` with a scope column,
  recalculated on every write for global + season + tournament. Instant reads
  and per-match season deltas, but three histories to keep in sync; moving a
  session or starting a season needs extra recalcs. Rejected: most moving
  parts, easiest to go stale.
- **B. Compute on demand (chosen).** Store only competition definitions.
  When a scoped leaderboard is requested, replay that competition's matches
  in memory with the existing Elo math. Nothing new to keep in sync; a full
  replay of all 386 dev matches takes ~0.1 s, a season far less. Can be
  upgraded to A later without visible change.
- **C. Separate season and tournament code paths.** Rejected: they differ
  only in how sessions are assigned; it would be duplication.

## Design

### Data model

New table (in `init_schema`, `CREATE TABLE IF NOT EXISTS`; no data migration):

```
competitions (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  kind       TEXT NOT NULL CHECK (kind IN ('season','tournament')),
  name       TEXT NOT NULL,
  starts_at  TEXT NOT NULL,          -- 'YYYY-MM-DD HH:MM:SS', local time like sessions
  ended_at   TEXT                    -- tournaments only: set when finished; NULL = active
)
```

New column on `sessions`: `tournament_id INTEGER NULL REFERENCES
competitions(id) ON DELETE SET NULL`, added by a migration that checks
`pragma_table_info` first (same pattern as the existing migrations; an
`ALTER TABLE ... ADD COLUMN`, no table rebuild).

- **Season membership** (derived, never stored): session `s` is in season
  `X` iff `X.starts_at <= s.started_at` and there is no other season `Y` with
  `X.starts_at < Y.starts_at <= s.started_at`. In words: the latest season
  that started at or before the session. Sessions before the first season are
  in no season (global only).
- The **current season** is the one with the latest `starts_at <= now`.
- **Tournament membership**: `sessions.tournament_id`.

### Competition Elo

A pure function in `elo.rs` that replays an ordered list of matches from
1200 and returns per-player ratings and match counts, sharing the update math
with `recalculate_in` (same K, MOV factor, draw handling, team averaging).
`recalculate_in` should be refactored to use the same core so the two can
never diverge; the global regression diff proves the refactor is neutral.
Match order is by match id, as for global Elo.

### API

Competitions:

- `GET /competitions?kind=season|tournament` — list, newest first, each with
  `id, kind, name, starts_at, ended_at`, and for seasons a derived `ends_at`
  (next season's `starts_at`, or null) and `current: bool`.
- `POST /competitions` — `{kind, name, starts_at?}`; `starts_at` defaults to
  now. Seasons: `starts_at` must be unique among seasons (400 otherwise).
- `PATCH /competitions/{id}` — rename, change `starts_at`, and for tournaments
  set/clear `ended_at` (finish / reopen).
- `DELETE /competitions/{id}` — seasons: sessions fall into the previous
  season automatically; tournaments: sessions are untagged (SET NULL).

Sessions:

- `POST /sessions` accepts optional `tournament_id` (must be an existing,
  active tournament; 400 otherwise).
- `PUT /sessions/{id}/tournament` with `{"tournament_id": <id> | null}` sets
  or clears the tag, so a forgotten tag can be fixed afterwards. *(Builder's
  call: a separate endpoint, because `PATCH /sessions/{id}` with no
  `duration` already means "end the session now", and the frontend relies
  on that.)* Any existing tournament is allowed here, **including finished
  ones** *(call: fixing tags after the event is the main use)*; unknown id
  → 404, a season id → 400. Changing it must not touch global Elo (no
  recalculation needed).
- Session responses include `tournament_id` (and name, for display).

Stats scoping — `/stats`, `/stats/teams`, `/stats/global`, `/elo/ratings`
gain an optional `competition=<id>` query param:

- It restricts the match/session set to that competition (season by date
  rule, tournament by tag). Unknown id → 404.
- Combined with `range`, the range narrows records and play time, exactly
  as it does today. **Competition Elo always comes from the whole
  competition**, never range-limited *(call: today `range` never changes
  Elo either; this keeps that rule)*.
- When `competition` is set, every Elo figure in that response (the
  leaderboard's Elo column and the `elo` sort) is the competition Elo, not
  global. Players with no matches in the competition are omitted.
- `/stats/teams` ignores `range` today (a known gap, commented in
  `team_stats_handler`). It keeps ignoring it, with or without a
  competition *(call: fixing it is separate and would change unscoped
  output)*.
- Without `competition`, responses are byte-for-byte what they are today.

### UI (`frontend.html`)

- **Competition picker** on the Stats tab (player and team stats) and the
  Global Statistics card: a dropdown "All time / <seasons…> / <tournaments…>",
  defaulting to **All time** so the existing view is unchanged by default.
  *Superseded 2026-12-14:* the pickers default to the current season (All
  time when there is none) until the user picks something.
  It sits next to the existing Range dropdown.
- **Create Session**: optional "Tournament" dropdown listing active
  tournaments, default "None".
- **Session details**: shows the tournament (if any) with a way to change it;
  that dropdown lists all tournaments (active first, then finished).
- **Managing competitions**: a small "Seasons & Tournaments" section
  (new nav tab) to start a new season, create a tournament, rename, finish
  or reopen a tournament, and delete.

```
Stats   [Competition: All time ▾] [Range: All Time ▾] [Sort: Wins ▾]
                      ├ All time
                      ├ Season: Winter 2026  (current)
                      ├ Season: Autumn 2026
                      └ Tournament: Xmas Cup (active)
```

## Constraints

- Follow `AGENTS.md`: dev only (port 8082, `data/dev/tftimer.db`); never
  touch the stable DB; no release build without permission.
- Schema change runs live via `db::open` on every connection: it must be
  idempotent and additive (new table, new nullable column). Foreign keys are
  enabled after migrations; keep it that way.
- Match writes still go through `handlers::write_and_rerate`; competitions
  add no stored ratings, so no new recalculation paths.
- Tests use `db::open_temp`; never a real DB.

## Release

One release before the tournament, via the AGENTS.md promote steps (version
bump, single commit, `release/{version}` tag, user builds release, copies
frontend, restarts stable). The new binary adds the table and column to the
stable DB on first open; that change is additive and idempotent. Before
promoting, the user should run `PRAGMA foreign_key_check;` on a copy of the
stable DB (carried over from the previous fixes).

## Left to the builder

- Exact SQL shape for season membership (correlated subquery vs window over
  seasons) as long as it implements the rule above.
- Response field names beyond those named here; OpenAPI annotations follow
  the existing `utoipa` pattern.
- How the stats functions receive the scope (extra parameter vs a small
  scope struct), as long as the unscoped path stays identical.
- UI layout details and styling, following the existing page.
