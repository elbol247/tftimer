//! Exhaustive search over all ways to pair the pool, with branch-and-bound.
//!
//! The score of a split decomposes into parts that only grow as pairs are
//! added: the mean term of evenness (each team's edge against the average
//! team; the average team strength is the same for every split of a pool),
//! the position and record costs, and the most one-sided matchup (its
//! extremes can only widen). So a partial split's score is a lower bound for
//! every split that completes it, and subtrees that cannot beat what the
//! options still need are skipped.

use super::Problem;
use super::score::{edge, pair_cost, record_cost, team7_strength};

pub(super) const MAX: usize = 17;
const MAX_PAIRS: usize = MAX / 2;
const EPS: f64 = 1e-9;

/// A complete split found by the search, with the values option selection compares.
#[derive(Clone, Copy)]
pub(super) struct Leaf {
    pairs: [(u8, u8); MAX_PAIRS],
    len: u8,
    pub team7: Option<usize>,
    pub kept: usize,
    score: f64,
    score_nc: f64,
}

impl Leaf {
    pub fn pairs(&self) -> Vec<(usize, usize)> {
        self.pairs[..self.len as usize]
            .iter()
            .map(|&(a, b)| (a as usize, b as usize))
            .collect()
    }
}

/// Pool-wide facts the search needs, by person index.
pub(super) struct Graph {
    pub n: usize,
    pub strength: [[f64; MAX]; MAX],
    /// Position cost without the same-side-pure term, plus record cost.
    pub cost_nc: [[f64; MAX]; MAX],
    pub pure: [[bool; MAX]; MAX],
    pub apart: [[bool; MAX]; MAX],
    pub forced: [Option<usize>; MAX],
    /// Valid current pairs (both present, not contradicted by a rule), as a matrix and a list.
    pub kept: [[bool; MAX]; MAX],
    pub kept_list: Vec<(usize, usize)>,
    pub current_team7: Option<usize>,
}

impl Graph {
    pub fn new(
        p: &Problem,
        forced: [Option<usize>; MAX],
        apart: [[bool; MAX]; MAX],
        kept_list: Vec<(usize, usize)>,
        current_team7: Option<usize>,
    ) -> Graph {
        let n = p.people.len();
        let mut g = Graph {
            n,
            strength: [[0.0; MAX]; MAX],
            cost_nc: [[0.0; MAX]; MAX],
            pure: [[false; MAX]; MAX],
            apart,
            forced,
            kept: [[false; MAX]; MAX],
            kept_list,
            current_team7,
        };
        for i in 0..n {
            for j in 0..n {
                if i == j {
                    continue;
                }
                g.strength[i][j] = (p.people[i].rating + p.people[j].rating) / 2.0;
                let (c, pure) = pair_cost(p.people[i].position, p.people[j].position, &p.weights);
                g.pure[i][j] = pure;
                g.cost_nc[i][j] = if pure { 0.0 } else { c } + record_cost(p, i, j);
            }
        }
        for &(a, b) in &g.kept_list {
            g.kept[a][b] = true;
            g.kept[b][a] = true;
        }
        g
    }
}

/// What option selection needs, among the splits with the most kept pairs.
#[derive(Default)]
pub(super) struct Found {
    pub best_kept: Option<usize>,
    /// Best by score among splits without a same-side clash.
    pub clean: Option<Leaf>,
    /// Best by score without the same-side-pure term, among clashing splits;
    /// exact whenever it beats `clean` by at least `clearly_better` (the only
    /// case in which it is shown), otherwise possibly not the best one.
    pub over: Option<Leaf>,
    /// Best by score among clashing splits (used only when no clean split exists).
    pub all: Option<Leaf>,
    /// Every split (only when collecting all, i.e. for 4 people).
    pub every: Vec<Leaf>,
}

struct Run<'a> {
    g: &'a Graph,
    pure_w: f64,
    clearly_better: f64,
    prune: bool,
    collect_all: bool,
    team7: Option<usize>,
    /// Edge against the average team, per pair.
    d: [[f64; MAX]; MAX],
    /// Half of the least each person can add to the score (evenness mean term
    /// plus costs) through any partner: unpaired people add at least the sum.
    half: [f64; MAX],
    /// Partners of each person, those making a pair closest to an average team first.
    order: [[u8; MAX]; MAX],
    teams: f64,
    stack: [(u8, u8); MAX_PAIRS],
    depth: usize,
    found: &'a mut Found,
}

/// Search every split, once per team 7 candidate (`None` for an even pool).
pub(super) fn search(
    p: &Problem,
    g: &Graph,
    candidates: &[Option<usize>],
    collect_all: bool,
) -> Found {
    let w = &p.weights;
    let prune = [
        w.same_side_pure,
        w.same_side_leaning,
        w.both_both,
        w.bad_record,
    ]
    .iter()
    .all(|&x| x >= 0.0);
    let mut found = Found::default();
    let n = g.n;
    let total: f64 = p.people.iter().map(|x| x.rating).sum();
    for &t7 in candidates {
        // Average team strength: every split of the pool has the same one.
        let (mean, teams, t7_strength) = match t7 {
            None => (total / n as f64, (n / 2) as f64, None),
            Some(f) => {
                let s7 = team7_strength(p, f);
                let teams = ((n - 1) / 2 + 1) as f64;
                (
                    ((total - p.people[f].rating) / 2.0 + s7) / teams,
                    teams,
                    Some(s7),
                )
            }
        };
        let mut d = [[0.0; MAX]; MAX];
        let mut order = [[0u8; MAX]; MAX];
        for i in 0..n {
            for (dj, &s) in d[i].iter_mut().zip(&g.strength[i]).take(n) {
                *dj = edge(s, mean).abs();
            }
            let mut js: Vec<usize> = (0..n).filter(|&j| j != i).collect();
            js.sort_by(|&a, &b| {
                (g.strength[i][a] - mean)
                    .abs()
                    .total_cmp(&(g.strength[i][b] - mean).abs())
            });
            for (k, j) in js.into_iter().enumerate() {
                order[i][k] = j as u8;
            }
        }
        let mut half = [0.0; MAX];
        for i in 0..n {
            let partner_ok = |j: usize| match g.forced[i] {
                Some(f) => f == j,
                None => j != i && g.forced[j].is_none() && !g.apart[i][j],
            };
            half[i] = 0.5
                * (0..n)
                    .filter(|&j| partner_ok(j))
                    .map(|j| g.cost_nc[i][j] + 0.5 * d[i][j] / teams)
                    .fold(f64::INFINITY, f64::min);
        }
        let mut run = Run {
            g,
            pure_w: w.same_side_pure,
            clearly_better: w.clearly_better,
            prune,
            collect_all,
            team7: t7,
            d,
            half,
            order,
            teams,
            stack: [(0, 0); MAX_PAIRS],
            depth: 0,
            found: &mut found,
        };
        let mut mask: u32 = (1u32 << n) - 1;
        let (max, min, sum_d, kept) = match (t7, t7_strength) {
            (Some(f), Some(s7)) => {
                mask &= !(1 << f);
                (
                    s7,
                    s7,
                    edge(s7, mean).abs(),
                    (g.current_team7 == Some(f)) as usize,
                )
            }
            _ => (f64::NEG_INFINITY, f64::INFINITY, 0.0, 0),
        };
        run.rec(mask, max, min, sum_d, 0.0, 0, kept);
    }
    found
}

impl Run<'_> {
    #[allow(clippy::too_many_arguments)]
    fn rec(
        &mut self,
        mask: u32,
        max: f64,
        min: f64,
        sum_d: f64,
        cost: f64,
        clash: u32,
        kept: usize,
    ) {
        let spread = if max >= min { edge(max, min) } else { 0.0 };
        let score_nc = spread + 0.5 * sum_d / self.teams + cost;
        if mask == 0 {
            self.leaf(score_nc, clash, kept);
            return;
        }
        if !self.collect_all && self.cannot_improve(mask, score_nc, clash, kept) {
            return;
        }
        let g = self.g;
        let i = mask.trailing_zeros() as usize;
        let rest = mask & !(1 << i);
        let try_pair = |run: &mut Self, j: usize| {
            let s = g.strength[i][j];
            run.stack[run.depth] = (i as u8, j as u8);
            run.depth += 1;
            run.rec(
                rest & !(1 << j),
                max.max(s),
                min.min(s),
                sum_d + run.d[i][j],
                cost + g.cost_nc[i][j],
                clash + g.pure[i][j] as u32,
                kept + g.kept[i][j] as usize,
            );
            run.depth -= 1;
        };
        if let Some(j) = g.forced[i] {
            try_pair(self, j);
        } else {
            for k in 0..g.n - 1 {
                let j = self.order[i][k] as usize;
                if rest & (1 << j) != 0 && g.forced[j].is_none() && !g.apart[i][j] {
                    try_pair(self, j);
                }
            }
        }
    }

    /// True if no split completing this partial one can matter: it keeps fewer
    /// pairs than already found, or cannot beat any split option selection needs.
    fn cannot_improve(&self, mask: u32, score_nc: f64, clash: u32, kept: usize) -> bool {
        let best_kept = match self.found.best_kept {
            None => return false,
            Some(k) => k,
        };
        let open = self
            .g
            .kept_list
            .iter()
            .filter(|&&(a, b)| mask & (1 << a) != 0 && mask & (1 << b) != 0)
            .count();
        if kept + open < best_kept {
            return true;
        }
        if kept + open > best_kept || !self.prune {
            return false;
        }
        let mut unpaired = 0.0;
        let mut m = mask;
        while m != 0 {
            unpaired += self.half[m.trailing_zeros() as usize];
            m &= m - 1;
        }
        let score_nc = score_nc + unpaired;
        let score = score_nc + self.pure_w * clash as f64;
        // Differences below EPS don't count as better, so pools where many
        // splits tie (e.g. equal ratings) are still pruned.
        let f = &*self.found;
        let can_clean = clash == 0 && f.clean.is_none_or(|c| score + EPS < c.score);
        // A clashing split is only shown if it beats the clean one by `clearly_better`.
        let can_over = f.over.is_none_or(|o| score_nc + EPS < o.score_nc)
            && f.clean
                .is_none_or(|c| score_nc <= c.score - self.clearly_better + EPS);
        let can_all = f.clean.is_none() && f.all.is_none_or(|a| score + EPS < a.score);
        !(can_clean || can_over || can_all)
    }

    fn leaf(&mut self, score_nc: f64, clash: u32, kept: usize) {
        let mut pairs = [(0u8, 0u8); MAX_PAIRS];
        pairs[..self.depth].copy_from_slice(&self.stack[..self.depth]);
        let leaf = Leaf {
            pairs,
            len: self.depth as u8,
            team7: self.team7,
            kept,
            score: score_nc + self.pure_w * clash as f64,
            score_nc,
        };
        let f = &mut *self.found;
        if self.collect_all {
            f.every.push(leaf);
        }
        match f.best_kept {
            Some(k) if kept < k => return,
            Some(k) if kept == k => {}
            _ => {
                *f = Found {
                    best_kept: Some(kept),
                    every: std::mem::take(&mut f.every),
                    ..Found::default()
                };
            }
        }
        if clash == 0 {
            if f.clean.is_none_or(|c| leaf.score < c.score) {
                f.clean = Some(leaf);
            }
        } else {
            if f.over.is_none_or(|o| leaf.score_nc < o.score_nc) {
                f.over = Some(leaf);
            }
            if f.all.is_none_or(|a| leaf.score < a.score) {
                f.all = Some(leaf);
            }
        }
    }
}
