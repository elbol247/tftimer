# Backlog

Ideas agreed on but not scheduled yet. When one is picked up, write a design
under `docs/superpowers/specs/` and remove it from here.

## Event page (one-evening tournament on one table)

Raised 2026-12-10 after Kapustnica 2026, which ran on a hand-made score sheet
plus a local helper script because the app had no such page. Meant to follow
on from the team balancer (designed in
`docs/superpowers/specs/2026-12-10-team-balancer-design.md`): the balancer
proposes the teams, this page runs the evening with them.

**Goal:** an admin sets up an event (tournament) with fixed teams, and the
app gives a page to run it from: match order, entering scores, live standings.

**What the hand-made version did (worth keeping):**
- Fixed teams for the whole evening; every team plays every other once
  (6 teams = 15 matches, 7 = 21), ordered so no team plays twice in a row.
- Each match shows the favourite's win chance; the next match to play is
  highlighted.
- Entering a score saves it as a session for that pairing, tagged with the
  event's tournament, holding the one match; Elo is recalculated as usual.
  An optional Start button gave the session its real start time.
- Fixing a score updates the same match; deleting removes that session.
- A results grid (team vs team) and standings sorted by wins, then goal
  difference, then the match between the tied teams, then goals scored.
- A printable version (A4, white) and "copy results as text".

**Why it has to live in the app:** a separate page can't call the API from a
browser (no CORS), so the hand-made one needed a local Python proxy holding
an admin key. Served from tftimer itself, the page can use the key the main
UI is already logged in with.

**Open questions for the design:**
- Where teams come from: the balancer's output, typed in by hand, or both
  (balancer proposes, admin edits).
- Does an event need new storage (teams, order), or can it be derived from
  the tournament's sessions plus a small "event" record?
- Odd pools and the borrowed-partner team ("team 7" in the balancer design): how the order
  and standings treat a team whose second player changes each match.
- Guests: create them as players on first match (as today), or mark them
  as guests so they can be hidden from regular stats afterwards.
- Who may enter scores: admins only, or any key. Today any key can create a
  session already tagged with an active tournament, but re-tagging a session
  (`PUT /sessions/{id}/tournament`), creating a tournament and deleting a
  session are admin-only.
- Other formats later (several tables, knockout after the round robin).
