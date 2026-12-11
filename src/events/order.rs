//! Round-robin fixture ordering: spread each team's matches out so nobody
//! plays several fixtures in a row.

pub type Fixture = (i64, i64);

/// Upper bound on search nodes per group; the best order found so far is
/// returned when it runs out.
const NODE_BUDGET: usize = 200_000;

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

struct Search {
    best: Vec<Fixture>,
    best_cost: (usize, usize),
    nodes: usize,
}

impl Search {
    fn dfs(
        &mut self,
        remaining: &mut Vec<Fixture>,
        current: &mut Vec<Fixture>,
        cost_so_far: (usize, usize),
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
        // Candidates cheapest first; the stable sort keeps `pending` order on ties.
        let mut picks: Vec<Fixture> = remaining.clone();
        picks.sort_by_key(|&f| {
            let (t, b) = step_cost(f, p1, p2);
            (t, b)
        });
        for f in picks {
            if self.nodes >= NODE_BUDGET || self.best_cost == (0, 0) {
                return;
            }
            self.nodes += 1;
            let (t, b) = step_cost(f, p1, p2);
            let next = (cost_so_far.0 + t, cost_so_far.1 + b);
            if next >= self.best_cost {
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

/// Order one group of fixtures after the given two-fixture tail.
fn order_group(group: &[Fixture], p1: Option<Fixture>, p2: Option<Fixture>) -> Vec<Fixture> {
    if group.is_empty() {
        return Vec::new();
    }
    let mut search = Search {
        best: group.to_vec(),
        best_cost: (usize::MAX, usize::MAX),
        nodes: 0,
    };
    let mut remaining = group.to_vec();
    search.dfs(&mut remaining, &mut Vec::new(), (0, 0), p1, p2);
    search.best
}

fn tail(seq: &[Fixture]) -> (Option<Fixture>, Option<Fixture>) {
    (
        seq.last().copied(),
        seq.len().checked_sub(2).map(|i| seq[i]),
    )
}

/// Reorder `pending` to minimise (triples, back-to-backs), continuing after the
/// tail of `history`. Fixtures involving a team in `late` go after all others.
pub fn plan(history: &[Fixture], pending: &[Fixture], late: &[i64]) -> Vec<Fixture> {
    let (late_fx, normal): (Vec<Fixture>, Vec<Fixture>) = pending
        .iter()
        .copied()
        .partition(|&f| late.iter().any(|&t| has(f, t)));
    let (p1, p2) = tail(history);
    let mut result = order_group(&normal, p1, p2);
    let combined: Vec<Fixture> = history.iter().chain(result.iter()).copied().collect();
    let (p1, p2) = tail(&combined);
    result.extend(order_group(&late_fx, p1, p2));
    result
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
    fn late_team_last() {
        let result = plan(&[], &all(6), &[5]);
        assert_eq!(result.len(), 15);
        let first_late = result.iter().position(|&f| has(f, 5)).unwrap();
        assert!(result[first_late..].iter().all(|&f| has(f, 5)));
        // Team 5 plays all its fixtures in one block, so triples are unavoidable
        // there; the fixtures before it must still be clean.
        assert_eq!(cost(&result[..first_late]), (0, 0));
    }

    #[test]
    fn fast_enough() {
        let pending = all(8);
        let start = Instant::now();
        plan(&[], &pending, &[]);
        assert!(start.elapsed().as_millis() < 200);
    }
}
