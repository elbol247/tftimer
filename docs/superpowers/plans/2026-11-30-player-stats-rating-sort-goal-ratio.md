# Stats Rating Sort + Goal Ratio Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Player stats default to Elo sort (team stats keep win %); both show goals-for ÷ goals-against instead of goal difference.

**Architecture:** Extract both leaderboard sorts into testable functions (player default `elo`, team default unchanged); replace `score_diff` with `score_ratio` in `PlayerStatRow`/`TeamStatRow`; update `frontend.html` dropdowns, headers and cells.

**Tech Stack:** Rust, actix-web, vanilla JS.

**Spec:** `docs/superpowers/specs/2026-11-30-player-stats-rating-sort-goal-ratio-design.md`

## Global Constraints

- AGENTS.md rules: no stable DB/server/release build. Dev server on 8082 only.
- `TeamStat.score_diff` stays internal (SQL tie-break); the unused `PlayerStat.score_diff` and its SQL column are removed.

## Review Focus

1. Goals for > 0, against = 0 → `score_ratio: null`, UI shows `∞`. Test in Task 1, manual in Task 2.
2. No scored matches (0/0) → `null`, UI shows `-`. Test in Task 1.
3. Players without a rating under default sort go last. Test in Task 1.

---

### Task 1: API — default Elo sort, score_ratio

**Files:** Modify `src/handlers.rs` (`StatsQuery` doc, `player_stats`, `team_stats_handler`, `PlayerStatRow`, `TeamStatRow`).

**Interfaces — Produces:**
- `fn goal_ratio(score_for: i64, score_against: i64) -> Option<f64>` — `None` when against is 0.
- `fn sort_player_stats(stats: &mut [PlayerStat], by: Option<&str>, ratings: &HashMap<i64, f64>)` — `None` ⇒ elo; `"wins"` keeps incoming order; `"time"` as today.
- `fn sort_team_stats(stats: &mut [TeamStat], by: Option<&str>)` — `None` ⇒ `"wins"` (keeps incoming SQL order = win %); `"elo"`, `"time"` as today.
- `score_ratio: Option<f64>` on both rows (replaces `score_diff`).

- [ ] **Step 1: Failing tests** (`handlers.rs`, new `#[cfg(test)] mod test_stats_sort`):
  - `goal_ratio_divides_for_by_against`: `(60,48)→Some(1.25)`, `(5,0)→None`, `(0,0)→None`, `(0,7)→Some(0.0)`.
  - `player_default_sort_is_elo`: A (rating 1100), B (1300), C (no rating), input order A,B,C; `None` ⇒ `[B, A, C]`.
  - `player_wins_sort_keeps_order`: `Some("wins")` ⇒ `[A, B, C]`.
  - `team_default_sort_keeps_win_pct_order`: teams X (elo 1150), Y (1250), input X,Y; `None` ⇒ `[X, Y]`; `Some("elo")` ⇒ `[Y, X]`.
- [ ] **Step 2:** `cargo test test_stats_sort` — Expected: FAIL (missing fns).
- [ ] **Step 3:** Implement by moving the existing `match by` bodies into the two functions.
- [ ] **Step 4:** `cargo test` — Expected: all PASS.
- [ ] **Step 5:** Commit `feat: stats default to Elo sort; goal ratio replaces difference`.

### Task 2: Frontend

**Files:** Modify `frontend.html` (`#stats-sort`, `#team-sort-by`, player header/`renderPlayerStat`, team header/`renderTeamStat`).

- [ ] **Step 1:** Elo Rating option first in the player `#stats-sort` dropdown; team dropdown unchanged.
- [ ] **Step 2:** Headers "Difference"/"Diff" → "Goal Ratio"; shared `formatGoalRatio(ratio, scoreFor)` returning the cell: `toFixed(2)`, green > 1, red < 1; `null` ⇒ `∞` if `scoreFor > 0` else `-`.
- [ ] **Step 3: Verify** on dev 8082 in browser: both tabs open with Elo selected and rows in rating order; ratios match for/against; no console errors.
- [ ] **Step 4:** Commit `feat: stats UI — Elo default player sort, goal ratio column`.
