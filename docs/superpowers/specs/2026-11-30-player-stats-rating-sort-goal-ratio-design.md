# Player stats: rating sort by default, goal ratio — design (short)

**Why:** Elo is the leaderboard people care about; goal difference grows with
games played, a ratio compares players fairly.

**Goals:** Player Statistics opens sorted by Elo rating; the "Difference"
column shows goals for ÷ goals against.
**Non-goals:** Team Statistics (its "Diff" column and Wins default) unchanged.

**Approaches:** compute the ratio in the frontend from `score_for` /
`score_against`, or send it from the API. Chosen: API sends `score_ratio`
(user: only the frontend reads the API, so `score_diff` is removed from
player stats rather than kept alongside).

**Design**
- `/stats` default `by` = `elo` (was `wins`); `wins` and `time` still work.
- Frontend sort dropdown lists Elo Rating first, so it is the default.
- `PlayerStatRow.score_diff` → `score_ratio: Option<f64>` =
  `score_for / score_against`, `null` when `score_against == 0`.
  `score_diff` also removed from `models::PlayerStat` and its SQL.
- Column header "Goal Ratio"; value with 2 decimals; green > 1, red < 1,
  neutral = 1. `-` when no goals either way, `∞` when goals for > 0 and
  against = 0.
