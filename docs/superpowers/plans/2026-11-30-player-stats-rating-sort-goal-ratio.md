# Player Stats Rating Sort + Goal Ratio Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Player Statistics defaults to Elo sort and shows goals-for ÷ goals-against instead of goal difference.

**Architecture:** Extract the player leaderboard sort into a testable function with `elo` as default; replace `score_diff` with `score_ratio` in player stats (model, SQL, view); update `frontend.html` dropdown, header and cell.

**Tech Stack:** Rust, actix-web, rusqlite, vanilla JS.

**Spec:** `docs/superpowers/specs/2026-11-30-player-stats-rating-sort-goal-ratio-design.md`

## Global Constraints

- AGENTS.md rules: no stable DB/server/release build. Dev server on 8082 only.
- Team stats (`TeamStat`, `TeamStatRow`, `/stats/teams`) unchanged.

## Review Focus

1. Player with goals for > 0, against = 0 → `score_ratio: null`, UI shows `∞`. Test in Task 1 (ratio fn), manual in Task 2.
2. Player with no scored matches (0/0) → `null`, UI shows `-`. Test in Task 1.
3. Players without a rating under default sort sort last, not first. Test in Task 1.

---

### Task 1: API — default Elo sort, score_ratio

**Files:** Modify `src/handlers.rs` (StatsQuery doc, `player_stats`, `PlayerStatRow`), `src/models.rs` (`PlayerStat`, `player_full_stats` SQL/row mapping).

**Interfaces — Produces:**
- `fn sort_player_stats(stats: &mut [PlayerStat], by: Option<&str>, ratings: &HashMap<i64, f64>)` — `None` ⇒ `"elo"`; `"wins"` keeps incoming (SQL) order; `"time"` as today.
- `fn goal_ratio(score_for: i64, score_against: i64) -> Option<f64>` — `None` when against is 0.
- `PlayerStatRow.score_ratio: Option<f64>` (replaces `score_diff`).

- [ ] **Step 1: Failing tests** (`handlers.rs`, new `#[cfg(test)] mod test_player_stats`):
  - `goal_ratio_divides_for_by_against`: `goal_ratio(60, 48) == Some(1.25)`; `goal_ratio(5, 0) == None`; `goal_ratio(0, 0) == None`; `goal_ratio(0, 7) == Some(0.0)`.
  - `default_sort_is_elo`: three `PlayerStat`s A (1 win, rating 1100), B (5 wins, rating 1300), C (3 wins, no rating), in that order; `sort_player_stats(.., None, ..)` ⇒ names `[B, A, C]`.
  - `wins_sort_keeps_sql_order`: same input, `Some("wins")` ⇒ `[A, B, C]` unchanged.
- [ ] **Step 2:** `cargo test test_player_stats` — Expected: FAIL (missing fns).
- [ ] **Step 3:** Implement; move the existing `match by` body into `sort_player_stats`; drop `score_diff` from `PlayerStat`, its SQL column and row index 10.
- [ ] **Step 4:** `cargo test` — Expected: all PASS.
- [ ] **Step 5:** Commit `feat: player stats default to Elo sort; goal ratio replaces difference`.

### Task 2: Frontend

**Files:** Modify `frontend.html` (`#stats-sort` options ~line 398, header ~1590, `renderPlayerStat` ~1616).

- [ ] **Step 1:** Put `<option value="elo">Elo Rating</option>` first in `#stats-sort`.
- [ ] **Step 2:** Header "Difference" → "Goal Ratio"; cell: `p.score_ratio` with `toFixed(2)`, green > 1, red < 1; `null` ⇒ `∞` if `p.score_for > 0` else `-`.
- [ ] **Step 3: Verify** on dev 8082 in browser: stats tab opens with Elo selected and rows in rating order; ratio cells match `score_for/score_against`; no console errors.
- [ ] **Step 4:** Commit `feat: player stats UI — Elo default sort, goal ratio column`.
