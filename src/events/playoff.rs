//! Pure play-off rules: best-of-N ties, seeding and bracket sides.

use super::Side;

/// Games recorded so far as `(a, b)` goals, in order.
type Games = [(i64, i64)];

/// Wins needed to take a best-of-`best_of` tie.
pub fn wins_needed(best_of: u8) -> u8 {
    best_of / 2 + 1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TieState {
    Open { a: u8, b: u8 },
    Decided { winner: Side, a: u8, b: u8 },
}

/// Replays `games` in order and stops counting once a side reaches the
/// needed wins.
pub fn tie_state(games: &Games, best_of: u8) -> TieState {
    let need = wins_needed(best_of);
    let (mut a, mut b) = (0u8, 0u8);
    for &(ga, gb) in games {
        if ga > gb {
            a += 1;
        } else if gb > ga {
            b += 1;
        }
        if a >= need {
            return TieState::Decided {
                winner: Side::A,
                a,
                b,
            };
        }
        if b >= need {
            return TieState::Decided {
                winner: Side::B,
                a,
                b,
            };
        }
    }
    TieState::Open { a, b }
}

/// Validates entering (`game == games.len() + 1`) or editing
/// (`game <= games.len()`) game `game` (1-based) with the result `a:b`.
pub fn check_game(games: &Games, best_of: u8, game: u8, a: i64, b: i64) -> Result<(), String> {
    if a == b {
        return Err("A play-off game needs a winner.".into());
    }
    if game == 0 || game > best_of {
        return Err(format!("Game number must be between 1 and {best_of}."));
    }
    let len = games.len();
    let idx = game as usize - 1;
    if idx > len {
        return Err(format!("Enter game {} first.", len + 1));
    }
    if idx == len {
        if matches!(tie_state(games, best_of), TieState::Decided { .. }) {
            return Err("The tie is already decided.".into());
        }
        return Ok(());
    }
    let mut edited = games.to_vec();
    edited[idx] = (a, b);
    for k in 1..len {
        if matches!(tie_state(&edited[..k], best_of), TieState::Decided { .. }) {
            return Err(format!(
                "This result would end the tie before game {}; delete the tie and enter it again.",
                k + 1
            ));
        }
    }
    Ok(())
}

/// First-round pairings from `ranked` (best first, left teams already
/// excluded). The caller must check that `ranked.len() >= size`.
pub fn seeds(ranked: &[i64], size: u8) -> Vec<(i64, i64)> {
    debug_assert!(
        ranked.len() >= size as usize,
        "caller must check size first"
    );
    match size {
        2 => vec![(ranked[0], ranked[1])],
        4 => vec![(ranked[0], ranked[3]), (ranked[1], ranked[2])],
        _ => {
            debug_assert!(false, "play-off size must be 2 or 4");
            Vec::new()
        }
    }
}

type Sides = (Option<i64>, Option<i64>);

/// Final and third-place sides from the semis, each given as
/// `(winner, loser)`. Side A comes from semi 1, side B from semi 2.
pub fn final_and_third(semi1: Option<(i64, i64)>, semi2: Option<(i64, i64)>) -> (Sides, Sides) {
    (
        (semi1.map(|s| s.0), semi2.map(|s| s.0)),
        (semi1.map(|s| s.1), semi2.map(|s| s.1)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_of_1_3_5_decided_at_right_game() {
        assert_eq!(
            tie_state(&[(5, 3)], 1),
            TieState::Decided {
                winner: Side::A,
                a: 1,
                b: 0
            }
        );
        assert_eq!(
            tie_state(&[(5, 3), (5, 1)], 3),
            TieState::Decided {
                winner: Side::A,
                a: 2,
                b: 0
            }
        );
        assert_eq!(
            tie_state(&[(5, 3), (1, 5), (2, 5)], 3),
            TieState::Decided {
                winner: Side::B,
                a: 1,
                b: 2
            }
        );
        assert_eq!(
            tie_state(&[(5, 3), (1, 5)], 3),
            TieState::Open { a: 1, b: 1 }
        );
        assert_eq!(
            tie_state(&[(5, 3), (5, 1), (1, 5), (5, 0)], 5),
            TieState::Decided {
                winner: Side::A,
                a: 3,
                b: 1
            }
        );
        assert_eq!(
            tie_state(&[(5, 3), (1, 5), (5, 0), (0, 5), (3, 5)], 5),
            TieState::Decided {
                winner: Side::B,
                a: 2,
                b: 3
            }
        );
        assert_eq!(
            tie_state(&[(5, 3), (1, 5), (5, 0), (0, 5)], 5),
            TieState::Open { a: 2, b: 2 }
        );
        assert_eq!(wins_needed(5), 3);
    }

    #[test]
    fn no_draw() {
        assert_eq!(
            check_game(&[], 3, 1, 4, 4).unwrap_err(),
            "A play-off game needs a winner."
        );
    }

    #[test]
    fn no_skipping() {
        assert_eq!(
            check_game(&[], 3, 2, 5, 1).unwrap_err(),
            "Enter game 1 first."
        );
        assert_eq!(
            check_game(&[(5, 1)], 5, 3, 5, 1).unwrap_err(),
            "Enter game 2 first."
        );
        assert!(check_game(&[], 3, 0, 5, 1).is_err());
        assert!(check_game(&[(5, 1), (1, 5)], 3, 4, 5, 1).is_err());
    }

    #[test]
    fn no_game_after_decided() {
        assert_eq!(
            check_game(&[(5, 1), (5, 2)], 3, 3, 5, 1).unwrap_err(),
            "The tie is already decided."
        );
        assert!(check_game(&[(5, 1), (1, 5)], 3, 3, 5, 1).is_ok());
    }

    #[test]
    fn edit_cannot_end_tie_early() {
        let games = [(5, 1), (1, 5), (5, 2)];
        assert_eq!(
            check_game(&games, 3, 2, 5, 0).unwrap_err(),
            "This result would end the tie before game 3; delete the tie and enter it again."
        );
    }

    #[test]
    fn edit_same_winner_allowed() {
        let games = [(5, 1), (1, 5), (5, 2)];
        assert!(check_game(&games, 3, 2, 2, 5).is_ok());
        assert!(check_game(&games, 3, 3, 1, 5).is_ok());
    }

    #[test]
    fn seeding_top4_and_top2() {
        assert_eq!(seeds(&[1, 2, 3, 4, 5], 4), vec![(1, 4), (2, 3)]);
        assert_eq!(seeds(&[1, 2, 3], 2), vec![(1, 2)]);
    }

    #[test]
    fn bracket_fills_per_semi() {
        assert_eq!(
            final_and_third(None, Some((7, 8))),
            ((None, Some(7)), (None, Some(8)))
        );
        assert_eq!(
            final_and_third(Some((1, 2)), Some((3, 4))),
            ((Some(1), Some(3)), (Some(2), Some(4)))
        );
    }
}
