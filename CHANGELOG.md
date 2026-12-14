# Changelog

All notable changes to tftimer are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). Each release is tagged
`release/{version}`.

## [Unreleased]

## [1.5.1] - 2026-12-14

### Fixed
- Self-hosting: when the auto-updater cannot reach Docker (e.g. its user is
  not in the `docker` group) it now stops before changing anything, instead
  of marking the new release as failed so that it is never retried.
- Self-hosting: the systemd unit (`deploy/tftimer-update.service`) gets
  Docker access itself (`SupplementaryGroups=docker`), so its user no longer
  has to be in the `docker` group.

## [1.5.0] - 2026-12-14

### Added
- Record who played attack and who played defence. New sessions are set up
  in a grid: tap A or D next to a player on Team 1's side (left) or Team 2's
  (right). The same grid changes the lineup and edits a match. New matches
  take their positions from the current lineup, and the lineup and match
  cards show ⚔ attacker and 🛡 defender. Positions are optional; older
  matches and event matches have none.
- API: team entries can be `{"name": "Alice", "position": "attack"}` (or
  `"defence"`) as well as plain names, and team members in sessions,
  lineups and matches include `position` (`null` when unknown). `/players`
  includes `last_played`.

### Changed
- The new-session form uses the A/D grid instead of comma-separated name
  fields and the "Existing players" list.

## [1.4.0] - 2026-12-14

### Added
- "What's new": click the version next to the title to see the release
  notes. The version now also shows its release date.
- When tftimer is updated while the page is open, a banner offers to reload
  it, so an open tab (e.g. the event page on a phone) doesn't keep running
  the old version.
- Event page: results entered on another phone or laptop show up on their
  own (every 25 seconds, and as soon as you switch back to the tab), without
  ever overwriting a score you are typing.
- Event page: a score that failed to save shows a Retry button.
- Editing a match now has a Cancel button.

### Changed
- Self-hosting: without `TFTIMER_DB` the server now uses `data/tftimer.db`
  (was `data/dev/tftimer.db`) and creates the directory if needed. The
  Docker image sets its own path; nothing to do there.

- Team leaderboard: win % is now wins ÷ (wins + losses), the same as the
  player leaderboard; draws no longer count against a team.
- Self-hosting: the startup database snapshot is now taken with SQLite's
  `VACUUM INTO` (a consistent copy even after a crash), and if it cannot be
  written the server refuses to start instead of migrating without a
  backup. `TFTIMER_DISABLE_BACKUP` now only turns backups off when set to
  `1`, `true` or `yes`.
- Faster pages: player detail, leaderboards, Elo ratings, session lists and
  the daily summary run far fewer database queries, and new indexes speed
  up lookups. The first start after updating builds the indexes (a moment
  on a large database).
- Self-hosting, auto-update: a failed deploy now rolls back even on the
  first automatic run (it remembers what was checked out), and does so
  without a rebuild by restarting the previous image (kept as
  `tftimer:rollback`). Local changes in the server checkout no longer get
  a release marked failed: the run logs what is in the way and retries.
  A release tag moved on GitHub no longer breaks every later run.

### Fixed
- Team leaderboard: the date range filter (This Month, Last 30 Days, …) now
  applies. It was shown above the table but all-time data was listed.
- Stats API: an explicit range such as `2026-01-01..2026-03-31` now includes
  sessions on its last day, and a malformed range is rejected with a 400
  instead of silently showing all-time stats.
- Player names with accented letters could hit the 50-character limit early
  (it counted bytes, not characters).
- Events: a score sent at the same moment the play-off was created, the
  event was closed or a later play-off match started could still be saved
  against the old state. These checks now happen under the database write
  lock, together with the score itself.
- Events: deleting a third-place or final result now resets its sides in
  the same step, so a failure can no longer leave stale sides behind.
- An event's tournament can no longer be marked ended (or un-ended) through
  the Seasons & Tournaments API while the event is open; close or reopen the
  event instead.
- Two API keys with the same name could be created by simultaneous requests.
- Event page: a score typed just before switching apps, locking the phone
  or leaving the page is now saved instead of being lost.
- A request that gets no answer (bad Wi-Fi) now fails after 15 seconds with
  a clear message instead of leaving "Saving…" up forever.
- If the server can't be reached when the page loads, you are no longer
  shown as signed out: the page says so and offers Retry.
- Double-clicking Create on an API key, season or tournament no longer
  creates two.
- Adding a match no longer clears a score typed in while it was saving.
- The session and player windows now keep keyboard focus inside them, dim
  the page behind and close with Esc reliably.
- Copy buttons in Admin and Teams now also work where the browser blocks
  the clipboard API.
- A saved Teams draft from an older version no longer breaks the Teams page.
- Server errors (500/503) no longer show internal database messages to the
  client; the details are written to the server log instead.
- Daily summary: a pair entered in a different order on different matches
  ("Tomas & Valer" and "Valer & Tomas") is now one team, not two.
- Daily summary API: an invalid `date` is rejected with a 400 instead of
  returning an empty day.

### Removed
- `run-dev.sh` and `run-stable.sh`: run locally with `cargo run`.

## [1.3.1] - 2026-12-14

### Changed
- The web UI is now split into separate files instead of one large
  `frontend.html`: `frontend/index.html`, `frontend/app.css` and one script
  per feature under `frontend/js/`. Nothing changes in how the app looks or
  works. The CSS and scripts are served under `/static/` with
  `Cache-Control: no-cache`, so after an update the browser (and Cloudflare)
  always loads the matching new files.
- Self-hosting: `TFTIMER_FRONTEND` (path to `frontend.html`) is replaced by
  `TFTIMER_FRONTEND_DIR` (path to the `frontend` directory, default
  `frontend`). The Docker image sets it itself; nothing to do unless you
  set `TFTIMER_FRONTEND` yourself.

## [1.3.0] - 2026-12-14

### Changed
- Sessions and matches now show the Elo of the season they were played in
  instead of global Elo: per-match ratings, the "Elo this session" summary
  (now titled with the season's name), win chances and the lineup
  prediction. Sessions from before the first season keep showing global Elo.
  Global Elo, the All-time stats and player details are unchanged. API:
  `/sessions/{id}/ratings` and `/elo/ratings/{match_id}` return season Elo,
  `/sessions/{id}` has a new `elo_season` field, and `/elo/predict` accepts
  an optional `session_id`.
- Stats and the Global Statistics card now open on the current season
  instead of All Time (All Time is still in the Competition picker; when no
  season is running they stay on All Time).
- Self-hosting: the auto-updater builds each release with freshly pulled base
  images (Debian security fixes, current Rust), falling back to the cached
  ones if the pull fails.

## [1.2.0] - 2026-12-11

### Added
- Events: run a one-evening tournament with fixed teams from the new Events
  view (or straight from a Teams proposal). The app plans the match order;
  enter scores in any order, each match is saved as a session in the event's
  tournament and counts for Elo, with a results grid and standings.
- Events: change things during the evening: swap a player, add a team, push a
  late team's matches towards the end, or drop a leaving team's remaining
  matches. Then a play-off for the top 2 or 4, best of 1, 3 or 5 (the final
  can be longer), with an optional 3rd-place match.
- Events: close an event to lock its results (admins can reopen); its matches
  can only be changed from the event page. An optional event key lets a
  shared device enter that event's scores and stops working when the event
  is closed. Print the sheet or copy the results as text. API under `/events`.
- Players have a preferred position (attacker, defender, both, or both with a
  preference). A player sets their own on their player page with a key linked
  to them; admins can set anyone's. `PUT /players/{id}/position`; `GET /players`
  and `GET /players/{id}` include it.
- Team balancer API: `POST /teams/balance` proposes balanced fixed 2-player
  teams from the players present and guests, weighing win chances, positions
  and pairs' records together; supports keep-together / keep-apart, an odd
  number of players (a team 7 with a borrowed partner) and re-balancing that
  keeps current pairs. No key needed. Admins can tune its weights
  (`GET`/`PUT`/`DELETE /teams/weights`).
- A Teams view proposes balanced teams for the players present: add guests,
  nudge ratings, keep pairs together or apart, re-balance after someone joins
  or leaves, copy the teams as text. Admins can tune the balancer's weights in
  the admin view.
- Self-hosting: `deploy/auto-update.sh` plus a systemd timer let the server
  deploy each new `release/x.y.z` tag by itself (build, health check, roll
  back on failure). Tunnel users set `COMPOSE_PROFILES=tunnel` in `.env`.

### Fixed
- Two devices saving a match at the same moment no longer fail with a server error.

## [1.1.0] - 2026-12-08

### Added
- Admins can delete a session (a "Delete session" button in the session's
  Overview tab, or `DELETE /sessions/{id}`), for example one abandoned before
  anything was played. A session with matches needs an extra confirmation
  (typing its number; `?with_matches=true` in the API): its matches are deleted
  too and Elo is recalculated.
- Admins can rename a player, or merge two players into one (for example, a
  typo that created a second player): `PATCH /players/{id}` and
  `POST /players/{id}/merge`, plus an Admin box in the player details. A merge
  moves all matches, sessions and key links, then recalculates Elo; players
  who played in the same match can't be merged.
- Admins can change a session's start time after the fact (the ✏️ next to
  "Started" in the session overview, or `PUT /sessions/{id}/started_at`). It
  decides which season the session counts towards; global Elo doesn't change.
- An "Elo over time" chart in the player details: the rating after every
  match, with a hover readout of the match, result and Elo change.
- Head-to-head in the player details: the record with (same team) and against
  (opposite team) every other player. API: `GET /players/{id}/head-to-head`.
- The Sessions list shows 20 sessions at a time with a "Load more" button, and
  can be filtered by player. API: `GET /sessions` accepts `limit`, `offset`
  and `player_id`, and returns the total in the `X-Total-Count` header.
- Export every match as CSV or JSON (links in the Sessions view, or
  `GET /export/matches?format=csv|json`): session, start time, tournament,
  teams, score, winner and who entered it.

## [1.0.0] - 2026-12-07

First stable release.

### Added
- Per-user API keys (admin and user roles); all writes require
  `Authorization: Bearer <key>`. Keys are stored hashed; the first admin key
  comes from `tftimer create-admin-key "<name>"`.
- Ownership checks: users can edit or delete only the matches they entered;
  admins can change anything. Matches and sessions record who entered them.
- Admin tab: key management (create, reissue, revoke) and a review list of
  recent entries.
- Sign-in with an API key in the UI; controls follow the signed-in role.
- Per-player Elo change for the whole session in the session overview.
- Dockerfile and docker compose for home-server deployment.

Earlier versions (0.1.1 – 0.7.0) predate this changelog; see the
`release/*` tags and the git history.

[Unreleased]: https://github.com/elbol247/tftimer/compare/release/1.5.1...HEAD
[1.5.1]: https://github.com/elbol247/tftimer/compare/release/1.5.0...release/1.5.1
[1.5.0]: https://github.com/elbol247/tftimer/compare/release/1.4.0...release/1.5.0
[1.4.0]: https://github.com/elbol247/tftimer/compare/release/1.3.1...release/1.4.0
[1.3.1]: https://github.com/elbol247/tftimer/compare/release/1.3.0...release/1.3.1
[1.3.0]: https://github.com/elbol247/tftimer/compare/release/1.2.0...release/1.3.0
[1.2.0]: https://github.com/elbol247/tftimer/compare/release/1.1.0...release/1.2.0
[1.1.0]: https://github.com/elbol247/tftimer/compare/release/1.0.0...release/1.1.0
[1.0.0]: https://github.com/elbol247/tftimer/releases/tag/release/1.0.0
