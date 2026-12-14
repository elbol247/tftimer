# Player positions (attacker / defender) — design

Date: 2026-12-14. Status: approved in conversation.

## Intent
Record who played attack and who played defence in each match, so position
stats can be built later. **Recording only:** stats, Elo, balancer and
events are unchanged.

## Goals / non-goals
- Goals: positions on session creation, on the current lineup (carried to new
  matches) and on matches (add / edit); shown on match cards; available in the
  API for the desktop UI and the colleague's mobile app.
- Non-goals: stats per position, Elo per position, positions on the event
  page (event-created sessions/matches leave them unknown for now).
- Anti-goals: breaking existing API callers (old mobile app builds); making
  positions mandatory; mixing this up with the player's *preferred* position
  (`src/position.rs`, used by the balancer).

## Rules
- Positions are **optional** (`attack` | `defence` | unknown).
- They only apply to a team of exactly two players. A solo player's position
  is ignored (stored unknown). Teams of 3+ remain possible through the API,
  positions ignored.
- Within a two-player team: at most one attacker and at most one defender;
  sending two of the same is a 400. One known + one unknown is accepted as
  is (the server does not infer the other).
- Old data: all positions unknown. Nothing is backfilled.

## Approaches considered (API input shape)
1. **Team entries are a name or an object** `{"name","position"}` — picked:
   fully backward compatible, works for any team size, one list per team.
2. Parallel lists `team1_positions: [...]` — easy to misalign.
3. Fixed fields `team1_attacker` / `team1_defender` — breaks on 1v1 / 3+.

## Data
Nullable `position TEXT CHECK (position IN ('attack','defence'))` added with
`ALTER TABLE ... ADD COLUMN` (only if missing) to `match_players`,
`session_lineup` and `session_players`. Additive, safe with foreign keys
off and unattended at container start.

## API
- Input (`POST /sessions`, `PUT /sessions/{id}/lineup`, `POST
  /sessions/{id}/matches`, `PUT /matches/{id}`): every entry of `team1` /
  `team2` may be `"Alice"` or `{"name": "Alice", "position": "attack"}`;
  mixing is allowed.
- Output: team members of sessions (starting teams), lineups and matches gain
  `"position": "attack" | "defence" | null`. Other endpoints that return
  plain players are unchanged.
- Creating a session sets the lineup (as today) including positions. A match
  added with an empty side takes that side from the lineup **with its
  positions**. `PUT /lineup` replaces positions along with players.
- OpenAPI docs (utoipa) describe the new shapes.

## UI
- **Session creation:** the comma-separated inputs are replaced by a grid:

  ```
          Team 1                    Team 2
   [A][D]  Alice   [A][D]
   [A][D]  Bob     [A][D]
   [ search / add new player… ]
  ```
  Rows: all players, most recently active first, filtered by the search box;
  typing an unknown name offers it as a new row. Each team has one A and one
  D slot; tapping a taken slot replaces its holder, tapping a selected slot
  clears it; a player holds at most one slot (picking on one side removes
  them from the other). Create is enabled when each team has ≥ 1 player.
  Duration and tournament fields stay.
- **Lineup edit and match edit:** the same grid component, rows = the
  session's players (lineup + starting teams + match players) plus
  "add player". Replaces the click-to-move chip picker.
- **Display:** current lineup and match cards mark ⚔ attacker / 🛡 defender
  next to names; unknown shows no marker.
- The grid only builds teams of 1–2 players.

## Left to the builder
Exact Rust types and naming (keep apart from `position::Position`, e.g. a
`Role`/`PlayPosition` enum), how "most recently active" is computed (existing
player list endpoint or a new sort), styling of the grid on mobile widths,
tests (handlers + migrations + lineup carry-over), CHANGELOG entry.
