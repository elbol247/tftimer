//! Round-robin fixture ordering: spread each team's matches out so nobody
//! plays several fixtures in a row.

pub type Fixture = (i64, i64);

/// Upper bound on search nodes for each depth-first search (`plan` runs one,
/// plus a seed search when late teams are given); the best order found so far
/// is returned when it runs out.
const NODE_BUDGET: usize = 20_000;

/// Every unordered pair once, lower id first, in lexicographic order.
pub fn pairings(teams: &[i64]) -> Vec<Fixture> {
    let mut sorted: Vec<i64> = teams.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = Vec::new();
    for (i, &a) in sorted.iter().enumerate() {
        for &b in &sorted[i + 1..] {
            out.push((a, b));
        }
    }
    out
}

fn has(f: Fixture, team: i64) -> bool {
    f.0 == team || f.1 == team
}

/// Cost of appending `f` after `p1` (the previous fixture) and `p2` (the one before it).
fn step_cost(f: Fixture, p1: Option<Fixture>, p2: Option<Fixture>) -> (usize, usize) {
    let Some(p1) = p1 else { return (0, 0) };
    let b2b = [f.0, f.1].iter().filter(|&&t| has(p1, t)).count();
    let triples = match p2 {
        Some(p2) => [f.0, f.1]
            .iter()
            .filter(|&&t| has(p1, t) && has(p2, t))
            .count(),
        None => 0,
    };
    (triples, b2b)
}

/// (three-in-a-row appearances, back-to-back appearances) of a sequence.
#[cfg(test)]
pub fn cost(seq: &[Fixture]) -> (usize, usize) {
    let (mut triples, mut b2b) = (0, 0);
    for i in 0..seq.len() {
        let p1 = i.checked_sub(1).map(|j| seq[j]);
        let p2 = i.checked_sub(2).map(|j| seq[j]);
        let (t, b) = step_cost(seq[i], p1, p2);
        triples += t;
        b2b += b;
    }
    (triples, b2b)
}

/// (triples, late penalty, back-to-backs), compared lexicographically.
type Cost = (usize, usize, usize);

struct Search<'a> {
    late: &'a [i64],
    total: usize,
    best: Vec<Fixture>,
    best_cost: Cost,
    /// Cost that cannot be beaten: no triples, late fixtures in the last slots, no back-to-backs.
    floor: Cost,
    nodes: usize,
}

impl Search<'_> {
    fn is_late(&self, f: Fixture) -> bool {
        self.late.iter().any(|&t| has(f, t))
    }

    fn cost_of(&self, order: &[Fixture], mut p1: Option<Fixture>, mut p2: Option<Fixture>) -> Cost {
        let mut total = (0, 0, 0);
        for (slot, &f) in order.iter().enumerate() {
            let (t, b) = step_cost(f, p1, p2);
            let penalty = if self.is_late(f) { self.total - 1 - slot } else { 0 };
            total = (total.0 + t, total.1 + penalty, total.2 + b);
            p2 = p1;
            p1 = Some(f);
        }
        total
    }

    fn dfs(
        &mut self,
        remaining: &mut Vec<Fixture>,
        current: &mut Vec<Fixture>,
        cost_so_far: Cost,
        p1: Option<Fixture>,
        p2: Option<Fixture>,
    ) {
        if remaining.is_empty() {
            if cost_so_far < self.best_cost {
                self.best_cost = cost_so_far;
                self.best = current.clone();
            }
            return;
        }
        // Candidates cheapest first (late fixtures held back); the stable sort
        // keeps `pending` order on ties.
        let mut picks: Vec<Fixture> = remaining.clone();
        picks.sort_by_key(|&f| {
            let (t, b) = step_cost(f, p1, p2);
            (t, self.is_late(f), b)
        });
        let slot = current.len();
        let late_left = remaining.iter().filter(|&&f| self.is_late(f)).count();
        for f in picks {
            if self.nodes >= NODE_BUDGET || self.best_cost == self.floor {
                return;
            }
            self.nodes += 1;
            let (t, b) = step_cost(f, p1, p2);
            let late_here = self.is_late(f);
            let penalty = if late_here { self.total - 1 - slot } else { 0 };
            let next = (
                cost_so_far.0 + t,
                cost_so_far.1 + penalty,
                cost_so_far.2 + b,
            );
            // Lower bound: the other late fixtures still left fill the last slots.
            let others = late_left - late_here as usize;
            let bound = (next.0, next.1 + others * others.saturating_sub(1) / 2, next.2);
            if bound >= self.best_cost {
                continue;
            }
            let pos = remaining
                .iter()
                .position(|&r| r == f)
                .expect("candidate is still remaining");
            remaining.remove(pos);
            current.push(f);
            self.dfs(remaining, current, next, Some(f), p1);
            current.pop();
            remaining.insert(pos, f);
        }
    }
}

fn tail(seq: &[Fixture]) -> (Option<Fixture>, Option<Fixture>) {
    (
        seq.last().copied(),
        seq.len().checked_sub(2).map(|i| seq[i]),
    )
}

/// Reorder `pending` to minimise, lexicographically, (three-in-a-row
/// appearances, late penalty, back-to-back appearances), continuing after the
/// tail of `history`. Fixtures involving a team in `late` tend towards the end
/// of the result: each costs its distance from the last slot, but avoiding
/// triples always outranks lateness.
pub fn plan(history: &[Fixture], pending: &[Fixture], late: &[i64]) -> Vec<Fixture> {
    if pending.is_empty() {
        return Vec::new();
    }
    let late_count = pending
        .iter()
        .filter(|&&f| late.iter().any(|&t| has(f, t)))
        .count();
    let mut search = Search {
        late,
        total: pending.len(),
        best: pending.to_vec(),
        best_cost: (usize::MAX, usize::MAX, usize::MAX),
        floor: (0, late_count * late_count.saturating_sub(1) / 2, 0),
        nodes: 0,
    };
    let (p1, p2) = tail(history);
    if late_count > 0 {
        // Seed with the best order that ignores lateness, so a tight node
        // budget never ends up worse than "no triples, wherever late teams land".
        let mut plain = Search {
            late: &[],
            total: pending.len(),
            best: pending.to_vec(),
            best_cost: (usize::MAX, usize::MAX, usize::MAX),
            floor: (0, 0, 0),
            nodes: 0,
        };
        plain.dfs(&mut pending.to_vec(), &mut Vec::new(), (0, 0, 0), p1, p2);
        search.best_cost = search.cost_of(&plain.best, p1, p2);
        search.best = plain.best;
    }
    let mut remaining = pending.to_vec();
    search.dfs(&mut remaining, &mut Vec::new(), (0, 0, 0), p1, p2);
    search.best
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn all(n: i64) -> Vec<Fixture> {
        pairings(&(1..=n).collect::<Vec<_>>())
    }

    #[test]
    fn pairings_count() {
        let six = pairings(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(six.len(), 15);
        assert_eq!(all(7).len(), 21);
        let mut dedup = six.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(dedup.len(), six.len());
        assert!(six.contains(&(1, 2)));
        assert!(!six.contains(&(2, 1)));
    }

    #[test]
    fn no_back_to_back_for_5_to_8() {
        for n in 5..=8 {
            assert_eq!(cost(&plan(&[], &all(n), &[])), (0, 0), "n = {n}");
        }
    }

    #[test]
    fn no_triples_for_4() {
        assert_eq!(cost(&plan(&[], &all(4), &[])).0, 0);
    }

    #[test]
    fn deterministic() {
        let pending = all(6);
        assert_eq!(plan(&[], &pending, &[]), plan(&[], &pending, &[]));
    }

    #[test]
    fn continuity_with_history() {
        let history = vec![(1, 2)];
        let pending: Vec<Fixture> = all(6).into_iter().filter(|&f| f != (1, 2)).collect();
        let result = plan(&history, &pending, &[]);
        assert_eq!(result.len(), 14);
        let first = result[0];
        assert!(!has(first, 1) && !has(first, 2));
        let full: Vec<Fixture> = history.iter().chain(result.iter()).copied().collect();
        assert_eq!(cost(&full), (0, 0));
    }

    #[test]
    fn late_team_tends_last() {
        let result = plan(&[], &all(6), &[5]);
        assert_eq!(result.len(), 15);
        assert_eq!(cost(&result).0, 0);
        assert!(has(*result.last().unwrap(), 5));
        assert!(result[..7].iter().all(|&f| !has(f, 5)));
    }

    #[test]
    fn fast_enough_with_late_team() {
        let pending = all(8);
        let start = Instant::now();
        let result = plan(&[], &pending, &[8]);
        assert!(start.elapsed().as_millis() < 1000);
        assert_eq!(cost(&result).0, 0);
    }

    #[test]
    fn fast_enough() {
        let pending = all(8);
        let start = Instant::now();
        plan(&[], &pending, &[]);
        assert!(start.elapsed().as_millis() < 1000);
    }
}
