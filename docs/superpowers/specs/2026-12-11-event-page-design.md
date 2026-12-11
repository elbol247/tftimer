# Event page — design

Status: approved approach (A, server owns the event), written 2026-12-11.
Follows the team balancer (`2026-12-10-team-balancer-design.md`) and replaces
the "Event page" item in `docs/backlog.md`.

## Intent / why

On 2026-12-10 the group ran Kapustnica 2026, a one-evening tournament on one
table, from a hand-made score sheet plus a local Python helper that held an
admin key and proxied tftimer's API (the app has no CORS, and no page for
this). The evening worked, but everything that happened *during* it needed
hand edits to the helper: matches played out of order, a player replaced by a
guest, a whole team added mid-evening, a best-of-3 play-off nobody planned
in advance, and afterwards a wish to make sure nobody changes the results.

The event page puts that evening inside tftimer: one admin (or a shared
device) runs the whole night from one view, every score lands in the normal
sessions/matches/Elo, and once the event is closed its results stay put.

Success: the next event runs with no helper script and no code edits, even
when the night goes off-plan the way Kapustnica did.

## Goals

- Create an event (a tournament) with fixed two-player teams, from the team
  balancer's chosen option or typed in by hand.
- Round robin: every team plays every other once, in an order where nobody
  plays twice in a row when avoidable and three in a row only when unavoidable.
- Run the evening from one page: enter scores in any order, see what is
  playing now and next, win chances, results grid, standings, time left.
- Handle the night going off-plan: swap a player, add a team, push a late
  team's matches later, drop a team's remaining matches when someone leaves.
- Play-off after the round robin, configured when it starts.
- Close the event to lock its results; any admin can reopen.
- Optional event key for a shared device that can only enter this event's
  scores.
- Print (A4) and "copy results as text", as on the sheet.

## Non-goals (v1)

- Several tables at once; a play-off without a round robin; per-round
  play-off lengths other than "final may differ".
- The borrowed-partner team (a fixed player plus a different partner each
  match). It was set up at Kapustnica and abandoned the moment a real 7th
  player appeared. With an odd number of players the admin adds a guest or
  sits someone out.
- Withdrawing a team (erasing its results). Leaving early drops its remaining
  matches instead.
- Guest flags or hiding guests from stats. Guests are ordinary players.
- Live updates pushed to other devices. A page reload shows the current state.
- Importing past tournaments as events. Kapustnica 2026 stays an ordinary
  tournament (decided by the user); its confirmed results are kept outside
  the app for checking.

## Anti-goals (failure even if it "works")

- A played match ever showing or rating different players than the ones who
  actually played it (for example after a swap).
- A closed event's scores changing through *any* route, including the normal
  session/match endpoints or the main UI, not only the event page.
- An event key that can do anything outside its own event's score entry.
- Event matches that don't count for Elo, or Elo that differs from entering
  the same sessions by hand.
- The organiser having to fix the order, bracket or standings by hand.

## Constraints

- Rust/Actix/rusqlite; single `frontend.html`. Read `AGENTS.md` first.
- Every write that changes matches goes through
  `handlers::matches::write_and_rerate` (one transaction with
  `elo::recalculate_in`).
- Schema changes go through `db::migrate`, run unattended at container start
  after its backup; migrations must be additive and safe on the production DB.
  Foreign keys stay off during migration (see `AGENTS.md`).
- An event is a tournament: `competitions` row with `kind = 'tournament'`.
  Its sessions carry `sessions.tournament_id`, so tournament Elo, stats and
  the existing tournament UI keep working unchanged.
- Admin-only for setup and changes; see "Keys" for the one exception.
- Default port, release process, CHANGELOG rule: unchanged (`AGENTS.md`).

## Approaches considered

- **A. Server owns the event (chosen).** New tables hang off the tournament
  (teams, current members, fixtures, settings, lock). Rust builds the order,
  standings, seeding and bracket, and enforces the lock and event key. The
  view renders and sends actions. Bigger build, but the lock and the key must
  be server-enforced anyway, and order/tie-break/bracket logic gets Rust tests
  like the balancer.
- **B. Thin server, smart page.** Event stored as a JSON blob on the
  tournament; logic in page JavaScript like the Kapustnica sheet. Rejected:
  the lock and key still need server work, the trickiest logic would live
  untested in a 6,000-line frontend file, and the blob can drift from the
  real sessions.
- **C. Derive everything from sessions.** Rejected: can't represent unplayed
  matches, so no order and no bracket.

## Decided design

### 1. Data model (new tables, one migration)

- `events`: one row per event, keyed by `competition_id` (FK to
  `competitions`, tournament only). Holds play-off settings once started
  (`playoff_size` 2|4, `best_of` 1|3|5, `final_best_of` 1|3|5,
  `third_place` bool), `closed_at`, and the last reopen (`reopened_by` key
  name, `reopened_at`).
- `event_teams`: `id`, `competition_id`, `number` (1, 2, … as shown on the
  page, stable for the evening), `status` (`active` | `left`).
- `event_team_members`: the team's *current* two players
  (`team_id`, `slot` 1|2, `player_id`). A swap rewrites this row only.
  History needs no table of its own: once a fixture has a session, that
  session's own players (`session_players` / lineup / `match_players`) are
  the record of who played. This is what makes a swap safe.
- `event_fixtures`: `id`, `competition_id`, `stage`
  (`rr` | `semi` | `third` | `final`), `seq` (display/play order), `team_a`,
  `team_b` (nullable while a play-off side waits for a semi), `best_of`
  (1 for round robin), `session_id` (nullable until started/scored),
  `status` (`open` | `dropped`).

A fixture's result is derived from its session's matches: one match for a
round-robin fixture; for a play-off tie, games won, decided at
`ceil(best_of / 2)` wins. Nothing about scores is stored twice.

### 2. Creating an event

- `POST /events` (admin): name + teams (list of player-name pairs). Names
  are resolved with `get_or_create_player` when the event is created (and on
  a swap or add-team), so members always have a `player_id`. A typo or a
  guest who never plays leaves a zero-match player, which the existing
  rename/merge tools already handle. Creates the
  tournament (`competitions`), the event row, teams, members and the
  round-robin fixtures in order (section 4).
- Teams page: the balancer's chosen option gets **Use for an event**, which
  opens the event form pre-filled. Teams can also be typed by hand.
- Until the first fixture has a session, teams can be edited freely and the
  order is rebuilt. After that, changes go through section 5.

### 3. Entering scores

- `POST /events/{id}/fixtures/{fid}/start`: optional; creates the session
  (teams = the fixtures' teams' *current* members, tagged with the
  tournament) so it gets its real start time.
- `PUT /events/{id}/fixtures/{fid}/score`: round robin `{a, b}`; play-off
  `{game, a, b}` (game 1..best_of). Creates the session if missing, then
  creates or updates the match through `write_and_rerate`. Round-robin draws
  are allowed; play-off games need a winner; a game can't be entered before
  the previous one or after the tie is decided.
- `DELETE /events/{id}/fixtures/{fid}`: deletes the fixture's session and
  its matches (the fixture returns to unplayed). For a semi whose winner has
  already been used to start the final or third-place tie, refused until that
  tie is deleted; same for changing a semi's score so its winner flips.
- Any fixture can be played in any order. "Playing now" = the first open,
  unplayed fixture in `seq`; "Next" = the one after.
- Session close (duration) is set when a round-robin fixture is scored or a
  tie is decided, as the helper did.

### 4. Round-robin order

Build all pairings, then order them to minimise, in priority: three-in-a-row
appearances, then back-to-back appearances; deterministic for the same input.
Re-planning (adding a team, a late team) reorders only unplayed fixtures and
never moves played or started ones. Algorithm is the builder's (6–8 teams,
15–28 fixtures; a search with these costs is fine).

### 5. Changes during the evening (admin)

- **Swap player**: `PUT /events/{id}/teams/{tid}/members` with the new pair.
  Affects only fixtures without a session; played and started ones keep their
  real players. Team keeps number and record.
- **Add team**: `POST /events/{id}/teams`. Adds its fixtures against every
  active team and re-plans the unplayed order (new team's matches tend to the
  end, still avoiding three in a row). Allowed until the play-off starts.
- **Team arrives late** (my call, from Kapustnica: Fedo was late):
  `POST /events/{id}/teams/{tid}/later` re-plans unplayed fixtures so that
  team's come last.
- **Team leaves**: `POST /events/{id}/teams/{tid}/leave` marks the team
  `left` and its unplayed fixtures `dropped`. It keeps its results; others
  simply play one fewer match. "Played" is shown in the standings so it's
  visible. Allowed only for round-robin fixtures; a team in a running
  play-off tie can't leave (the admin can delete the tie or enter a result).

### 6. Standings and results grid

From round-robin fixtures only: played, won, drawn, lost, goals for:against,
difference. Rank: most wins, then goal difference, then the result between
the tied teams (two-way ties only, as on the sheet), then goals scored, then
team number. Dropped fixtures don't count. Results grid team vs team, from
the row team's side. Play-off results never change the round-robin table.

### 7. Play-off

- **Start play-off** appears when every round-robin fixture is played or
  dropped. Settings: top 2 or top 4 (top 4 needs at least 4 teams that are
  not `left`), games per tie 1|3|5, final's own length (defaults to the tie
  length), third-place match on/off.
- Seeds from the final standings, skipping `left` teams. Top 4: semi 1v4,
  semi 2v3, then third place (if on) and final. Top 2: just the final.
- The final's and third-place sides fill in as each semi is decided (shown as
  "Winner of …" / "Loser of …" until then); a tie can't be started until both
  its sides are known.
- Every play-off game is a normal match and counts for Elo. The event's
  winner is the final's winner.
- The play-off can be cancelled (deleting its fixtures) only while none of
  its ties has a session.

### 7a. Event sessions belong to the event (open or closed)

A session linked to a fixture is changed only through the event routes, at
all times, not only after closing. The ordinary routes refuse (409, "this
session belongs to event X; change it on the event page") for: session
update/delete, match create/update/delete on it, lineup, `started_at`, and
`PUT /sessions/{id}/tournament` to or from it. `POST /sessions` with an
event's `tournament_id` is refused too: every session in an event's
tournament comes from a fixture, so tournament Elo/stats and the event's
standings always agree. A round-robin fixture's session therefore always
holds exactly one match. `event_fixtures.session_id` is
`ON DELETE SET NULL` as a safety net only (the fixture reads as unplayed).

### 8. Closing, locking, reopening

- **Close event** (admin): sets `events.closed_at` and the tournament's
  `ended_at`; revokes the event key. Allowed any time (unplayed fixtures just
  stay unplayed).
- **Lock (server-wide)**: the ordinary routes are already shut for event
  sessions (7a); closing additionally shuts the event's own write routes,
  so nothing changes its sessions or matches. The tournament
  itself can't be edited or deleted while closed (`PATCH`/`DELETE
  /competitions/{id}`). `POST /elo/recalculate`, player rename/merge are
  unaffected (they don't change scores).
- **Reopen** (any admin): clears `closed_at` and `ended_at`, records
  `reopened_by` (key name) and `reopened_at`; the page shows
  "Reopened by X at 21:40". Only the last reopen is kept.

### 9. Keys

- **Event key** (optional): an admin creates it from the event page. It's a
  new scope on `api_keys` (a nullable `event_id`/`competition_id` column; role
  `user`). It may only call the event's score, start and delete-fixture routes
  (section 3) and the event's read routes; everything else answers 403. It's
  revoked automatically on close and can be revoked by hand like any key.
  Shown once, like other keys.
- Admin keys can do everything. Ordinary user keys can read events but not
  change them.

### 10. Event view (`frontend.html`)

- New **Event** view: list of events (active first), and an event page:
  header with progress and time left; team cards; the fixtures list with
  score boxes per row (play-off rows have one pair per game, opened one at a
  time), Start/Saved/Delete per row, "Playing now"/"Next" and the favourite's
  win chance (`/elo/predict`'s formula on the teams' current members);
  results grid and standings; play-off section; action bar: Swap player, Add
  team, Later, Leave, Start play-off, Event key, Close/Reopen, Print, Copy.
- Locked events show read-only, with the reopen note if any.
- **Time left**: unplayed fixtures (play-off ties counted at their expected
  games) × the average duration of recent sessions with one match (the
  group's ~7½ min at the time of writing); fallback 10 min if there's no
  history.
- Print: A4, white, like the Kapustnica sheet. Copy: the sheet's text
  format, plus the play-off with game scores and the winner.
- Phone width works (16px gutter, no horizontal page scroll), as elsewhere.

### 11. API (read)

- `GET /events` and `GET /events/{id}`: everything the page needs in one
  response: teams with current members and status, fixtures with resolved
  teams, per-game scores, derived result, session id, and the players who
  actually played (from the session), standings, play-off state, lock state,
  time-left estimate.

### 12. Tests (must exist)

- Order: no three-in-a-row for 6 and 7 teams; back-to-backs minimal;
  deterministic; re-plan leaves played/started fixtures in place.
- Swap: a fixture played before the swap still has the old players (in its
  session and in Elo); one after it has the new ones.
- Add team mid-event; late team; leave (fixtures dropped, results kept,
  standings exclude dropped).
- Standings tie-breaks, including head-to-head.
- Play-off: seeding 1v4/2v3; top 2; best-of 1/3/5 decided at the right game;
  final best-of differs; sides fill per semi; refusal to flip a semi's winner
  after the final/third-place tie has started; no draws; no game after the
  tie is decided.
- Lock: each route listed in section 8 refuses for a closed event; reopen
  works and records who; event key revoked on close.
- Event key: allowed on its own event's score routes, 403 on another event and
  on every other write route.
- Migration: runs on a copy of the dev DB; existing tournaments untouched.

## Left to the builder

- The ordering algorithm and how re-planning scores candidates.
- Exact endpoint shapes and error texts beyond what's fixed above; module
  layout (an `events` module next to `competitions` is the obvious home).
- How the event key scope is checked (middleware vs per-handler), as long as
  the "allowed" list in section 9 is exact.
- Visual details of the view, within the existing frontend style.
- Whether "Later" also accepts "earlier".

## Calls I made (to check while reading)

- Added **Team arrives late** (re-plan a team's matches to the end): it
  happened at Kapustnica but we didn't discuss it as a feature.
- Keep a minimal **reopen record** (last reopen only).
- **Play-off can be cancelled** only before any tie starts.
- **Time left** uses average recent session length, fallback 10 minutes.
- The lock also blocks editing/deleting the tournament itself, and moving
  sessions in or out of it.
- A team can't leave during a running play-off tie.
- Event sessions can only be changed through the event, open or closed;
  no other session can be tagged with an event's tournament (7a).
- Players are created when named in the event (not on first match).
