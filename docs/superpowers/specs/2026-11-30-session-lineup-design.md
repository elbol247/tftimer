# Session current lineup — design

## Why
During a session players reshuffle teams to balance play. Today the app only
remembers the *starting* teams: after a swap you must retype the new teams for
every match (blank = starting teams, silently wrong), the session card/overview
keep showing the starting teams, and the win prediction is for a lineup that
may not be playing. Goal: never retype names, and always show (and predict for)
the lineup actually playing right now.

## Goals / non-goals
- Goal: a stored **current lineup** per session, changed with one action, used
  as the default for new matches and shown everywhere "current teams" appear.
- Goal: prediction reflects a swap immediately, survives reloads, same on every
  device.
- Non-goal: players joining mid-session (user finishes the session and starts a
  new one, which keeps time played correct). Swaps only move existing players.
- Non-goal: a history of lineup changes — each match already records its lineup.
- Anti-goal: any change to how Elo is computed or to the starting teams used by
  the daily summary.

## Approaches
- **A. Infer current lineup from the last saved match.** No schema change, but
  a swap only becomes real once a match is saved; until then the prediction is
  for the old lineup or lives only in one browser tab.
- **B. Store the current lineup on the session (chosen).** Small schema change;
  swap is saved immediately, prediction updates at once, survives reloads.
- C. Timestamped lineup history — rejected, redundant with per-match lineups.

## Design (B)
**Storage.** New table `session_lineup(session_id, player_id, team)`,
PK `(session_id, player_id)`, FK to sessions `ON DELETE CASCADE`.
`session_players` keeps the starting teams, unchanged.
- Created with the session (= starting teams).
- Migration (idempotent, runs on every open): for each session with no
  `session_lineup` rows, backfill from its last match's players (highest match
  id), or from `session_players` if it has no matches.

**API.**
- `PUT /sessions/{id}/lineup` `{team1: [names], team2: [names]}` — same
  validation as match teams (valid names, each team non-empty, no player on
  both sides). Replaces the lineup. No Elo recalculation needed.
- Session responses gain `lineup: {team1: [Player], team2: [Player]}`;
  existing `team1/team2` keep meaning starting teams.
- `POST /sessions/{id}/matches` with empty teams uses the **current lineup**
  (not the starting teams). If explicit teams are given, the match uses them
  and the current lineup is updated to them in the same transaction.
- Editing or deleting a match never changes the current lineup.

**UI.**
- Session overview: "Current lineup" block with the two teams, the win
  prediction for that lineup, and a **Change teams** button. If the lineup
  differs from the start, a small "Started as: …" line.
- Change teams: the session's players as chips in two columns; click a chip to
  move it to the other side; **Save** / **Cancel**. Save disabled unless each
  team has ≥1 player.
- Add Match form: no team text inputs; shows the current lineup read-only and
  just takes score/winner.
- Edit Match keeps editable teams (for fixing mistakes), using the same
  click-to-move chips instead of comma-separated text.
- Session card in the list shows the current lineup.
- Prediction: uses `POST /elo/predict` with the current lineup's player ids
  (latest global Elo), replacing the hand-rolled client-side calculation.

## Left to the builder
Exact markup/styling, error messages, test layout (tests use `db::open_temp`).
