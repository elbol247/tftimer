# tftimer

A small, self-hosted web app for tracking **table-football (foosball) sessions**:
players, matches, teams, session durations, and per-match **Elo** ratings, plus
leaderboards and statistics. It is a single Rust binary (Actix-web) that serves
a single-page frontend (`frontend/`, plain HTML/CSS/JS, no build step) and a
JSON API backed by a local SQLite database.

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
frontend/          Single-page UI: index.html (served at /), app.css and
                   js/*.js (served under /static/); core.js first, then one
                   file per feature adding methods to the shared `app`
data/dev/          The development instance's DB
run-dev.sh         Start the dev instance (port 8082)
Dockerfile, docker-compose.yml   Production deployment (home server)
CHANGELOG.md       What changed in each release
```

## Production and dev
**Production** runs in Docker on a home server (`Dockerfile`,
`docker-compose.yml`; data in the `tftimer-data` volume), built from a
`release/{version}` tag. **Dev** runs from this checkout:

```bash
./run-dev.sh             # Git Bash; serves your live frontend/ edits on :8082
```
Open <http://127.0.0.1:8082>. It uses its own database, `data/dev/tftimer.db`.

Because the server reads the `frontend/` files from disk on **every request**
and opens the database on **every request**, an instance's "world" is entirely
determined by the working directory plus the env vars it was launched with.

(Until v1.0.0 a "stable" instance also ran locally via `run-stable.sh` on port
8081 with `data/stable/`; that setup is retired.)

### Releasing
1. Bump the version in `Cargo.toml`, cut the `[Unreleased]` section of
   `CHANGELOG.md` into the new version, commit `v{version} - <summary>`.
2. `git tag release/{version}` and `git push origin master release/{version}`.
3. On the server: `git fetch --tags && git checkout release/{version} &&
   docker compose up -d --build` (add `--profile tunnel` when using the
   Cloudflare Tunnel). The container backs up the DB and runs migrations on
   start.

## Configuration (environment variables)
| Variable | Default | Purpose |
|---|---|---|
| `TFTIMER_HOST` | `127.0.0.1` | Bind host |
| `TFTIMER_PORT` | `8082` | Bind port (the Docker image uses 8080) |
| `TFTIMER_DB` | `data/dev/tftimer.db` | SQLite DB path (Docker: `/data/tftimer.db`) |
| `TFTIMER_FRONTEND_DIR` | `frontend` | Frontend directory (Docker: `/app/frontend`) |

## Database
- SQLite file, **gitignored** (`*.db`). Production data lives in the server's
  Docker volume; dev uses `data/dev/tftimer.db` (the default when
  `TFTIMER_DB` is unset).
- The schema self-migrates at startup (`db::migrate` in `src/db.rs`):
  `init_schema` plus guarded migrations, after a timestamped snapshot
  `<db>.bak.<timestamp>` (auto-backup; never pruned automatically).
  `TFTIMER_DISABLE_BACKUP=1` turns the snapshot off (dev does).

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
cargo build --release     # optimized binary at target/release/tftimer
cargo build               # debug binary at target/debug/tftimer
```

## Tests
```bash
cargo test
```
> Tests seed throwaway databases in the OS temp dir via `db::open_temp`; they
> never touch `data/dev`, `data/stable` or a root `tftimer.db`.
