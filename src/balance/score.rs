//! Scoring a split: position cost of a pair, pair records, evenness.
//! All values are in points of win chance (56% -> 62% is 6 points); lower is better.

use super::{PairRecord, PersonRef, Problem, Scored, Weights};
use crate::elo::expected_score;
use crate::position::Position;

/// Position cost of putting `a` and `b` in one pair, and whether it is a
/// same-side clash of two pure players (`attack`+`attack`, `defence`+`defence`).
pub fn pair_cost(a: Position, b: Position, w: &Weights) -> (f64, bool) {
    use Position::*;
    match (a, b) {
        (Attack, Attack) | (Defence, Defence) => (w.same_side_pure, true),
        (BothAttack, BothAttack)
        | (BothDefence, BothDefence)
        | (Attack, BothAttack)
        | (BothAttack, Attack)
        | (Defence, BothDefence)
        | (BothDefence, Defence) => (w.same_side_leaning, false),
        (Both, Both) => (w.both_both, false),
        _ => (0.0, false),
    }
}

/// Points by which the stronger of two teams rated `a` and `b` is favoured.
pub(super) fn edge(a: f64, b: f64) -> f64 {
    100.0 * (expected_score(a, b) - 0.5)
}

/// Evenness of a set of team strengths: the favourite's edge in the most
/// one-sided matchup plus half the mean edge of each team against an average team.
pub fn evenness(strengths: &[f64]) -> f64 {
    let max = strengths.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = strengths.iter().copied().fold(f64::INFINITY, f64::min);
    let n = strengths.len() as f64;
    let mean = strengths.iter().sum::<f64>() / n;
    let spread = strengths.iter().map(|&s| edge(s, mean).abs()).sum::<f64>() / n;
    edge(max, min) + 0.5 * spread
}

/// A record together is clearly bad: at least 4 matches and under 25% wins.
pub(super) fn is_bad_record(r: PairRecord) -> bool {
    let played = r.wins + r.losses;
    played >= 4 && (r.wins as f64) < 0.25 * played as f64
}

/// `bad_record` if `a` and `b` are registered players with a clearly bad record together.
pub(super) fn record_cost(p: &Problem, a: usize, b: usize) -> f64 {
    match (&p.people[a].id, &p.people[b].id) {
        (PersonRef::Player(x), PersonRef::Player(y)) => {
            match p.records.get(&((*x).min(*y), (*x).max(*y))) {
                Some(&r) if is_bad_record(r) => p.weights.bad_record,
                _ => 0.0,
            }
        }
        _ => 0.0,
    }
}

/// Strength of team 7: its fixed member plus the average of everyone else.
pub(super) fn team7_strength(p: &Problem, fixed: usize) -> f64 {
    let n = p.people.len();
    let others = p.people.iter().map(|x| x.rating).sum::<f64>() - p.people[fixed].rating;
    (p.people[fixed].rating + others / (n - 1) as f64) / 2.0
}

/// Full score breakdown of a split.
pub(super) fn score_split(
    p: &Problem,
    pairs: Vec<(usize, usize)>,
    team7: Option<usize>,
    kept_pairs: usize,
) -> Scored {
    let mut strengths: Vec<f64> = pairs
        .iter()
        .map(|&(a, b)| (p.people[a].rating + p.people[b].rating) / 2.0)
        .collect();
    if let Some(f) = team7 {
        strengths.push(team7_strength(p, f));
    }
    let (mut position_cost, mut record, mut same_side_pairs) = (0.0, 0.0, 0);
    for &(a, b) in &pairs {
        let (c, pure) = pair_cost(p.people[a].position, p.people[b].position, &p.weights);
        position_cost += c;
        same_side_pairs += pure as usize;
        record += record_cost(p, a, b);
    }
    Scored {
        evenness: evenness(&strengths),
        pairs,
        team7,
        strengths,
        position_cost,
        record_cost: record,
        same_side_pairs,
        kept_pairs,
    }
}
