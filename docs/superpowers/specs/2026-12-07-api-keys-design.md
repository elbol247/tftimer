# Per-user API keys for writes — design

Date: 2026-12-07
Status: draft, awaiting approval (builder check done)

## Intent / why

tftimer is about to be deployed on the owner's home server (Docker, see
`docker-compose.yml`) and exposed to the internet via a Cloudflare Tunnel.
Today the app has **no access control**: anyone who can reach it can create,
edit and delete anything. The owner currently has to be present for every
match because only they enter results. The goal is to let colleagues enter
their own matches unsupervised, while:

- keeping all stats/leaderboards **publicly viewable** without any key;
- making every change attributable to a person;
- letting the owner spot and remove bogus entries after the fact.

## Goals

- Every state-changing request requires a valid per-user API key.
- Two roles: **user** (colleague) and **admin** (owner).
- Every match and session records who entered/started it and when.
- Users can only edit/delete what they entered themselves; admin can do all.
- Admin can create and revoke keys from the UI, and skim a "Recent entries"
  list with a non-blocking "Reviewed" tick.

## Non-goals

- No approval queue: matches count toward Elo **immediately** (owner's
  decision; adding confirmation later stays possible).
- No opponent confirmation, no usernames/passwords, no OAuth, no Cloudflare
  Access integration.
- No read protection: `GET` endpoints stay public.
- No cleanup tools in this round: deleting junk sessions or misspelled
  auto-created players is out of scope (the gap exists today too; easy
  follow-up). (Assistant's call.)
- No per-key rate limiting (keys are 256-bit random; brute force is moot).

## Anti-goals (failure even if it "works")

- A write endpoint that is reachable without a key because someone forgot to
  add a check to its handler.
- Keys stored in plaintext in the DB.
- Entering a match becoming noticeably more cumbersome for colleagues than
  "paste key once, then use the app as today".
- Any change that touches the stable DB from development (see AGENTS.md).

## Constraints (from the codebase)

- Actix-web 4, rusqlite (bundled SQLite), single `frontend.html` SPA.
- Schema changes go into `db::migrate` (runs once at startup, foreign keys
  OFF); follow the existing `migrate_add_*` pattern (check
  `pragma_table_info`, then `ALTER TABLE ... ADD COLUMN`).
- All match writes go through `handlers::matches::write_and_rerate`.
- Frontend makes every request via the single `api(url, opts)` helper
  (`frontend.html` ~line 578).
- Tests use `db::open_temp`; never a real DB.

## Approaches considered

- **A. Keys in the DB, managed from an admin screen** — *chosen*. Instant
  add/revoke from a browser, no restarts. Most code (admin panel + hashing).
- B. Keys in a config file (`keys.toml`). Less code, but every new colleague
  means SSH + edit + container restart on the home server.
- C. Username/password with cookie sessions. More familiar, but needs
  password hashing, sessions, CSRF protection, resets; not asked for.
- (Ruled out earlier) Cloudflare Access: its policies match hostname/path, not
  HTTP method, so "public reads, gated writes" on the same URLs would need app
  code anyway, and it wouldn't work on the LAN.

## Decided design

### Roles and permissions

| Action | Endpoint | No key | User | Admin |
|---|---|---|---|---|
| All reads | every `GET` | ✅ | ✅ | ✅ |
| Win-probability prediction (read-only POST) | `POST /elo/predict` | ✅ | ✅ | ✅ |
| Start a session | `POST /sessions` | ❌ | ✅ | ✅ |
| End/edit a session (duration) | `PATCH /sessions/{id}` | ❌ | any session | ✅ |
| Change a session's lineup | `PUT /sessions/{id}/lineup` | ❌ | any session | ✅ |
| Add a match to **any** session | `POST /sessions/{id}/matches` | ❌ | ✅ | ✅ |
| Edit / delete a match | `PUT`/`DELETE /sessions/{sid}/matches/{mid}` | ❌ | own matches | ✅ |
| Attach session to a tournament | `PUT /sessions/{id}/tournament` | ❌ | ❌ | ✅ |
| Seasons/tournaments CRUD | `POST/PATCH/DELETE /competitions…` | ❌ | ❌ | ✅ |
| Recalculate Elo | `POST /elo/recalculate` | ❌ | ❌ | ✅ |
| Manage keys, review entries | new endpoints below | ❌ | ❌ | ✅ |

"Own" = `entered_by` equals the caller's key id. Existing matches
(pre-migration) have NULL there, so only admin can modify them.

Sessions are deliberately open to every user (owner's decision after the
builder check): adding a match uses the session's current lineup, and players
rotate by editing that lineup, so a colleague adding matches to someone
else's session must be able to change it; likewise anyone can end a session
somebody walked away from. Neither touches Elo. `sessions.created_by` is
recorded for attribution only.

Responses: missing/invalid/revoked key on a protected request → **401**;
valid key but not allowed (role or ownership) → **403**. Both use the existing
JSON `ApiError` shape.

### Enforcement: one shared gate

- A middleware (or `wrap_fn`) on the whole app: any request whose method is
  not `GET`/`HEAD`/`OPTIONS` requires a valid key, **except** an explicit
  allowlist of read-only POSTs (currently just `POST /elo/predict`). This is
  the safety net against an unguarded new write endpoint.
- The resolved identity is made available to handlers via an extractor
  (e.g. `AuthUser { key_id, name, role }`). Handlers do the role/ownership
  checks.
- Key is sent as `Authorization: Bearer <key>`.

### Keys

- New table `api_keys`: `id`, `name` (person's display name, required),
  `role` (`'user'|'admin'`), `player_id` (nullable FK → players; optional link
  to the person's player record), `key_hash` (unique, SHA-256 hex of the
  key), `created_at`, `revoked_at` (nullable).
- Key format: a recognisable prefix plus 32 random bytes, e.g.
  `tft_<43 chars base64url>`. Generated server-side with a CSPRNG.
- The plaintext key is returned **once**, in the create response, and never
  stored or shown again. Lookup = hash the presented key, find a non-revoked
  row.
- **Reissue** (admin): generates a new key for the same `api_keys` row,
  replacing `key_hash`; the old key stops working immediately; the person
  keeps their identity, history and edit rights. (Assistant's call, from the
  builder check: ownership is per row, so a lost key must not mean a new
  identity.)
- `player_id` is a display/label link only; nothing enforces it.
  (Assistant's call.)
- Revoking sets `revoked_at` (soft delete); the key stops working
  immediately; matches/sessions it entered keep showing its name.
- **Bootstrap:** a CLI subcommand on the same binary creates an admin key and
  prints it, then exits without starting the server, e.g.
  `tftimer create-admin-key "Name"`. It runs `db::migrate` first and honours
  `TFTIMER_DB`. In Docker:
  `docker compose exec tftimer /app/tftimer create-admin-key "Name"`.
  Can be run any time (also to recover from a lost admin key).
- New dependencies: `sha2` (hash) and a CSPRNG source (`rand` or
  `getrandom`).

### Attribution and review (schema additions)

- `matches.entered_by` (nullable FK → api_keys), `matches.entered_at`
  (TEXT, local time like other timestamps), `matches.reviewed_at` (nullable).
- `sessions.created_by` (nullable FK → api_keys).
- Matches entered by an **admin** key are stored as already reviewed.
- When a user edits a match, its `reviewed_at` is cleared (it shows up again
  in Recent entries).
- Match JSON in session views gains `entered_by` (name or null) so the UI can
  show "entered by Name" / "entered by —".

### New admin endpoints

- `GET /auth/me` — any valid key; returns `{ id, name, role }`. Used by the
  frontend to validate a pasted key and decide what to show.
- `GET /keys`, `POST /keys` (`{ name, role, player_id? }` → includes the
  plaintext key once), `POST /keys/{id}/reissue` (new plaintext key once), `DELETE /keys/{id}`
  (revoke).
- `GET /review/recent` — matches entered by user keys, newest first, with
  session id, teams, score, entered by, entered at, reviewed flag.
- `POST /review/matches/{id}` (mark reviewed) and a "mark all shown as
  reviewed" variant.

### Frontend

- Header gets a "Sign in" control: paste key → `GET /auth/me` → on success
  store key in `localStorage`, show "Signed in as Name"; "Sign out" clears it.
- `api()` adds the `Authorization` header when a key is stored. A 401 clears
  the stored key and prompts to sign in again.
- Without a key: all edit/create/delete controls hidden; viewing unchanged.
- As a user: edit/delete controls shown only on own matches/sessions.
- Every match shows "entered by Name" (or "—" for legacy).
- Admin-only section: key list (create, shows key once with a copy button,
  revoke), and Recent entries with per-row and bulk "Reviewed".
- `/openapi.json` declares the bearer security scheme on protected routes.

### Deployment / rollout notes

- Dev: after this lands, create a dev admin key with
  `cargo run -- create-admin-key "Name"` (dev DB).
- Stable: on promotion the owner runs the bootstrap command against stable
  themselves; the assistant never touches the stable DB.
- Docker: same image, run the bootstrap command once via `docker compose exec`.

## Left to the builder

- Middleware vs `wrap_fn`, extractor details, module layout (`src/auth.rs`
  suggested).
- Exact route names for the review endpoints and JSON field names, as long as
  they follow the existing API style.
- UI placement and styling of the sign-in control and admin section, in
  keeping with the existing frontend.
- Test coverage: at minimum the permission table above (each row × no key /
  user / other user / admin), key hashing/revocation, and the migration on a
  pre-existing DB.
