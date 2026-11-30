# Player & team stats: rating sort by default, goal ratio — design (short)

**Why:** Elo is the leaderboard people care about; goal difference grows with
games played, a ratio compares players and teams fairly.

**Goals:** Player Statistics and Team Statistics both open sorted by Elo
rating; their goal-difference columns show goals for ÷ goals against.

**Approaches:** compute the ratio in the frontend from the for/against
fields, or send it from the API. Chosen: API sends `score_ratio` (user: only
the frontend reads the API, so `score_diff` is removed from the responses
rather than kept alongside).

**Design**
- `/stats` and `/stats/teams`: default `by` = `elo` (was `wins`); the other
  sort values still work.
- Both frontend sort dropdowns list Elo Rating first, so it is the default.
- `PlayerStatRow.score_diff` and `TeamStatRow.score_diff` →
  `score_ratio: Option<f64>` = for / against, `null` when against is 0.
  Internal model fields and SQL stay (team SQL uses goal difference as a
  tie-break for the wins order).
- Column headers "Goal Ratio"; value with 2 decimals; green > 1, red < 1,
  neutral = 1. `-` when no goals either way, `∞` when goals for > 0 and
  against = 0.
