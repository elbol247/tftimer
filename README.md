# tftimer

A small, self-hosted web app for tracking **table-football (foosball) sessions**:
players, matches, teams, session durations, and per-match **Elo** ratings, plus
leaderboards and statistics. It is a single Rust binary (Actix-web) that serves
a single-page `frontend.html` and a JSON API backed by a local SQLite database.

## Stack
- **Rust** + **Actix-web** — HTTP server
- **rusqlite** — bundled SQLite (no external database server)
- **utoipa** — OpenAPI spec, served at `/openapi.json` and `/swagger-ui`
- **chrono** — timestamps and duration math

## Layout
```
src/main.rs        App wiring, routes, config env vars, DB tests
src/handlers/      HTTP handlers (split by area) + DB connection (connect())
src/api_error.rs   ApiError type: error bodies are always {"error": ...}
src/db.rs          SQLite open + schema init/migrations + auto-backup
src/models.rs      Data models + DB query helpers
src/elo.rs         Elo rating computation (global + on-demand competition replay)
src/competitions.rs           Seasons & tournaments: model, membership, Scope
src/competition_handlers.rs   HTTP handlers for /competitions and session tagging
frontend.html      Single-page UI (served at /)
data/stable/       The always-on "stable" instance's DB + frozen frontend
data/dev/          The development instance's DB (separate from stable)
run-stable.sh      Start the stable instance (port 8081)
run-dev.sh         Start the dev instance (port 8082)
```

## Two instances, one checkout
The app is under active development, but a **stable** version must always be
running. Both instances run from this same source tree, isolated entirely by
environment variables:

| | Stable (always on) | Dev |
|---|---|---|
| Script | `./run-stable.sh` | `./run-dev.sh` |
| Port | 8081 | 8082 |
| Binary | frozen `target/release/tftimer` | `cargo run` (rebuilds on change) |
| Database | `data/stable/tftimer.db` | `data/dev/tftimer.db` |
| Frontend | frozen `data/stable/frontend.html` | root `./frontend.html` (live edits) |

Because the server reads `frontend.html` from disk on **every request** and
opens the database on **every request**, an instance's "world" is entirely
determined by the working directory plus the env vars it was launched with.
Keeping the two instances on separate DB files (and a frozen frontend copy for
stable) means development can never disturb the running stable server.

### Start the stable instance
```bash
./run-stable.sh          # Git Bash; logs to data/stable/server.log
```
Or directly:
```bash
TFTIMER_PORT=8081 \
TFTIMER_DB=data/stable/tftimer.db \
TFTIMER_FRONTEND=data/stable/frontend.html \
./target/release/tftimer
```
Open <http://127.0.0.1:8081>

### Start the dev instance
```bash
./run-dev.sh             # Git Bash; serves your live frontend.html edits on :8082
```
Open <http://127.0.0.1:8082>

### Promoting dev → stable
When the dev build is verified good:
1. `cargo build --release`            — rebuild the frozen binary
2. `cp frontend.html data/stable/`    — freeze the new frontend
3. restart `run-stable.sh`

## Configuration (environment variables)
| Variable | Default | Purpose |
|---|---|---|
| `TFTIMER_HOST` | `127.0.0.1` | Bind host |
| `TFTIMER_PORT` | `8082` | Bind port (stable sets 8081 explicitly) |
| `TFTIMER_DB` | `data/dev/tftimer.db` | SQLite DB path (set per-instance by the scripts) |
| `TFTIMER_FRONTEND` | `frontend.html` | Frontend HTML path (set for stable to its frozen copy) |

## Database
- SQLite file, **gitignored** (`*.db`). The live data is `data/stable/tftimer.db`.
- The schema self-migrates on open (`src/db.rs`): `init_schema` plus guarded
  migrations.
- Startup (`db::migrate`) also writes a timestamped snapshot `data/stable/tftimer.db.bak.*`
  (auto-backup). **Never** edit the schema or run manual SQL against the stable
  DB without a backup — see `AGENTS.md` / `.agents/skills/tftimer-db-backup`.
- With `TFTIMER_DB` unset the server uses `data/dev/tftimer.db`; the live
  stable data lives in `data/stable/tftimer.db`.

## API
JSON API under `/sessions`, `/players`, `/stats`, `/elo/*`, `/competitions`, etc.
Interactive docs:
- `GET /openapi.json`
- `GET /swagger-ui`

### Authentication
- Send `Authorization: Bearer <key>`. Reads are public; every write needs a
  key, except `POST /elo/predict` (stateless). Create the first admin key with
  `tftimer create-admin-key "<name>"`; admins then manage keys in the app.
- `GET /auth/me` (who am I), `GET /keys`, `POST /keys`,
  `POST /keys/{id}/reissue`, `DELETE /keys/{id}` (admin), and the entry review
  endpoints `GET /review/recent`, `POST /review/matches`.

### Seasons & tournaments
- A **season** runs from its start until the next season starts; sessions belong
  to it automatically by `started_at`. A **tournament** contains only sessions
  attached to it. Tournament matches count in the tournament, the season and
  All Time.
- `GET /competitions?kind=season|tournament`, `POST /competitions`
  `{kind, name, starts_at?}`, `PATCH /competitions/{id}` `{name?, starts_at?,
  ended_at?}` (`ended_at` finishes a tournament, `null` reopens it),
  `DELETE /competitions/{id}`.
- `POST /sessions` accepts `tournament_id` (active tournaments only);
  `PUT /sessions/{id}/tournament` `{"tournament_id": id | null}` re-tags any time.
- `/stats`, `/stats/teams`, `/stats/global` and `/elo/ratings` accept
  `competition=<id>`: records come from that competition only, and Elo is
  replayed from its matches starting everyone at 1200 (never stored; `range`
  does not limit it). Without `competition` everything is global, as before.

## Build
```bash
cargo build --release     # frozen binary at target/release/tftimer
cargo build               # debug binary at target/debug/tftimer
```

## Tests
```bash
cargo test
```
> Tests seed throwaway databases in the OS temp dir via `db::open_temp`; they
> never touch `data/stable`, `data/dev` or a root `tftimer.db`.
