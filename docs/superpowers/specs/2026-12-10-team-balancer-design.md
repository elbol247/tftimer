# Team balancer — design

Date: 2026-12-10
Status: draft, awaiting approval (builder check done)

## Intent / why

For Kapustnica 2026 (the club's Christmas party, 2026-12-10) the teams for
12–14 players were balanced by hand: live Elo from the app, each player's
preferred position, pairs' records together, guests, players' wishes and
several rounds of last-minute dropouts. It took an afternoon. This feature
puts that into the app.

Who uses it and when (from the owner):

- **Mostly at larger events** like Kapustnica: many players, some guests,
  fixed teams for the whole evening.
- **Sometimes on an ordinary day** with 4 players, when the group wants a
  deliberately balanced split.
- **Not** for everyday team picking: usually the split is obvious or the
  pairs are already established, and nobody wants help.

A good result is one the organiser could defend to the players: fair in
Elo, no awkward position pairings, and honest about any trade-off.

## Goals

- Players have a **position preference**, set by themselves (or an admin)
  and changeable at any time.
- Given the people present (registered players and guests), the app
  **proposes fixed 2-player teams** and shows how even they are.
- It weighs **win chances** (Elo), **positions** and **pairs' records
  together**, with weights an admin can edit.
- It supports what the event needed: guests, one-off rating and position
  adjustments, "keep together" / "keep apart" wishes, an odd number of
  players ("team 7"), and re-running after changes while keeping as many
  current pairs as possible.
- With 4 players it ranks the three possible splits.

## Non-goals

- Rotating partners between rounds (the owner's events use fixed teams).
- Saving teams, match order, score entry or standings: that is the separate
  **event page** item in `docs/backlog.md`, which will take the balancer's
  teams as its input.
- Saving guests. Guests exist only in the request; tftimer keeps adding a
  player by name on their first session, as today.
- A per-player starting Elo (a guest still starts at 1200 in tftimer).
- Any change to how Elo is computed or stored.
- Pools above 16 players (17 with team 7).

## Anti-goals (failure even if it "works")

- Adding a step to starting a normal session. The balancer is something you
  open on purpose; session creation is unchanged.
- The balancer writing anything. It only calculates.
- Anyone other than the player or an admin changing a player's position (the
  app is public on the internet).
- Hiding a trade-off: if a split is more even because it pairs two defenders,
  the organiser must see that.

## Constraints

- Rust + Actix-web, rusqlite, single SQLite file (see `AGENTS.md`).
- Schema changes go through `db::migrate`, which runs unattended at container
  start on the home server: **additive only** (`ALTER TABLE ... ADD COLUMN`,
  `CREATE TABLE IF NOT EXISTS`), idempotent, safe with foreign keys off,
  following `migrate_add_session_tournament` / `migrate_add_attribution`.
- Reads that need no key stay keyless; all writes need
  `Authorization: Bearer <key>` (`src/auth.rs`). `POST /elo/predict` is today's
  only keyless POST; `POST /teams/balance` becomes the second (it writes
  nothing).
- Tests use `db::open_temp`; never a real DB.
- Ships as a normal release (v1.2.0, `CHANGELOG.md` entries under Added). The
  owner deploys it on the home server.

## Approaches considered

- **A. Balancing on the server, in Rust (chosen by the owner).** A
  `POST /teams/balance` endpoint reads Elo, positions, pair records and the
  weights from the DB and returns the options. Testable with `cargo test`;
  fast enough for 16 players; reusable by the future event page and by
  scripts. Cost: more API surface.
- **B. Balancing in the browser** (JavaScript in `frontend.html`, fetching
  ratings and pair records). No new balancing endpoint, but the trickiest
  logic would live untested in a ~3,000-line HTML file, the event page would
  have to copy it, and phones would struggle near 16 players.
- A split of the work between server and browser was dropped: it gets the
  downsides of both.

## Decided design

### 1. Position preference

Values (stored as text):

| Value | Meaning |
|---|---|
| `attack` | pure attacker |
| `defence` | pure defender |
| `both` | both, equally |
| `both_attack` | both, prefers attack |
| `both_defence` | both, prefers defence |

- Stored in a new nullable column `players.position` (migration, CHECK on the
  values above or validated in Rust; builder's call). `NULL` = not set and is
  treated as `both`.
- **Who can change it:** an admin for any player; a user key only for the
  player that key is linked to (`api_keys.player_id`). `AuthUser` does not
  carry `player_id` today, so the handler (or `AuthUser`) has to load it.
- `PUT /players/{id}/position` with `{"position": "<value>" | null}`. 401
  without a key, 403 for someone else's player, 400 for an unknown value,
  404 for an unknown player.
- Shown everywhere a player is returned: `GET /players` and
  `GET /players/{id}` gain `position` (null when unset).
- UI: the player detail view shows the position; with an allowed key it is
  editable there (a select with the five values plus "not set").

### 2. Balancer weights (admin setting)

All weights are expressed in **points of win chance**, the unit the
balancer reports (56% → 62% is 6 points), so an admin can reason about them.

| Setting | Default | Meaning |
|---|---|---|
| `same_side_pure` | 6 | Two pure attackers or two pure defenders in one pair |
| `same_side_leaning` | 2 | Two players leaning the same way (`both_attack`+`both_attack`, `both_defence`+`both_defence`), or a pure player with a partner leaning to the same side (`attack`+`both_attack`, `defence`+`both_defence`) |
| `both_both` | 0.5 | Two `both` players (neither covers a position by preference) |
| `bad_record` | 1 | A pair whose record together is clearly bad (see §3) |
| `clearly_better` | 2 | How much better (in points, see §3 Options returned) the best overall split must be than the best split without same-side pairs before it is shown as a second option |

The defaults are my call, derived from the scoring that produced the
Kapustnica teams. Stored in a new table (e.g. `settings(key TEXT PRIMARY
KEY, value TEXT)` or a dedicated `balancer_weights` table; builder's call);
a missing row means "use the default", so "reset to defaults" deletes the
rows.

- `GET /teams/weights` (no key) returns current values and defaults.
- `PUT /teams/weights` (admin) sets any subset; values must be finite and
  ≥ 0 (and ≤ 50 as a sanity cap).
- UI: a new section in the existing admin view, one input per weight with a
  one-line explanation, Save, and "Reset to defaults".

### 3. Balancing

**Ratings.** Registered players use global Elo from `elo::get_elo_ratings`
(unrated players: `INITIAL_RATING`). A per-request `rating_adjust` (e.g.
+50) is added for this run only. Guests carry their own rating: the UI
offers levels beginner 1060, casual 1130, decent 1200, strong 1280, or an
exact number.

**Win chance.** Exactly as `/elo/predict`: compare the two pairs' average
ratings, `1 / (1 + 10^((b − a) / 400))`. (Today `elo::expected_score` is
private; reuse it rather than duplicating the formula.)

**Score of a split** (lower is better; all terms in points of win chance):

- **Evenness:** `(favourite's % in the most one-sided matchup − 50)` plus
  half of `(the mean over teams of |team's % against an average team − 50|)`.
  The first term is what the organiser sees ("most one-sided 57%"); the
  second prefers splits where the other teams are bunched too.
- **Positions:** the sum of the position weights over its pairs. Pairs not
  covered by a weight (`attack`+`defence`, `attack`+`both*`, `both`+`both_*`,
  `both_attack`+`both_defence` …) cost 0.
- **Pair records:** `bad_record` for each pair with at least 4 matches
  together and under 25% wins (thresholds are my call), from the same data
  as `/stats/teams` (all-time, global).

The evenness formula and thresholds are my proposal; the builder may refine
them as long as the tests in §6 hold and the reported numbers stay the ones
described here.

**Re-running with current pairs** (decided in the conversation: only the
players affected get new partners). When the request sends `current_pairs`,
keeping pairs comes **first**: the balancer only considers splits that keep
the largest possible number of current pairs (that are still valid: both
people present and not contradicted by a `together`/`apart` rule), and picks
the best of those by the usual score. Team 7's fixed member counts as kept
if the same person is team 7 again. If that result is poorly balanced, the
organiser can press plain Balance to start fresh. Same-side handling (two
options) applies within the kept-pairs splits.

**Search.** Exhaustive over all ways to form pairs (16 players = 2,027,025),
respecting "keep together" (must be a pair) and "keep apart" (must not be).
Branch-and-bound or other pruning is the builder's call. Budget: under 2 s
on the home server for 16 players, and for 17 with team 7. The home server
is an x86 Dell Latitude laptop (Intel Core i7 vPro, per the owner), so a
single-threaded exhaustive search with simple pruning should do; the search
runs inside `web::block` so it never stalls the async workers. Parallelism
(e.g. `std::thread::scope`, no new dependency) only if the budget isn't met.

**Odd number (team 7).** With an odd pool, one player becomes the fixed
member of an extra team whose partner is borrowed each match from a team not
playing. The candidates are players whose position is `both`, `both_attack`
or `both_defence` (a pure player could get a borrowed partner of the same
side). Team 7's rating for scoring is that player plus the average of all
other players present. The balancer tries each candidate and keeps the best.
If no candidate exists, it says so and returns no option. The result names
the two or three players who suit team 7 best as borrowed partners (closest
to making team 7 an average team, and not a same-side clash). A "keep
together" rule that includes a candidate excludes them from being team 7's
fixed member.

**Options returned.**

- 4 players: all three splits, ranked by score.
- More players: the **best split without same-side pairs** (no pair costing
  `same_side_pure`), and the **best overall split**: the lowest score
  computed *without* the `same_side_pure` term (all other terms still
  count). The second is shown, with its same-side pairs flagged, only if its
  score is lower than the first's by at least `clearly_better` points.
  (My call; with the `same_side_pure` cost included it could never win by
  less than 6 points, and `clearly_better` would do nothing.)
  `same_side_pure` still ranks the three splits for 4 players and chooses
  among splits when every split has a same-side pair. If every split has a same-side pair (e.g. 7 pure defenders
  among 12), only the best overall split is returned, with a note.
- "Keep together" pairs are always honoured, even when they clash or make the
  split uneven; the clash is still flagged.

### 4. `POST /teams/balance`

No key needed. Request (field names are the builder's call; shape decided):

- players present: id, optional `rating_adjust`, optional `position`
  override (this run only);
- guests: name, rating, position (or unknown = `both`);
- `together`: list of pairs; `apart`: list of pairs (players or guests);
- optional `current_pairs`: the previous result's pairs, for re-running.

Validation (400 with a clear message): fewer than 4 or more than 17 people;
unknown player id; a person listed twice; guest name empty or equal to a
present registered player's name; contradictory rules (same two people in
`together` and `apart`; one person in two `together` pairs); "keep together"
rules that make a valid split impossible.

Response: a list of options. Each option has its teams (members with name,
rating used, position used), each team's average rating and expected wins
against the other teams, the closest and most one-sided matchups with their
percentages, team 7 details with suggested borrowed partners when present,
and flags per pair: same-side clash, other position penalty, bad record
together (with the record), and whether it's a kept current pair. Plus the
score and its breakdown, so the UI can explain why an option was chosen.

### 5. UI (`frontend.html`)

A new **Teams** view, reachable from the main navigation, usable without a
key:

- tick the players present (with their position and Elo shown), add guests
  (name, level or exact Elo, position), and open "adjust" per person for a
  rating nudge or a position for this run;
- add "keep together" and "keep apart" rules;
- **Balance** shows the options side by side (stacked on a phone): pairs with
  positions and team Elo, the closest and most one-sided matchups,
  expected wins per team, flags, team 7 with borrowing suggestions;
- after changing the list, **Re-balance keeping current pairs** sends the
  shown pairs as `current_pairs`; plain **Balance** starts fresh;
- **Copy as text** for pasting into chat;
- the current inputs and result stay in the page (and may be remembered in
  the browser for convenience); nothing goes to the server except the
  balance request.

Session creation is not changed and does not link to the Teams view.

### 6. Tests (must exist)

- Migration: adds `players.position` and the weights storage on an old-schema
  DB; running it twice changes nothing; existing data untouched.
- Position endpoint: admin sets anyone's; a user key sets only its linked
  player; 401/403/400/404 cases; `null` clears it.
- Weights: defaults when nothing stored; admin-only PUT; validation; reset.
- Balancer, on a seeded DB:
  - 4 players → three splits, ranked, best first;
  - never returns a split breaking `together` or `apart`;
  - avoids two pure defenders when a reasonable alternative exists, and shows
    the clashing split as a second option only when it is clearly better;
  - odd pool → team 7 with a flexible fixed member; error when none exists;
  - `current_pairs` → after one player is swapped for another, all the
    unaffected pairs are kept, even when a reshuffle would be more even;
  - guests and `rating_adjust` change the ratings used;
  - validation errors listed in §4;
  - a Kapustnica-like 12-player case completes within the time budget in a
    release build (may be `#[ignore]` in debug).

## Left to the builder

- Module layout (e.g. `src/balance.rs` for the search, a handler in
  `src/handlers/`), request/response field names, and the OpenAPI entries.
- Storage shape for weights; CHECK constraint vs Rust validation for
  positions.
- Search pruning and data structures, within the time budget.
- Exact UI layout of the Teams view and admin section, following the
  existing views' style.
- Changelog wording (user-facing, under Added).
