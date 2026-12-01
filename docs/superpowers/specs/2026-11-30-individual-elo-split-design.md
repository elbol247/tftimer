# Individual Elo split within a team — design

## Intent
Players asked for fairer per-player Elo changes in 2v2. Today both teammates
get the same change, so a strong player paired with a weak one gains a lot for
beating opponents weaker than him. The change for each player should reflect
their own strength relative to the opponents.

## Goals
- On a team **gain**, the stronger teammate gains less and the weaker gains more.
- On a team **loss**, the stronger teammate loses more and the weaker loses less.
- Applied to all history (user decision): every rating is re-rated by the
  existing full replay; there is no cutover date and no second formula.

## Non-goals / anti-goals
- No change to how a *team's* total change is computed (K, margin-of-victory
  factor, team-average expectation all stay).
- No change to win probability (`team1_win_prob`), lineup prediction
  (`/elo/predict`) — they stay team-average based.
- Must not break the zero-sum property: winners gain exactly what losers lose.
- 1v1 matches and teams of equal-rated teammates must rate exactly as today.

## Approaches (considered; user picked B)
Worked example: team1 (1200, 1200) vs team2 (1300, 1000), team2 wins by 1.
- A. Each player's own expectation vs opponents' average: P3 +4.3, P4 +9.1;
  not zero-sum (+13.4 vs −13.7), pool drifts over replayed history.
- **B. Team change as today, split by individual odds (chosen):** P3 +4.4,
  P4 +9.3, team1 −6.9 each; zero-sum; predictions unchanged.
- C. 50/50 blend of today and A: softer, adds a tuning knob with no clear value.

## The rule (B)
For each match with both teams non-empty, using pre-match ratings:
1. `E_team` = expected score of the team's average vs the opponents' average
   (unchanged), `mov` = margin-of-victory factor (unchanged).
2. Team total `T = n_avg · K · mov · (actual − E_team)` with
   `n_avg = (n1 + n2) / 2`, so team 1 gets `+T` and team 2 gets exactly `−T`.
   For equal team sizes this equals today's `n · K · mov · (actual − E_team)`.
   (User decision: every match is zero-sum, including uneven sizes like 2v1;
   the old per-player rule was not zero-sum there and that was a bug. Pot size
   "average team size" chosen over smaller/larger team size: symmetric, and
   1v1/2v2 unchanged. Example: two 1200s beat one 1200 by one goal → winners
   +4.5 each, single loser −9.)
3. Each player's individual expectation `e_i = expected_score(r_i, opp_avg)`.
4. Weights: if `T > 0`, `w_i = 1 − e_i`; if `T < 0`, `w_i = e_i`.
   Player change `= T · w_i / Σw`. If `T == 0`, nobody changes.
   (Σw > 0 always since 0 < e_i < 1; guard anyway and fall back to an equal split.)
5. Draws need no special case: a favoured team drawing has `T < 0`, so its
   stronger player loses more; the underdog team has `T > 0`.

Properties: per team the shares sum to its total and the two totals cancel, so
every match is zero-sum (also 2v1); equal teammates ⇒ equal weights ⇒ identical
to today; 1v1 and 2v2 totals ⇒ identical to today. On the current data (all
2v2) the pot change affects no rating.

## Where
Only `elo::replay` changes (it feeds global ratings, stored snapshots, and
on-demand season/tournament ratings alike). Stored ratings are rebuilt by the
existing recalculation; the dev DB is re-rated by `POST /elo/recalculate`, the
stable DB by its first match write or a Recalculate click after promotion.

## Verification
- Unit tests: the worked example (shares, signs, and win/loss/draw cases),
  zero-sum per match, 1v1 and equal-teammate matches unchanged vs the old rule.
- Before/after comparison on a copy of the dev DB (old vs new binary, ports
  8083/8084): current rating and rank per player, largest movers — shown to the
  user before promotion so the shift can be announced. The user refreshes the
  dev DB from stable first, so the comparison reflects real data; the comparison
  itself only ever reads `data/dev/` (copied to a scratch file).

## Left to the builder
Code structure inside `replay`, test names, comparison report format.

## Accepted consequence (user decision, 2026-12-01)
The before/after comparison on stable data showed that the rule compresses
ratings (top-to-bottom spread 624 → 268; e.g. Tomas −217, Roman +194, Peter
3rd → 5th). Cause: "gain less on a win, lose more on a loss" gives the stronger
teammate a negative expected change whenever the team performs exactly as
expected, so frequent partners drift toward each other. Alternatives offered —
keep the equal split, or a constant smaller share for the stronger player on
both wins and losses (no drift) — were declined; the user chose to keep this
rule as specified.
