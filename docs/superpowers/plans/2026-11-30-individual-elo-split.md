# Individual Elo Split Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split each team's Elo change between teammates by their individual odds against the opponents, keeping the team total (and zero-sum) exactly as today.

**Architecture:** Only `elo::replay` changes. A new pure helper computes per-player shares of a team's total change; `replay` computes both teams' totals and shares from pre-match ratings, then applies them. Everything downstream (stored snapshots, competition Elo, daily Elo Δ) follows automatically through the existing full replay.

**Tech Stack:** Rust, rusqlite (existing).

**Spec:** `docs/superpowers/specs/2026-11-30-individual-elo-split-design.md`

## Global Constraints

- Team total per match (Task 1, equal sizes): `T = n · K · mov · (actual − E_team)` — superseded for uneven sizes by the zero-sum line below (Task 3) with `K_FACTOR = 12.0`, existing `mov` factor and team-average `expected_score`.
- Individual expectation `e_i = expected_score(r_i, opp_avg)` using PRE-match ratings.
- Weights: `T > 0` → `w_i = 1 − e_i`; `T < 0` → `w_i = e_i`; share `= T · w_i / Σw`; `T == 0` → all 0; `Σw <= 0` (guard) → equal split `T / n`.
- Zero-sum per match for ALL team sizes (user decision): team totals T1 = n_avg·K·mov·(actual1 − E_team1), T2 = −T1, n_avg = (n1+n2)/2. 1v1 and equal-rated teammates in equal-size teams must rate exactly as the old rule.
- `team1_win_prob`, `/elo/predict` and `session_win_probabilities` stay team-average based — do not touch them.
- AGENTS.md: never touch `data/stable/`; no `cargo build --release`; comparison runs on COPIES of `data/dev/tftimer.db` on ports 8083/8084 with `TFTIMER_DISABLE_BACKUP=1`.

## Review Focus

- All updates in a match must use pre-match ratings: team 2's shares must not see team 1's already-applied changes (test: `replay_uses_pre_match_ratings_for_both_teams`).
- Draw with uneven teams: favoured side loses, stronger teammate loses more (test: `split_draw_example`).
- 1v1 and equal teammates identical to the old rule (test: `equal_teammates_and_1v1_match_old_rule`).
- Uneven team sizes (2v1): shares still sum to that team's total and match is zero-sum (test: `zero_sum_with_uneven_team_sizes`).
- Competition (season/tournament) ratings use the same core — covered by existing `competition_ratings` tests continuing to pass.

---

### Task 1: Weighted split in `elo::replay`

**Files:**
- Modify: `src/elo.rs` (`replay`, new helper `split_team_change`, tests in `mod tests`)
- Modify: `AGENTS.md` (the Season/tournament Elo bullet: add one sentence that teammates split the team change by individual odds — see `elo::split_team_change`)

**Interfaces:**
- Produces: `pub fn split_team_change(team_ratings: &[f64], opp_avg: f64, team_total: f64) -> Vec<f64>` — one share per player, same order as `team_ratings`, summing to `team_total`.
- `replay` keeps its signature and `on_snapshot` contract (called once per player per match, after the update, with the unrounded rating).

- [ ] **Step 1: Write the failing tests** in `src/elo.rs` `mod tests` (assert with tolerance `1e-3` on 4-decimal values):

```rust
#[test] fn split_win_example() {
    // team2 (1300, 1000) beats team1 (1200, 1200), mov 1: team total +13.7151
    let s = split_team_change(&[1300.0, 1000.0], 1200.0, 13.7151);
    // ≈ [4.4089, 9.3062]; weaker gains more; sums to total
}
#[test] fn split_loss_example() {
    let s = split_team_change(&[1300.0, 1000.0], 1200.0, -10.2849);
    // ≈ [-7.4780, -2.8069]; stronger loses more
}
#[test] fn split_draw_example() {
    // via replay: draw (winner None, no scores) team1 [1200,1200] vs team2 [1300,1000]
    // team2 underdog gains +1.7151 total ≈ [0.5513, 1.1638]; team1 each ≈ -0.8576
}
#[test] fn split_zero_total_is_all_zero() { /* team_total 0.0 → [0.0, 0.0] */ }
#[test] fn equal_teammates_and_1v1_match_old_rule() {
    // replay a 1v1 and a (1200,1200)-vs-(1200,1200)-start 2v2 sequence; every
    // snapshot equals K*mov*(actual - E_team) applied equally (old rule).
}
#[test] fn zero_sum_with_uneven_team_sizes() {
    // replay a 2v1 match from a seeded state; Σ(after − before) over all three players == 0 (1e-9)
}
#[test] fn replay_uses_pre_match_ratings_for_both_teams() {
    // two matches: build ratings so players differ, then a third match; recompute the
    // expected per-player deltas by hand from the pre-match state and compare snapshots.
}
```

To seed uneven pre-match ratings for `replay`-level tests, play preliminary `ReplayMatch`es (e.g. player 3 wins several 1v1s) and read the state from the returned map / snapshots; compute expected deltas in the test from those pre-match values with the Global Constraints formulas.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test --bin tftimer elo::tests`
Expected: FAIL — `split_team_change` not found.

- [ ] **Step 3: Implement `split_team_change`** per Global Constraints (weights, `T == 0`, `Σw <= 0` guard).

- [ ] **Step 4: Change `replay`** so that, per match: compute both team averages and `E_team`, `mov`, each team's total `T`, and each team's shares via `split_team_change` — all from pre-match `state` — then apply shares, increment match counts, and call `on_snapshot` (same order as today: team 1 players then team 2 players). Update the doc comment on `replay` and the comment block above the update loop to describe the split.

- [ ] **Step 5: Run the full suite**

Run: `cargo test` and `cargo clippy --all-targets`
Expected: all pass (existing Elo tests that assumed equal teammate deltas on uneven teams must be checked: if one fails, it encoded the old rule — update its expected values from the new rule and say so in the report; do not loosen assertions).

- [ ] **Step 6: Update the AGENTS.md bullet** (see Files).

- [ ] **Step 7: Commit**

```bash
git add src/elo.rs AGENTS.md
git commit -m "feat: split team Elo change between teammates by individual odds"
```

### Task 2: Before/after rating comparison on real data

No code changes. Produces a report for the user before promotion.

**Files:**
- Create (scratch, not committed): `<scratch>/elo-split-compare.md`

**Interfaces:**
- Consumes: old binary (built from the commit BEFORE Task 1) and new binary (HEAD).

- [ ] **Step 1: Build both binaries** — `git stash`-free approach: `git worktree add <scratch>/old <pre-task-1-sha>` and `cargo build` there (or `cargo build --target-dir`), plus `cargo build` at HEAD. Copy `data/dev/tftimer.db` (now a copy of stable data) to two scratch files.

- [ ] **Step 2: Run** old on 8083 and new on 8084, each with `TFTIMER_DB=<its copy>`, `TFTIMER_DISABLE_BACKUP=1`. `POST /elo/recalculate` on both (rebuilds stored ratings with each rule).

- [ ] **Step 3: Diff** `GET /elo/ratings` (and `GET /stats` for sanity: matches/wins unchanged): per player old rating, new rating, Δ, old rank, new rank, matches. Report: full table sorted by new rank, top 5 risers/fallers, max |Δ|, and the check that Σ(rating − 1200) over all players is ≈ 0 for both (zero-sum).

- [ ] **Step 4: Clean up** — stop both servers, remove the worktree and DB copies.

### Task 3: Zero-sum pot for uneven team sizes

User decision after Task 1: every match must be zero-sum, including uneven
team sizes (2v1, 1v2). Pot = average team size (spec, "The rule (B)" step 2).

**Files:**
- Modify: `src/elo.rs` (`replay` team totals; tests in `mod tests`)
- Modify: `docs/superpowers/plans/…` none; AGENTS.md only if its Elo sentence mentions team totals

**Interfaces:**
- Consumes: `split_team_change(team_ratings, opp_avg, team_total) -> Vec<f64>` (Task 1), unchanged.
- `replay` signature and `on_snapshot` contract unchanged.

- [ ] **Step 1: Write the failing tests** in `src/elo.rs` `mod tests`:
  - `uneven_sizes_are_zero_sum`: fresh players, a 2v1 match where the pair wins by one goal (all start at 1200, mov 1): pair gets +4.5 each, single player −9.0 (1e-9); Σ of all deltas == 0 (1e-9). Also a 1v2 loss case from seeded uneven ratings: Σ deltas == 0.
  - Replace `team_shares_sum_to_team_total_with_uneven_team_sizes`' total expectation with the new pot (`n_avg = 1.5`) and add the zero-sum assertion.
- [ ] **Step 2: Run** `cargo test --bin tftimer elo::tests` — expected FAIL (pair gets +6 each, single −6).
- [ ] **Step 3: Implement** in `replay`: `n_avg = (team1.len() + team2.len()) as f64 / 2.0`; team 1 total `T1 = n_avg · K_FACTOR · mov · (actual1 − E_team1)`, team 2 total `T2 = −T1`; shares via `split_team_change` as before. Update the doc/comment wording ("team total") accordingly.
- [ ] **Step 4: Run** `cargo test` and `cargo clippy --all-targets` — all pass, 0 warnings; `equal_teammates_and_1v1_match_old_rule` must still pass unchanged.
- [ ] **Step 5: Commit** `fix: make uneven-size matches zero-sum (pot = average team size)`.
