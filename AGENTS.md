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
- **STABLE DB (`data/stable/tftimer.db`):** Never touch it manually. The stable instance
  handles backups automatically via `db::open`. Do not rebuild `target/release/tftimer`,
  restore backups, or modify `data/stable/` files unless explicitly instructed to do so.

## Source map
- `src/main.rs` — routes, config env vars, `#[cfg(test)] test_db` (opens root `tftimer.db`).
- `src/handlers.rs` — HTTP handlers; `connect()` resolves `TFTIMER_DB`.
- `src/db.rs` — `open()` (schema init + migrations + auto-backup snapshot).
- `src/models.rs` — models + query helpers.
- `src/elo.rs` — Elo computation.
- `frontend.html` — UI (served at `/`); the root copy is the dev "source of truth".

## Common tasks
- Run stable: `./run-stable.sh` (port 8081).
- Run dev: `./run-dev.sh` (port 8082).
- Build frozen binary: `cargo build --release`.
- Tests: `cargo test` (read-only against root `tftimer.db`; auto-backed-up).
- Promote dev→stable:
  1. Increment version in `Cargo.toml` (e.g., `0.1.0` → `0.2.0`).
  2. Commit changes: `git commit -am "v{version}"`.
  3. Tag the commit: `git tag release/{version}`.
  4. Push branch and tags: `git push && git push --tags`.
  5. Build frozen binary: `cargo build --release`.
  6. Copy frontend: `cp frontend.html data/stable/`.
  7. Restart stable instance.

## Do NOT
- Bind both instances to 8081, or point both at the same `TFTIMER_DB`.
- Edit `data/stable/frontend.html` expecting the dev UI to change — it is the
  frozen stable copy. Edit root `frontend.html`; copy it into `data/stable` on promote.
- Run schema/migration changes or manual SQL against the STABLE DB.
- Rebuild `target/release/tftimer`, restore DB backups, or modify `data/stable/` files
  unless explicitly instructed to do so.
- Promote to stable without incrementing version and tagging the commit as `release/{version}`.
