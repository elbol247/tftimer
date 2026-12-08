# AGENTS.md — tftimer

Project context for AI coding assistants working in this repo. Read this
before running, building, testing, or touching the database.

## What this is
`tftimer` is a Rust + Actix-web app that tracks table-football (foosball)
sessions, matches, players, teams, and per-match Elo ratings, and serves a
single-page `frontend.html` UI plus a JSON API. Persistence is a single local
SQLite file (rusqlite, bundled). No external services.

## Stable vs Dev (read this before running anything)
The app is under active development but a **STABLE** instance must always stay
running. Both run from this one checkout, separated purely by environment
variables:

- **STABLE (always on):** `./run-stable.sh` → port **8081**, frozen
  `target/release/tftimer`, `DB=data/stable/tftimer.db`,
  `FRONTEND=data/stable/frontend.html` (a FROZEN copy).
- **DEV:** `./run-dev.sh` → port **8082**, `cargo run`,
  `DB=data/dev/tftimer.db`, `FRONTEND=./frontend.html` (live edits).

NEVER run dev against the stable DB. The two scripts already isolate them via
`TFTIMER_DB`. Do not point both instances at the same port or the same DB file.

## Critical invariants / gotchas
- DB path is **cwd-relative**. The server reads `frontend.html` from disk on
  EVERY request (`src/main.rs`) and opens the SQLite connection on EVERY request
  (`handlers::connect`). An instance's behavior = cwd + the env vars it was
  launched with. Editing `frontend.html` only affects servers that point at it
  (dev); the stable copy is `data/stable/frontend.html`.
- `db::migrate` (backup, `init_schema`, migrations, lineup backfill) runs ONCE
  at startup from `main`, before the port is bound; a failure exits non-zero.
  Each request still opens its own connection via `db::open`, which only sets
  `busy_timeout` and `foreign_keys`. Schema changes therefore apply at
  startup, not live — be careful when editing `src/db.rs`.
- DB is gitignored (`*.db`); live data is `data/stable/tftimer.db`. With
  `TFTIMER_DB` unset, the server falls back to `data/dev/tftimer.db`
  (`db::db_path`). A root `tftimer.db`, if present, is a leftover and
  is not used by anything.
- With `TFTIMER_PORT` unset the server binds **8082** (dev's port), so a bare
  run can't collide with stable. Stable gets 8081 only because
  `run-stable.sh` sets it explicitly; keep it that way.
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
  `sessions.tournament_id`. Within a team, `elo::replay` splits the team's Elo
  change between teammates by their individual odds (`elo::split_team_change`).

## Database rules
- **DEV DB (`data/dev/tftimer.db`):** You can do whatever you want—no backup needed.
- **STABLE DB (`data/stable/tftimer.db`):** Never read, modify, or touch in any way. The stable instance handles backups automatically via `db::migrate` (one `tftimer.db.bak.<timestamp>` per process start).
- **Stable backups (`data/stable/*.db.bak.*`):** Leave them alone. They are never pruned automatically, by design; the user cleans them up manually. Do not add automatic pruning or delete them.

## Pre-Action Checklist

Before running any command, follow this checklist to avoid affecting the stable instance:

### Build/Rebuild Commands
| Command | Safe? | Notes |
|---------|-------|-------|
| `cargo build` | ✅ Yes | Safe to run, creates dev binary |
| `cargo build --release` | ❌ No | **Requires explicit user permission** |
| `cargo test` | ✅ Yes | Each test uses its own temp DB (`db::open_temp`); no real DB is touched |
| `cargo run` | ✅ Yes | Defaults to port 8082 + dev DB; prefer `./run-dev.sh` (also disables backups) |

### Server Operations
| Action | Safe? | Notes |
|--------|-------|-------|
| Start dev server | ✅ Yes | `./run-dev.sh` on port 8082 |
| Stop dev server | ✅ Yes | You can stop the dev server |
| Restart dev server | ✅ Yes | Restart dev as needed |
| **Stop stable server** | ❌ No | **User must do this** |
| **Restart stable server** | ❌ No | **User must do this** |
| **Start stable server** | ❌ No | **User must do this** |

### Database Operations
| Action | Safe? | Notes |
|--------|-------|-------|
| Query/modify DEV DB | ✅ Yes | Do whatever you want |
| **Query STABLE DB** | ❌ No | **Never read stable DB** |
| **Modify STABLE DB** | ❌ No | **Never modify stable DB** |
| **Inspect stable DB** | ❌ No | **Never inspect stable DB** |

### File Operations
| Action | Safe? | Notes |
|--------|-------|-------|
| Edit `frontend.html` | ✅ Yes | Root file is dev source of truth |
| **Edit `data/stable/frontend.html`** | ❌ No | It's a frozen copy |
| **Modify `data/stable/`** | ❌ No | **Never modify stable data** |
| **Build to `target/release/`** | ❌ No | **Requires explicit permission** |

## How to Ask for Permission

If you need to perform a restricted action, ask clearly:

```
> I need to build the release version for this change to take effect.
> 
> Should I proceed with `cargo build --release`?
> 
> (This will affect the stable instance when it restarts)
```

## Common Scenarios

### Scenario 1: Code change that needs release build
**You:** "I've made changes that require a release build. Should I proceed with `cargo build --release`?"

**User:** "Yes, build it."

**You:** Builds the release and informs user when complete.

### Scenario 2: Dev server needs restart
**You:** "I need to restart the dev server to apply these changes. Is now a good time?"

**User:** "Yes, go ahead."

**You:** Restarts the dev server.

### Scenario 3: Need to inspect what's in stable
**You:** "I'd like to check what's in the stable DB to understand this issue. Should I inspect `data/stable/tftimer.db`?"

**User:** "No, don't access the stable DB. Let's try... [alternative approach]"

## Important Rules Summary

1. **NEVER stop or restart stable** - User must do this
2. **NEVER touch the stable DB** - Not even to read it
3. **NEVER build release without permission** - It will affect the running stable instance
4. **DEV is yours to play with** - Build, restart, modify dev DB as needed
5. **When in doubt, ask** - Better to confirm than break stable

## Common tasks
- Run stable: `./run-stable.sh` (port 8081). **User must do this** - never start/stop stable yourself.
- Run dev: `./run-dev.sh` (port 8082). You can restart dev as needed.
- Build frozen binary: `cargo build --release`. **Requires explicit permission** - ask first.
- Create an admin API key: `tftimer create-admin-key "<name>"` (uses the
  same `TFTIMER_DB`; prints the key once, then exits without starting the server).
- Tests: `cargo test`. Tests seed throwaway SQLite files in the OS temp dir
  via `db::open_temp`; never point a test at a real DB.
- Regression check for Elo/query changes: run old and new binaries side by
  side on COPIES of the dev DB (other ports, e.g. 8083/8084,
  `TFTIMER_DISABLE_BACKUP=1`) and diff the API responses.
- Promote dev→stable:
  1. Increment version in `Cargo.toml` (e.g., `0.1.0` → `0.2.0`), and let
     `cargo build` update `Cargo.lock` so it goes into the same commit.
     In `CHANGELOG.md`, rename `[Unreleased]` to `[{version}] - YYYY-MM-DD`,
     add a fresh empty `[Unreleased]` above it, and update the compare links
     at the bottom.
  2. Commit changes once: `git commit -am "v{version} - <summary>"`.
  3. Tag that commit: `git tag release/{version}` (lightweight tag, like the
     existing ones).
  4. Ask user to build: `cargo build --release`.
  5. Ask user to copy frontend: `cp frontend.html data/stable/`.
  6. Ask user to restart stable instance.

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
- Bind both instances to 8081, or point both at the same `TFTIMER_DB`.
- Edit `data/stable/frontend.html` expecting the dev UI to change — it is the frozen stable copy. Edit root `frontend.html`; copy it into `data/stable` on promote.
- Run schema/migration changes or manual SQL against the STABLE DB.
- **Stop or restart the stable server** - User must do this.
- **Build `target/release/tftimer` without explicit permission** - This affects the running stable instance.
- **Read, modify, or touch `data/stable/tftimer.db` in any way** - The stable DB is off-limits.
- **Modify `data/stable/` files without explicit permission** - These are frozen copies.
- Promote to stable without incrementing version and tagging the commit as `release/{version}`.
- Delete or prune stable backups (`data/stable/*.db.bak.*`).
- Change the server's default port (8082) to 8081.

## Important Rules (TL;DR)

1. **Stable is user territory** - Never stop, restart, or touch stable server/DB
2. **Dev is your sandbox** - Build, test, and modify dev as needed
3. **When in doubt, ASK** - Better to wait for permission than break stable
