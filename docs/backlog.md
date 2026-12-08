# Backlog

Ideas agreed on but not scheduled yet. When one is picked up, write a design
under `docs/superpowers/specs/` and remove it from here.

## Team balancer (split a pool of players into balanced 2v2 teams)

Raised 2026-12-08. A bigger feature than a plain "fairest split": it needs
position data that doesn't exist yet.

**Goal:** given the players who showed up, the app proposes balanced teams of
two.

**Rules from the user:**
- Teams are always pairs (2 players). Only an **even** number of players is
  accepted; an odd pool is rejected with a clear message.
- Every player gets a **position grade**, one of:
  - pure attacker
  - pure defender
  - both, equally
  - both, with a preference (attack or defence)
- A balanced split takes both strength (Elo) and positions into account: a
  pair of two pure attackers (or two pure defenders) is a bad pair even if
  their Elo adds up well.

**Open questions for the design:**
- Who sets a player's grade: admins only, or each player for themselves (a key
  linked to a player)?
- How heavily a position clash weighs against an Elo difference (hard rule vs
  penalty in the score).
- Pools larger than 4: output several pairs (for rotating games) or
  specific matchups (pair A vs pair B)?
- Whether to suggest whom to swap when the result isn't close enough.
- Pure Elo already exists server-side (`/elo/predict`, `elo::split_team_change`);
  the pairing search over a small pool (4-8 players) can be exhaustive.
