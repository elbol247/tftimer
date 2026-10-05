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
- `db::open` runs `init_schema` + migrations on EVERY open. On an already
  migrated DB these are mostly no-ops, but schema changes apply live — be
  careful when editing `src/db.rs`.
- DB is gitignored (`*.db`); live data is `data/stable/tftimer.db`. The root
  `tftimer.db` is the default fallback (used by `cargo test` and bare runs),
  not the live stable data.

## Database rules
- **DEV DB (`data/dev/tftimer.db`):** You can do whatever you want—no backup needed.
- **STABLE DB (`data/stable/tftimer.db`):** Never read, modify, or touch in any way. The stable instance handles backups automatically via `db::open`.

## Pre-Action Checklist

Before running any command, follow this checklist to avoid affecting the stable instance:

### Build/Rebuild Commands
| Command | Safe? | Notes |
|---------|-------|-------|
| `cargo build` | ✅ Yes | Safe to run, creates dev binary |
| `cargo build --release` | ❌ No | **Requires explicit user permission** |
| `cargo test` | ✅ Yes | Uses test DB, never affects stable |
| `cargo run` | ✅ Yes | Uses dev DB by default |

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
- Tests: `cargo test` (read-only against root `tftimer.db`; auto-backed-up).
- Promote dev→stable:
  1. Increment version in `Cargo.toml` (e.g., `0.1.0` → `0.2.0`).
  2. Commit changes: `git commit -am "v{version}"`.
  3. Tag the commit: `git tag release/{version}`.
  4. Push branch and tags: `git push && git push --tags`.
  5. Ask user to build: `cargo build --release`.
  6. Ask user to copy frontend: `cp frontend.html data/stable/`.
  7. Ask user to restart stable instance.

## Do NOT
- Bind both instances to 8081, or point both at the same `TFTIMER_DB`.
- Edit `data/stable/frontend.html` expecting the dev UI to change — it is the frozen stable copy. Edit root `frontend.html`; copy it into `data/stable` on promote.
- Run schema/migration changes or manual SQL against the STABLE DB.
- **Stop or restart the stable server** - User must do this.
- **Build `target/release/tftimer` without explicit permission** - This affects the running stable instance.
- **Read, modify, or touch `data/stable/tftimer.db` in any way** - The stable DB is off-limits.
- **Modify `data/stable/` files without explicit permission** - These are frozen copies.
- Promote to stable without incrementing version and tagging the commit as `release/{version}`.

## Important Rules (TL;DR)

1. **Stable is user territory** - Never stop, restart, or touch stable server/DB
2. **Dev is your sandbox** - Build, test, and modify dev as needed
3. **When in doubt, ASK** - Better to wait for permission than break stable
