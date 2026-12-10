//! A player's preferred table-football position.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    Attack,
    Defence,
    Both,
    BothAttack,
    BothDefence,
}

impl Position {
    pub fn as_str(self) -> &'static str {
        match self {
            Position::Attack => "attack",
            Position::Defence => "defence",
            Position::Both => "both",
            Position::BothAttack => "both_attack",
            Position::BothDefence => "both_defence",
        }
    }

    pub fn parse(s: &str) -> Option<Position> {
        Some(match s {
            "attack" => Position::Attack,
            "defence" => Position::Defence,
            "both" => Position::Both,
            "both_attack" => Position::BothAttack,
            "both_defence" => Position::BothDefence,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Position;

    #[test]
    fn parse_round_trips_every_value() {
        for p in [Position::Attack, Position::Defence, Position::Both, Position::BothAttack, Position::BothDefence] {
            assert_eq!(Position::parse(p.as_str()), Some(p));
            assert_eq!(serde_json::to_string(&p).unwrap(), format!("\"{}\"", p.as_str()));
        }
        assert_eq!(Position::parse("goalie"), None);
    }
}
