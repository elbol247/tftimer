# AGENTS.md — tftimer

Project context for AI coding assistants working in this repo. Read this
before running, building, testing, or touching the database.

## What this is
`tftimer` is a Rust + Actix-web app that tracks table-football (foosball)
sessions, matches, players, teams, and per-match Elo ratings, and serves a
single-page UI from `frontend/` (plain HTML/CSS/JS, no build step) plus a
JSON API. Persistence is a single local SQLite file (rusqlite, bundled). No external services.

## Stable vs Dev (read this before running anything)
- **STABLE (production):** runs ONLY on the user's home server, in Docker
  (`Dockerfile` + `docker-compose.yml`, data in the `tftimer-data` volume,
  optionally behind a Cloudflare Tunnel). It is built on the server from a
  `release/{version}` tag it pulls from GitHub by itself (`deploy/`). You have no access to it and
  never try to reach it: deploying and restarting it is always the user's job.
  The user's server notes are in the gitignored `DEPLOY.md`.
- **DEV:** `./run-dev.sh` → port **8082** on this machine, `cargo run`,
  `DB=data/dev/tftimer.db`, frontend from `./frontend/` (live edits).
- **Retired local stable:** until v1.0.0 stable ran on this machine
  (`./run-stable.sh`, port 8081, `data/stable/`). `data/stable/` is now an
  archive of that instance (its DB was copied to the server at cut-over). Do
  not run `run-stable.sh` and do not touch `data/stable/` (see Database rules).

## Critical invariants / gotchas
- DB path is **cwd-relative**. The server reads the `frontend/` files from
  disk on EVERY request (`src/main.rs`) and opens the SQLite connection on
  EVERY request (`handlers::connect`). An instance's behavior = cwd + the env vars it was
  launched with. Editing `frontend/` only affects servers that point at it
  (dev); the Docker image bakes in its own copy at build time.
- Frontend layout: `frontend/index.html` (markup, served at `/`),
  `frontend/app.css` and `frontend/js/*.js` (served under `/static/` with
  `Cache-Control: no-cache`, so a release never mixes old and new files).
  `js/core.js` holds the shared helpers and the global `app` object; each
  feature file adds its methods with `Object.assign(app, {...})`, and the
  inline `onclick="app.…"` handlers rely on `app` being global. A new JS
  file needs a `<script>` tag in `index.html` before the `app.init()` one.
- `db::migrate` (backup, `init_schema`, migrations, lineup backfill) runs ONCE
  at startup from `main`, before the port is bound; a failure exits non-zero.
  Each request still opens its own connection via `db::open`, which only sets
  `busy_timeout` and `foreign_keys`. Schema changes therefore apply at
  startup, not live — be careful when editing `src/db.rs`.
- DB is gitignored (`*.db`); live data is on the home server. With
  `TFTIMER_DB` unset, the server falls back to `data/dev/tftimer.db`
  (`db::db_path`). A root `tftimer.db`, if present, is a leftover and
  is not used by anything.
- With `TFTIMER_PORT` unset the server binds **8082** (dev's port). The
  Docker image sets 8080 itself (`Dockerfile`); keep the default at 8082.
- `db::migrate` runs with foreign keys explicitly OFF (`open_for_migration`;
  the bundled SQLite is compiled with `SQLITE_DEFAULT_FOREIGN_KEYS=1`, so
  every new connection starts with them ON — do not remove that pragma); `db::open` turns on
  `PRAGMA foreign_keys` only for the connections used after the migrations.
  Keep it that way: the legacy migrations rebuild tables with
  `DROP TABLE`, which with foreign keys on would cascade-delete matches.
- All writes need `Authorization: Bearer <key>` (the only exception is the stateless `POST /elo/predict`); see `src/auth.rs`. Create the first admin key with `cargo run -- create-admin-key "Name"` (honours `TFTIMER_DB`).
- Every write that changes matches (create/update/delete) must go through
  `handlers::matches::write_and_rerate`, which runs the write and
  `elo::recalculate_in` in ONE transaction. Do not call
  `recalculate_and_save_ratings` after a separately committed write.
- Season/tournament (competition) Elo is computed on demand by replaying the
  competition's matches through `elo::replay` (the same core as global Elo);
  it is never stored. Only global Elo lives in `match_ratings`. Season
  membership is derived from `sessions.started_at`; tournament membership is
  `sessions.tournament_id`. Session and match Elo (`/sessions/{id}/ratings`,
  win chances, `/elo/predict` with `session_id`) is the session's season Elo
  (`elo::session_match_ratings`), global only before the first season.
  Within a team, `elo::replay` splits the team's Elo
  change between teammates by their individual odds (`elo::split_team_change`).

## Database rules
- **DEV DB (`data/dev/tftimer.db`):** You can do whatever you want—no backup needed.
- **Production DB (home server):** out of reach; never try to access it.
  Schema changes reach it only through `db::migrate` at container start,
  after its automatic backup, so migrations must be safe to run unattended.
- **Archived local stable (`data/stable/`, incl. `tftimer.db` and its
  `*.db.bak.*` backups):** never read, modify or delete anything there; the
  user cleans it up manually. Do not add automatic pruning of backups anywhere.

## Pre-Action Checklist

| Action | Safe? | Notes |
|--------|-------|-------|
| `cargo build`, `cargo build --release` | ✅ Yes | Nothing runs from `target/release` any more |
| `cargo test` | ✅ Yes | Each test uses its own temp DB (`db::open_temp`); no real DB is touched |
| `cargo run` / `./run-dev.sh` | ✅ Yes | Port 8082 + dev DB; prefer `./run-dev.sh` (also disables backups) |
| Start / stop / restart dev | ✅ Yes | Stopping the task can leave `target/debug/tftimer.exe` on 8082: kill it by port |
| Query / modify the dev DB | ✅ Yes | Do whatever you want |
| Edit `frontend/` | ✅ Yes | Single source of truth for the UI |
| Run `./run-stable.sh`, touch `data/stable/` | ❌ No | Retired archive |
| Deploy, restart or inspect production | ❌ No | **User only**, on the home server |
| `git push` (incl. release tags) | ❓ Ask | Push only when the user asks; a pushed `release/*` tag goes live on the server automatically within minutes |

## Common tasks
- Run dev: `./run-dev.sh` (port 8082). You can restart dev as needed.
- Create an admin API key: `tftimer create-admin-key "<name>"` (uses the
  same `TFTIMER_DB`; prints the key once, then exits without starting the server).
- Tests: `cargo test`. Tests seed throwaway SQLite files in the OS temp dir
  via `db::open_temp`; never point a test at a real DB.
- Check the Docker build when the `Dockerfile`, dependencies or startup change:
  `docker build .` (if Docker is available here); the server builds the same way.
- Regression check for Elo/query changes: run old and new binaries side by
  side on COPIES of the dev DB (other ports, e.g. 8083/8084,
  `TFTIMER_DISABLE_BACKUP=1`) and diff the API responses.
- Release (promote dev → stable):
  1. Increment version in `Cargo.toml` (e.g. `1.1.0` → `1.2.0`; semver: new
     features bump minor, fixes bump patch), and let `cargo build` update
     `Cargo.lock` so it goes into the same commit. In `CHANGELOG.md`, rename
     `[Unreleased]` to `[{version}] - YYYY-MM-DD`, add a fresh empty
     `[Unreleased]` above it, and update the compare links at the bottom.
  2. Commit once: `git commit -am "v{version} - <summary>"`.
  3. Tag that commit: `git tag release/{version}` (lightweight, like the
     existing ones).
  4. With the user's OK, push: `git push origin master release/{version}`.
  5. The home server deploys the newest `release/x.y.z` tag by itself within
     ~5 minutes (`deploy/auto-update.sh`, run by a systemd timer; builds,
     waits for healthy, rolls back on failure). Point out anything that
     needs attention on the server, e.g. schema migrations or new env vars;
     a release that needs a manual step before it starts (new required env
     var) must be coordinated with the user BEFORE pushing the tag.

## Changelog
- Every user-visible change (feature, fix, behavior or API change) gets a
  line under `## [Unreleased]` in `CHANGELOG.md` in the same commit, under
  Added / Changed / Fixed / Removed. Write it for the user, not as a commit
  message. Internal refactors, tests and docs-only changes don't need one.

## Git
- Remote: `origin` = https://github.com/elbol247/tftimer (private GitHub
  repo). The working branch is `master`, tracking `origin/master`.
- Push only when the user asks. Never force-push, never rewrite pushed
  history. When pushing a release, push its tag too
  (`git push origin master release/{version}`).
- Release tags are `release/{version}`, one per promoted version.

## Do NOT
- Try to reach, deploy to, or restart the production instance on the home server.
- Run `run-stable.sh`, or read, modify or delete anything in `data/stable/`.
- Point dev at any DB other than `data/dev/tftimer.db` (or a copy of it).
- Release without incrementing the version, cutting the changelog and
  tagging the commit `release/{version}`.
- Add automatic pruning of DB backups.
- Change the server's default port (8082).

## Important Rules (TL;DR)

1. **Production is user territory** - it lives on the home server; never touch it
2. **Dev is your sandbox** - Build, test, and modify dev as needed
3. **Releases reach production only as pushed `release/*` tags** - push only when asked
4. **When in doubt, ASK**
