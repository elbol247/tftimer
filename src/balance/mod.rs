//! Team balancer: splits the people present into fixed 2-player teams,
//! weighing Elo win chances, position preferences and pairs' records together.
//! Pure: the caller loads ratings, positions and records.

mod score;
mod search;
pub mod weights;

use crate::position::Position;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use utoipa::ToSchema;

pub use score::{is_bad_record, pair_cost};
use search::{Graph, Leaf, MAX};

/// A person in the pool: a registered player or a guest (by name).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PersonRef {
    Player(i64),
    Guest(String),
}

#[derive(Clone, Debug)]
pub struct Person {
    pub id: PersonRef,
    pub name: String,
    pub rating: f64,
    pub position: Position,
}

/// Record of two registered players together.
#[derive(Clone, Copy, Debug)]
pub struct PairRecord {
    pub wins: u32,
    pub losses: u32,
}

/// Balancer weights, in points of win chance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Weights {
    pub same_side_pure: f64,
    pub same_side_leaning: f64,
    pub both_both: f64,
    pub bad_record: f64,
    pub clearly_better: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Weights {
            same_side_pure: 6.0,
            same_side_leaning: 2.0,
            both_both: 0.5,
            bad_record: 1.0,
            clearly_better: 2.0,
        }
    }
}

/// The previous result's pairs, for re-balancing while keeping them.
#[derive(Clone, Debug)]
pub struct Current {
    pub pairs: Vec<(PersonRef, PersonRef)>,
    pub team7: Option<PersonRef>,
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub people: Vec<Person>,
    pub together: Vec<(PersonRef, PersonRef)>,
    pub apart: Vec<(PersonRef, PersonRef)>,
    pub current: Option<Current>,
    /// Key: (smaller player id, larger player id).
    pub records: HashMap<(i64, i64), PairRecord>,
    pub weights: Weights,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OptionKind {
    NoClash,
    BestOverall,
    Ranked,
}

/// A split and its score breakdown.
#[derive(Clone, Debug)]
pub struct Scored {
    /// Indices into `Problem::people`.
    pub pairs: Vec<(usize, usize)>,
    /// Fixed member of team 7 (odd pools).
    pub team7: Option<usize>,
    /// Per team, same order as `pairs`, team 7 last.
    pub strengths: Vec<f64>,
    pub evenness: f64,
    pub position_cost: f64,
    pub record_cost: f64,
    pub same_side_pairs: usize,
    pub kept_pairs: usize,
}

impl Scored {
    /// Total score; lower is better.
    pub fn score(&self) -> f64 {
        self.evenness + self.position_cost + self.record_cost
    }

    /// Score without the cost of same-side clashes.
    pub fn score_no_clash(&self, w: &Weights) -> f64 {
        self.score() - w.same_side_pure * self.same_side_pairs as f64
    }
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub options: Vec<(OptionKind, Scored)>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BalanceError {
    TooFew,
    TooMany,
    /// Name of the person listed twice.
    Duplicate(String),
    Contradiction(String),
    Infeasible(String),
    NoTeam7Candidate,
}

impl fmt::Display for BalanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BalanceError::TooFew => write!(f, "At least 4 people are needed to make teams."),
            BalanceError::TooMany => write!(f, "At most {MAX} people can be balanced at once."),
            BalanceError::Duplicate(name) => write!(f, "{name} is listed more than once."),
            BalanceError::Contradiction(msg) | BalanceError::Infeasible(msg) => write!(f, "{msg}"),
            BalanceError::NoTeam7Candidate => write!(
                f,
                "With an odd number of people someone has to be team 7's fixed member, but nobody who \
                 plays both positions (both, both attack or both defence) is free of a keep-together rule."
            ),
        }
    }
}

impl std::error::Error for BalanceError {}

/// Index of `r` in the pool, or an error naming the unknown person.
fn index_of(index: &HashMap<&PersonRef, usize>, r: &PersonRef) -> Result<usize, BalanceError> {
    index.get(r).copied().ok_or_else(|| {
        let who = match r {
            PersonRef::Player(id) => format!("Player #{id}"),
            PersonRef::Guest(name) => name.clone(),
        };
        BalanceError::Infeasible(format!(
            "{who} is in a keep-together or keep-apart rule but is not present."
        ))
    })
}

/// Propose splits of the pool into pairs (plus team 7 for an odd pool).
pub fn balance(p: &Problem) -> Result<Outcome, BalanceError> {
    let n = p.people.len();
    if n < 4 {
        return Err(BalanceError::TooFew);
    }
    if n > MAX {
        return Err(BalanceError::TooMany);
    }
    let mut index: HashMap<&PersonRef, usize> = HashMap::new();
    for (i, x) in p.people.iter().enumerate() {
        if index.insert(&x.id, i).is_some() {
            return Err(BalanceError::Duplicate(x.name.clone()));
        }
    }
    let name = |i: usize| p.people[i].name.as_str();

    let mut forced: [Option<usize>; MAX] = [None; MAX];
    for (a, b) in &p.together {
        let (a, b) = (index_of(&index, a)?, index_of(&index, b)?);
        if a == b {
            return Err(BalanceError::Contradiction(format!(
                "{} can't be kept together with themselves.",
                name(a)
            )));
        }
        for x in [a, b] {
            if forced[x].is_some() {
                return Err(BalanceError::Contradiction(format!(
                    "{} is in more than one keep-together rule.",
                    name(x)
                )));
            }
        }
        forced[a] = Some(b);
        forced[b] = Some(a);
    }
    let mut apart = [[false; MAX]; MAX];
    for (a, b) in &p.apart {
        let (a, b) = (index_of(&index, a)?, index_of(&index, b)?);
        if a == b {
            return Err(BalanceError::Contradiction(format!(
                "{} can't be kept apart from themselves.",
                name(a)
            )));
        }
        if forced[a] == Some(b) {
            return Err(BalanceError::Contradiction(format!(
                "{} and {} are both kept together and kept apart.",
                name(a),
                name(b)
            )));
        }
        apart[a][b] = true;
        apart[b][a] = true;
    }

    // Current pairs still valid: both present, not contradicted by a
    // keep-apart or keep-together rule.
    let mut kept_list = Vec::new();
    let mut current_team7 = None;
    if let Some(cur) = &p.current {
        for (a, b) in &cur.pairs {
            if let (Some(&a), Some(&b)) = (index.get(a), index.get(b)) {
                let pair = (a.min(b), a.max(b));
                let together_ok =
                    forced[a].is_none_or(|x| x == b) && forced[b].is_none_or(|x| x == a);
                // first wins: a person can be in at most one kept pair
                let free = !kept_list.iter().any(|&(x, y)| x == a || y == a || x == b || y == b);
                if a != b && !apart[a][b] && together_ok && free {
                    kept_list.push(pair);
                }
            }
        }
        current_team7 = cur.team7.as_ref().and_then(|r| index.get(r).copied());
    }

    let candidates: Vec<Option<usize>> = if n.is_multiple_of(2) {
        vec![None]
    } else {
        let c: Vec<Option<usize>> = (0..n)
            .filter(|&i| {
                matches!(
                    p.people[i].position,
                    Position::Both | Position::BothAttack | Position::BothDefence
                ) && forced[i].is_none()
            })
            .map(Some)
            .collect();
        if c.is_empty() {
            return Err(BalanceError::NoTeam7Candidate);
        }
        c
    };

    let graph = Graph::new(p, forced, apart, kept_list, current_team7);
    let found = search::search(p, &graph, &candidates, n == 4);
    let Some(best_kept) = found.best_kept else {
        return Err(BalanceError::Infeasible(
            "The keep-together and keep-apart rules leave no way to split everyone into pairs."
                .into(),
        ));
    };
    let scored = |l: &Leaf| score::score_split(p, l.pairs(), l.team7, l.kept);

    let mut notes = Vec::new();
    let options = if n == 4 {
        let mut all: Vec<Scored> = found
            .every
            .iter()
            .filter(|l| l.kept == best_kept)
            .map(scored)
            .collect();
        all.sort_by(|a, b| a.score().total_cmp(&b.score()));
        all.into_iter().map(|s| (OptionKind::Ranked, s)).collect()
    } else if let Some(clean) = &found.clean {
        let clean = scored(clean);
        let mut options = Vec::new();
        if let Some(over) = &found.over {
            let over = scored(over);
            if clean.score_no_clash(&p.weights) - over.score_no_clash(&p.weights)
                >= p.weights.clearly_better
            {
                options.push((OptionKind::BestOverall, over));
            }
        }
        options.insert(0, (OptionKind::NoClash, clean));
        options
    } else {
        let all = found
            .all
            .as_ref()
            .expect("a split was found, and none is clash-free");
        notes.push(
            "Every possible split pairs two players of the same side (two pure attackers or two pure \
             defenders); this is the best one overall."
                .to_string(),
        );
        vec![(OptionKind::BestOverall, scored(all))]
    };
    Ok(Outcome { options, notes })
}

/// Up to 3 people who suit team 7 best as its borrowed partner: closest to
/// making team 7 an average team, skipping same-side clashes with the fixed member.
pub fn borrow_suggestions(p: &Problem, s: &Scored) -> Vec<usize> {
    let Some(f) = s.team7 else { return Vec::new() };
    let mean = s.strengths.iter().sum::<f64>() / s.strengths.len() as f64;
    let fixed = &p.people[f];
    let mut others: Vec<usize> = (0..p.people.len())
        .filter(|&i| i != f && !pair_cost(fixed.position, p.people[i].position, &p.weights).1)
        .collect();
    let dist = |i: usize| ((fixed.rating + p.people[i].rating) / 2.0 - mean).abs();
    others.sort_by(|&a, &b| dist(a).total_cmp(&dist(b)));
    others.truncate(3);
    others
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::position::Position;
    use std::collections::HashMap;
    use std::time::Instant;

    const A: Position = Position::Attack;
    const D: Position = Position::Defence;
    const B: Position = Position::Both;
    const BA: Position = Position::BothAttack;
    const BD: Position = Position::BothDefence;

    fn person(id: i64, rating: f64, pos: Position) -> Person {
        Person {
            id: PersonRef::Player(id),
            name: format!("P{id}"),
            rating,
            position: pos,
        }
    }

    fn problem(people: Vec<Person>) -> Problem {
        Problem {
            people,
            together: vec![],
            apart: vec![],
            current: None,
            records: HashMap::new(),
            weights: Weights::default(),
        }
    }

    fn pr(id: i64) -> PersonRef {
        PersonRef::Player(id)
    }

    fn has_pair(s: &Scored, a: usize, b: usize) -> bool {
        s.pairs
            .iter()
            .any(|&(x, y)| (x, y) == (a, b) || (x, y) == (b, a))
    }

    /// Pairs as sorted (id, id) tuples, sorted, for comparing splits across pools.
    fn id_pairs(p: &Problem, s: &Scored) -> Vec<(i64, i64)> {
        let id = |i: usize| match p.people[i].id {
            PersonRef::Player(x) => x,
            PersonRef::Guest(_) => panic!("players only"),
        };
        let mut v: Vec<(i64, i64)> = s
            .pairs
            .iter()
            .map(|&(a, b)| (id(a).min(id(b)), id(a).max(id(b))))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn four_players_give_three_ranked_splits() {
        let p = problem(vec![
            person(1, 1300.0, A),
            person(2, 1250.0, D),
            person(3, 1150.0, A),
            person(4, 1100.0, D),
        ]);
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 3);
        assert!(out.options.iter().all(|(k, _)| *k == OptionKind::Ranked));
        let scores: Vec<f64> = out.options.iter().map(|(_, s)| s.score()).collect();
        assert!(scores.windows(2).all(|w| w[0] <= w[1]), "{scores:?}");
        // 1300+1100 vs 1250+1150: both 1200, attack+defence each.
        let best = &out.options[0].1;
        assert!(has_pair(best, 0, 3) && has_pair(best, 1, 2));
        assert!(best.evenness.abs() < 1e-9);
        // every split appears once
        let mut seen: Vec<Vec<(i64, i64)>> =
            out.options.iter().map(|(_, s)| id_pairs(&p, s)).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn pair_cost_table() {
        let w = Weights::default();
        let all = [A, D, B, BA, BD];
        let expected = |a: Position, b: Position| -> (f64, bool) {
            use Position::*;
            match (a, b) {
                (Attack, Attack) | (Defence, Defence) => (6.0, true),
                (BothAttack, BothAttack)
                | (BothDefence, BothDefence)
                | (Attack, BothAttack)
                | (BothAttack, Attack)
                | (Defence, BothDefence)
                | (BothDefence, Defence) => (2.0, false),
                (Both, Both) => (0.5, false),
                _ => (0.0, false),
            }
        };
        for a in all {
            for b in all {
                assert_eq!(pair_cost(a, b, &w), expected(a, b), "{a:?}+{b:?}");
                assert_eq!(
                    pair_cost(a, b, &w),
                    pair_cost(b, a, &w),
                    "symmetry {a:?}+{b:?}"
                );
            }
        }
        // weights are honoured, not hard-coded
        let w2 = Weights {
            same_side_pure: 9.0,
            same_side_leaning: 3.0,
            both_both: 1.5,
            ..w
        };
        assert_eq!(pair_cost(D, D, &w2), (9.0, true));
        assert_eq!(pair_cost(A, BA, &w2), (3.0, false));
        assert_eq!(pair_cost(B, B, &w2), (1.5, false));
    }

    #[test]
    fn evenness_of_equal_teams_is_zero() {
        assert!(score::evenness(&[1200.0, 1200.0, 1200.0, 1200.0]).abs() < 1e-12);
        assert!(score::evenness(&[1250.0, 1250.0]).abs() < 1e-12);
        // most one-sided 1300 v 1100: 100*(E-0.5) plus half the mean spread
        let e = crate::elo::expected_score(1300.0, 1100.0);
        let half = crate::elo::expected_score(1300.0, 1200.0);
        let want = 100.0 * (e - 0.5) + 0.5 * 100.0 * (half - 0.5);
        assert!((score::evenness(&[1300.0, 1100.0]) - want).abs() < 1e-9);
    }

    #[test]
    fn together_is_always_honoured() {
        // The two strongest are pure attackers: pairing them is both uneven and a clash.
        let mut p = problem(vec![
            person(1, 1400.0, A),
            person(2, 1380.0, A),
            person(3, 1100.0, D),
            person(4, 1120.0, D),
            person(5, 1200.0, B),
            person(6, 1210.0, B),
        ]);
        p.together = vec![(pr(1), pr(2))];
        let out = balance(&p).unwrap();
        assert!(!out.options.is_empty());
        for (_, s) in &out.options {
            assert!(has_pair(s, 0, 1), "together pair missing");
            assert!(s.same_side_pairs >= 1, "clash not flagged");
        }
    }

    #[test]
    fn apart_is_never_broken() {
        let mut p = problem(vec![
            person(1, 1300.0, A),
            person(2, 1250.0, D),
            person(3, 1150.0, A),
            person(4, 1100.0, D),
        ]);
        p.apart = vec![(pr(1), pr(4))];
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 2);
        assert!(out.options.iter().all(|(_, s)| !has_pair(s, 0, 3)));

        // bigger pool, the natural best pair forbidden
        let mut p = problem(vec![
            person(1, 1400.0, A),
            person(2, 1000.0, D),
            person(3, 1200.0, A),
            person(4, 1200.0, D),
            person(5, 1250.0, A),
            person(6, 1150.0, D),
        ]);
        assert!(has_pair(&balance(&p).unwrap().options[0].1, 0, 1));
        p.apart = vec![(pr(2), pr(1))];
        let out = balance(&p).unwrap();
        assert!(out.options.iter().all(|(_, s)| !has_pair(s, 0, 1)));
    }

    #[test]
    fn avoids_two_pure_defenders_when_cheap() {
        // Pairing the two defenders (and the two attackers) is a bit more even,
        // but not by `clearly_better`.
        let mut p = problem(vec![
            person(1, 1210.0, D),
            person(2, 1190.0, D),
            person(3, 1205.0, A),
            person(4, 1195.0, A),
            person(5, 1202.0, BA),
            person(6, 1198.0, BD),
        ]);
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 1);
        assert_eq!(out.options[0].0, OptionKind::NoClash);
        assert_eq!(out.options[0].1.same_side_pairs, 0);
        assert!(!has_pair(&out.options[0].1, 0, 1));
        // the clashing split really was the more even one
        p.weights.clearly_better = 0.0;
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 2);
        assert_eq!(out.options[1].0, OptionKind::BestOverall);
        assert!(out.options[1].1.same_side_pairs > 0);
    }

    #[test]
    fn shows_clashing_split_only_when_clearly_better() {
        let mut p = problem(vec![
            person(1, 1225.0, D),
            person(2, 1175.0, D),
            person(3, 1205.0, A),
            person(4, 1195.0, A),
            person(5, 1202.0, BA),
            person(6, 1198.0, BD),
        ]);
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 2, "{:?}", out.options);
        assert_eq!(out.options[0].0, OptionKind::NoClash);
        assert_eq!(out.options[0].1.same_side_pairs, 0);
        assert_eq!(out.options[1].0, OptionKind::BestOverall);
        assert!(out.options[1].1.same_side_pairs > 0);
        let w = p.weights;
        let gap = out.options[0].1.score_no_clash(&w) - out.options[1].1.score_no_clash(&w);
        assert!((2.0..5.0).contains(&gap), "gap {gap}");

        p.weights.clearly_better = 5.0;
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 1);
        assert_eq!(out.options[0].0, OptionKind::NoClash);
    }

    #[test]
    fn all_splits_clash_returns_single_option_with_note() {
        let p = problem(vec![
            person(1, 1200.0, D),
            person(2, 1210.0, D),
            person(3, 1190.0, D),
            person(4, 1250.0, D),
            person(5, 1150.0, D),
            person(6, 1230.0, D),
            person(7, 1170.0, B),
            person(8, 1200.0, B),
        ]);
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 1);
        assert_eq!(out.options[0].0, OptionKind::BestOverall);
        assert_eq!(out.options[0].1.same_side_pairs, 2);
        assert_eq!(out.notes.len(), 1);
    }

    #[test]
    fn odd_pool_gets_flexible_team7() {
        let p = problem(vec![
            person(1, 1400.0, A),
            person(2, 1200.0, D),
            person(3, 1150.0, A),
            person(4, 1250.0, BA),
            person(5, 1100.0, BD),
        ]);
        let out = balance(&p).unwrap();
        assert!(!out.options.is_empty());
        for (_, s) in &out.options {
            let t7 = s.team7.expect("team 7");
            assert!(matches!(p.people[t7].position, BA | BD | B));
            assert_eq!(s.pairs.len(), 2);
            assert_eq!(s.strengths.len(), 3);
            let others: f64 = (0..5)
                .filter(|&i| i != t7)
                .map(|i| p.people[i].rating)
                .sum::<f64>()
                / 4.0;
            assert!((s.strengths[2] - (p.people[t7].rating + others) / 2.0).abs() < 1e-9);
            let mut used: Vec<usize> = s
                .pairs
                .iter()
                .flat_map(|&(a, b)| [a, b])
                .chain([t7])
                .collect();
            used.sort();
            assert_eq!(used, vec![0, 1, 2, 3, 4]);

            let sug = borrow_suggestions(&p, s);
            assert_eq!(sug.len(), 3);
            assert!(!sug.contains(&t7));
            let mean = s.strengths.iter().sum::<f64>() / 3.0;
            let dist = |i: usize| ((p.people[t7].rating + p.people[i].rating) / 2.0 - mean).abs();
            assert!(sug.windows(2).all(|w| dist(w[0]) <= dist(w[1])));
            let rest: Vec<usize> = (0..5).filter(|i| *i != t7 && !sug.contains(i)).collect();
            assert!(rest.iter().all(|&r| dist(r) >= dist(sug[2])));
        }
    }

    #[test]
    fn odd_pool_without_free_flexible_player_errors() {
        let mut p = problem(vec![
            person(1, 1200.0, A),
            person(2, 1200.0, D),
            person(3, 1200.0, A),
            person(4, 1200.0, D),
            person(5, 1200.0, B),
        ]);
        assert!(balance(&p).is_ok());
        p.together = vec![(pr(5), pr(1))];
        assert_eq!(balance(&p).unwrap_err(), BalanceError::NoTeam7Candidate);
    }

    #[test]
    fn bad_record_breaks_a_tie() {
        let mut p = problem(vec![
            person(1, 1200.0, A),
            person(2, 1200.0, D),
            person(3, 1200.0, A),
            person(4, 1200.0, D),
            person(5, 1200.0, A),
            person(6, 1200.0, D),
        ]);
        let first = balance(&p).unwrap();
        assert!(
            has_pair(&first.options[0].1, 0, 1),
            "test assumes 1-2 wins the tie by default"
        );
        p.records.insert((1, 2), PairRecord { wins: 1, losses: 6 });
        let out = balance(&p).unwrap();
        assert_eq!(out.options.len(), 1);
        let s = &out.options[0].1;
        assert!(!has_pair(s, 0, 1));
        assert_eq!(s.record_cost, 0.0);
        // a record that is not clearly bad (or too short) changes nothing
        p.records.insert((1, 2), PairRecord { wins: 1, losses: 2 });
        assert!(has_pair(&balance(&p).unwrap().options[0].1, 0, 1));
        p.records.insert((1, 2), PairRecord { wins: 2, losses: 6 });
        assert!(has_pair(&balance(&p).unwrap().options[0].1, 0, 1));
    }

    fn twelve() -> Vec<Person> {
        let ratings = [
            1320.0, 1290.0, 1260.0, 1240.0, 1220.0, 1205.0, 1195.0, 1180.0, 1160.0, 1140.0, 1110.0,
            1080.0,
        ];
        ratings
            .iter()
            .enumerate()
            .map(|(i, &r)| person(i as i64 + 1, r, if i % 2 == 0 { A } else { D }))
            .collect()
    }

    #[test]
    fn keeps_unaffected_current_pairs_after_a_swap() {
        let before = problem(twelve());
        let first = balance(&before).unwrap();
        let prev = &first.options[0].1;
        let prev_pairs: Vec<(PersonRef, PersonRef)> = prev
            .pairs
            .iter()
            .map(|&(a, b)| (before.people[a].id.clone(), before.people[b].id.clone()))
            .collect();

        // player 12 leaves, a much stronger attacker (13) arrives
        let mut people = twelve();
        let gone = people.iter().position(|x| x.id == pr(12)).unwrap();
        let partner_of_gone = prev
            .pairs
            .iter()
            .find_map(|&(a, b)| {
                if a == gone {
                    Some(b)
                } else if b == gone {
                    Some(a)
                } else {
                    None
                }
            })
            .unwrap();
        let partner_id = before.people[partner_of_gone].id.clone();
        people[gone] = person(
            13,
            1500.0,
            if people[partner_of_gone].position == A {
                D
            } else {
                A
            },
        );
        let mut p = problem(people);

        let fresh = balance(&p).unwrap();
        p.current = Some(Current {
            pairs: prev_pairs.clone(),
            team7: None,
        });
        let out = balance(&p).unwrap();
        let kept = &out.options[0].1;
        assert_eq!(kept.kept_pairs, 5);
        let now = id_pairs(&p, kept);
        for (a, b) in &prev_pairs {
            if *a == pr(12) || *b == pr(12) {
                continue;
            }
            let (PersonRef::Player(a), PersonRef::Player(b)) = (a, b) else {
                unreachable!()
            };
            assert!(
                now.contains(&((*a).min(*b), (*a).max(*b))),
                "pair {a}-{b} not kept"
            );
        }
        assert!(now.iter().any(|&(a, b)| (a == 13 || b == 13)
            && (PersonRef::Player(a) == partner_id || PersonRef::Player(b) == partner_id)));
        // keeping pairs wins even though a reshuffle would be more even
        assert!(fresh.options[0].1.score() < kept.score() - 1.0);
    }

    #[test]
    fn overlapping_current_pairs_keep_only_the_first_disjoint_ones() {
        let mut p = problem(vec![
            person(1, 1300.0, A),
            person(2, 1100.0, D),
            person(3, 1250.0, A),
            person(4, 1150.0, D),
            person(5, 1210.0, A),
            person(6, 1190.0, D),
        ]);
        // 1-2 wins; 1-3 and 2-3 overlap it; 4-5 is disjoint and stays
        p.current = Some(Current {
            pairs: vec![(pr(1), pr(2)), (pr(1), pr(3)), (pr(2), pr(3)), (pr(4), pr(5))],
            team7: None,
        });
        let out = balance(&p).unwrap();
        for (_, s) in &out.options {
            assert_eq!(s.kept_pairs, 2);
            assert!(has_pair(s, 0, 1));
            assert!(has_pair(s, 3, 4));
        }
    }

    #[test]
    fn stale_current_pairs_are_ignored() {
        let mut p = problem(vec![
            person(1, 1300.0, A),
            person(2, 1100.0, D),
            person(3, 1250.0, A),
            person(4, 1150.0, D),
            person(5, 1210.0, A),
            person(6, 1190.0, D),
        ]);
        let fresh = balance(&p).unwrap();
        assert!(
            !has_pair(&fresh.options[0].1, 0, 3),
            "test needs 1-4 to be a non-natural pair"
        );
        p.apart = vec![(pr(3), pr(2))];
        p.current = Some(Current {
            pairs: vec![(pr(1), pr(4)), (pr(2), pr(3)), (pr(5), pr(99))],
            team7: Some(pr(98)),
        });
        let out = balance(&p).unwrap();
        for (_, s) in &out.options {
            assert_eq!(s.kept_pairs, 1);
            assert!(has_pair(s, 0, 3));
            assert!(!has_pair(s, 1, 2));
        }
    }

    #[test]
    fn validation_errors() {
        let four = || {
            vec![
                person(1, 1200.0, A),
                person(2, 1200.0, D),
                person(3, 1200.0, A),
                person(4, 1200.0, D),
            ]
        };
        assert_eq!(
            balance(&problem(four()[..3].to_vec())).unwrap_err(),
            BalanceError::TooFew
        );
        let many: Vec<Person> = (1..=18).map(|i| person(i, 1200.0, B)).collect();
        assert_eq!(balance(&problem(many)).unwrap_err(), BalanceError::TooMany);

        let mut dup = four();
        dup.push(person(2, 1100.0, B));
        assert!(
            matches!(balance(&problem(dup)).unwrap_err(), BalanceError::Duplicate(n) if n == "P2")
        );

        let mut p = problem(four());
        p.together = vec![(pr(1), pr(2))];
        p.apart = vec![(pr(2), pr(1))];
        assert!(matches!(
            balance(&p).unwrap_err(),
            BalanceError::Contradiction(_)
        ));

        let mut p = problem(four());
        p.together = vec![(pr(1), pr(2)), (pr(3), pr(1))];
        assert!(matches!(
            balance(&p).unwrap_err(),
            BalanceError::Contradiction(_)
        ));

        let mut p = problem(four());
        p.apart = vec![(pr(1), pr(2)), (pr(1), pr(3)), (pr(1), pr(4))];
        assert!(matches!(
            balance(&p).unwrap_err(),
            BalanceError::Infeasible(_)
        ));

        let mut p = problem(four());
        p.together = vec![(pr(1), pr(7))];
        assert!(matches!(
            balance(&p).unwrap_err(),
            BalanceError::Infeasible(_)
        ));

        // every error has a user-facing message
        for e in [
            BalanceError::TooFew,
            BalanceError::TooMany,
            BalanceError::Duplicate("Fedo".into()),
            BalanceError::NoTeam7Candidate,
        ] {
            assert!(!e.to_string().is_empty());
        }
        assert!(
            BalanceError::Duplicate("Fedo".into())
                .to_string()
                .contains("Fedo")
        );
    }

    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Every split of the pool, by brute force: all perfect matchings of the
    /// people other than `t7`, honouring together/apart.
    fn all_matchings(p: &Problem, t7: Option<usize>) -> Vec<Vec<(usize, usize)>> {
        let idx = |r: &PersonRef| p.people.iter().position(|x| &x.id == r).unwrap();
        let rule = |rules: &[(PersonRef, PersonRef)], a: usize, b: usize| {
            rules
                .iter()
                .any(|(x, y)| (idx(x), idx(y)) == (a, b) || (idx(x), idx(y)) == (b, a))
        };
        fn go(left: &[usize], acc: &mut Vec<(usize, usize)>, out: &mut Vec<Vec<(usize, usize)>>) {
            let Some((&i, rest)) = left.split_first() else {
                out.push(acc.clone());
                return;
            };
            for k in 0..rest.len() {
                let mut r = rest.to_vec();
                let j = r.remove(k);
                acc.push((i, j));
                go(&r, acc, out);
                acc.pop();
            }
        }
        let left: Vec<usize> = (0..p.people.len()).filter(|&i| Some(i) != t7).collect();
        let mut out = Vec::new();
        go(&left, &mut Vec::new(), &mut out);
        out.retain(|m| {
            m.iter().all(|&(a, b)| !rule(&p.apart, a, b))
                && p.together.iter().all(|(x, y)| {
                    m.iter()
                        .any(|&(a, b)| (a, b) == (idx(x), idx(y)) || (b, a) == (idx(x), idx(y)))
                })
        });
        out
    }

    /// Option selection exactly as specified, over brute-force candidates.
    fn reference(p: &Problem) -> Option<(Vec<(OptionKind, f64)>, usize)> {
        let n = p.people.len();
        let idx = |r: &PersonRef| p.people.iter().position(|x| &x.id == r);
        let locked = |i: usize| {
            p.together
                .iter()
                .any(|(x, y)| idx(x) == Some(i) || idx(y) == Some(i))
        };
        let t7s: Vec<Option<usize>> = if n.is_multiple_of(2) {
            vec![None]
        } else {
            (0..n)
                .filter(|&i| matches!(p.people[i].position, B | BA | BD) && !locked(i))
                .map(Some)
                .collect()
        };
        // Valid current pairs, first wins: a person is in at most one kept pair.
        let mut kept_list: Vec<(usize, usize)> = Vec::new();
        if let Some(cur) = &p.current {
            for (x, y) in &cur.pairs {
                let (Some(a), Some(b)) = (idx(x), idx(y)) else {
                    continue;
                };
                let rule = |l: &[(PersonRef, PersonRef)]| {
                    l.iter().any(|(u, v)| {
                        (idx(u), idx(v)) == (Some(a), Some(b))
                            || (idx(u), idx(v)) == (Some(b), Some(a))
                    })
                };
                let together_ok = p.together.iter().all(|(u, v)| {
                    let (u, v) = (idx(u), idx(v));
                    let touches = u == Some(a) || u == Some(b) || v == Some(a) || v == Some(b);
                    !touches || (u, v) == (Some(a), Some(b)) || (u, v) == (Some(b), Some(a))
                });
                let free = kept_list.iter().all(|&(c, d)| c != a && d != a && c != b && d != b);
                if a != b && !rule(&p.apart) && together_ok && free {
                    kept_list.push((a.min(b), a.max(b)));
                }
            }
        }
        let mut cands = Vec::new();
        for t7 in t7s {
            for m in all_matchings(p, t7) {
                let mut kept = 0;
                if let Some(cur) = &p.current {
                    kept += kept_list
                        .iter()
                        .filter(|&&key| m.iter().any(|&(c, d)| (c.min(d), c.max(d)) == key))
                        .count();
                    if t7.is_some() && cur.team7.as_ref().and_then(idx) == t7 {
                        kept += 1;
                    }
                }
                cands.push(score::score_split(p, m, t7, kept));
            }
        }
        let best_kept = cands.iter().map(|s| s.kept_pairs).max()?;
        cands.retain(|s| s.kept_pairs == best_kept);
        let w = p.weights;
        let min_by = |it: Vec<&Scored>, f: &dyn Fn(&Scored) -> f64| {
            it.into_iter()
                .map(f)
                .fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x))))
        };
        let opts = if n == 4 {
            let mut v: Vec<f64> = cands.iter().map(|s| s.score()).collect();
            v.sort_by(f64::total_cmp);
            v.into_iter().map(|x| (OptionKind::Ranked, x)).collect()
        } else if let Some(clean) = min_by(
            cands.iter().filter(|s| s.same_side_pairs == 0).collect(),
            &|s| s.score(),
        ) {
            let mut v = vec![(OptionKind::NoClash, clean)];
            let over = min_by(
                cands.iter().filter(|s| s.same_side_pairs > 0).collect(),
                &|s| s.score_no_clash(&w),
            );
            if let Some(over) = over.filter(|o| clean - o >= w.clearly_better) {
                v.push((OptionKind::BestOverall, over));
            }
            v
        } else {
            vec![(
                OptionKind::BestOverall,
                min_by(cands.iter().collect(), &|s| s.score())?,
            )]
        };
        Some((opts, best_kept))
    }

    #[test]
    fn pruned_search_matches_brute_force() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let all = [A, D, B, BA, BD];
        let mut checked = 0;
        for _ in 0..400 {
            let n = 4 + rng.below(7) as i64; // 4..=10
            let people: Vec<Person> = (1..=n)
                .map(|i| {
                    person(
                        i,
                        1000.0 + rng.below(400) as f64,
                        all[rng.below(5) as usize],
                    )
                })
                .collect();
            let mut p = problem(people);
            let rand_pair = |rng: &mut Rng| {
                let a = 1 + rng.below(n as u64) as i64;
                let b = 1 + (a + rng.below(n as u64 - 1) as i64) % n;
                (pr(a), pr(b))
            };
            for _ in 0..rng.below(2) {
                p.together.push(rand_pair(&mut rng));
            }
            for _ in 0..rng.below(3) {
                p.apart.push(rand_pair(&mut rng));
            }
            for a in 1..=n {
                for b in a + 1..=n {
                    if rng.below(4) == 0 {
                        p.records.insert(
                            (a, b),
                            PairRecord {
                                wins: rng.below(4) as u32,
                                losses: rng.below(8) as u32,
                            },
                        );
                    }
                }
            }
            if rng.below(2) == 0 {
                let pairs = (0..rng.below(5)).map(|_| rand_pair(&mut rng)).collect();
                p.current = Some(Current {
                    pairs,
                    team7: Some(pr(1 + rng.below(n as u64 + 1) as i64)),
                });
            }
            p.weights.clearly_better = rng.below(7) as f64;
            p.weights.same_side_pure = [6.0, 1.0, 0.0][rng.below(3) as usize];

            match (balance(&p), reference(&p)) {
                (Err(BalanceError::Contradiction(_)), _) => continue,
                (Err(BalanceError::NoTeam7Candidate), r) => assert!(r.is_none(), "{p:?}"),
                (Err(BalanceError::Infeasible(_)), r) => assert!(r.is_none(), "{p:?}"),
                (Err(e), _) => panic!("unexpected {e:?}"),
                (Ok(out), None) => panic!("found a split the reference didn't: {out:?}"),
                (Ok(out), Some((want, kept))) => {
                    let w = p.weights;
                    let got: Vec<(OptionKind, f64)> = out
                        .options
                        .iter()
                        .map(|(k, s)| {
                            (
                                *k,
                                if *k == OptionKind::BestOverall && out.options.len() == 2 {
                                    s.score_no_clash(&w)
                                } else {
                                    s.score()
                                },
                            )
                        })
                        .collect();
                    assert_eq!(got.len(), want.len(), "{p:?}\n{got:?}\n{want:?}");
                    for ((gk, gs), (wk, ws)) in got.iter().zip(&want) {
                        assert_eq!(gk, wk, "{p:?}");
                        assert!((gs - ws).abs() < 1e-6, "{p:?}\n{got:?}\n{want:?}");
                    }
                    assert!(out.options.iter().all(|(_, s)| s.kept_pairs == kept));
                    checked += 1;
                }
            }
        }
        assert!(checked > 250, "only {checked} pools checked");
    }

    /// Deterministic pseudo-random pool.
    fn pool(n: usize, flexible_only: bool) -> Vec<Person> {
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        let all = [A, D, B, BA, BD];
        let flex = [B, BA, BD];
        (0..n)
            .map(|i| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let rating = 1000.0 + (x % 400) as f64;
                let pos = if flexible_only {
                    flex[(x >> 20) as usize % 3]
                } else {
                    all[(x >> 20) as usize % 5]
                };
                person(i as i64 + 1, rating, pos)
            })
            .collect()
    }

    #[test]
    #[ignore]
    fn sixteen_players_within_budget() {
        let p = problem(pool(16, false));
        let t = Instant::now();
        let out = balance(&p).unwrap();
        let took = t.elapsed();
        eprintln!("16 players: {took:?}");
        assert!(!out.options.is_empty());
        assert!(took.as_secs_f64() < 2.0, "{took:?}");
    }

    #[test]
    #[ignore]
    fn all_pairs_current_within_budget() {
        // every player flexible, every possible pair "current": pruning must still fire
        let people = pool(17, true);
        let mut pairs = Vec::new();
        for i in 1..=17i64 {
            for j in i + 1..=17 {
                pairs.push((pr(i), pr(j)));
            }
        }
        let mut p = problem(people);
        p.current = Some(Current { pairs, team7: None });
        let t = Instant::now();
        let out = balance(&p).unwrap();
        let took = t.elapsed();
        eprintln!("17 players, all-pairs current: {took:?}");
        assert!(!out.options.is_empty());
        assert!(took.as_secs_f64() < 2.0, "{took:?}");
    }

    #[test]
    #[ignore]
    fn seventeen_players_with_team7_within_budget() {
        // every player flexible: every one is a team 7 candidate (the worst case)
        let p = problem(pool(17, true));
        let t = Instant::now();
        let out = balance(&p).unwrap();
        let took = t.elapsed();
        eprintln!("17 players: {took:?}");
        assert!(out.options[0].1.team7.is_some());
        assert!(took.as_secs_f64() < 2.0, "{took:?}");
    }
}
