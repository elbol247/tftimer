//! Who actually played attack or defence in a team (as opposed to a player's
//! *preferred* position, `crate::position::Position`).

use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::ToSchema;

/// The rod a player played in a match: attack (front) or defence (back).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PlayPosition {
    Attack,
    Defence,
}

impl PlayPosition {
    pub fn as_str(self) -> &'static str {
        match self {
            PlayPosition::Attack => "attack",
            PlayPosition::Defence => "defence",
        }
    }

    pub fn parse(s: &str) -> Option<PlayPosition> {
        match s {
            "attack" => Some(PlayPosition::Attack),
            "defence" => Some(PlayPosition::Defence),
            _ => None,
        }
    }
}

impl ToSql for PlayPosition {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::from(self.as_str()))
    }
}

impl FromSql for PlayPosition {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        let s = value.as_str()?;
        PlayPosition::parse(s).ok_or_else(|| FromSqlError::Other(format!("unknown position '{s}'").into()))
    }
}

/// One team member in a request: a bare name (`"Alice"`) or a name with the
/// position played (`{"name": "Alice", "position": "attack"}`).
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum TeamEntry {
    Name(String),
    Member {
        name: String,
        #[serde(default)]
        position: Option<PlayPosition>,
    },
}

impl TeamEntry {
    pub fn name(&self) -> &str {
        match self {
            TeamEntry::Name(n) | TeamEntry::Member { name: n, .. } => n,
        }
    }

    pub fn position(&self) -> Option<PlayPosition> {
        match self {
            TeamEntry::Name(_) => None,
            TeamEntry::Member { position, .. } => *position,
        }
    }
}

impl From<&str> for TeamEntry {
    fn from(s: &str) -> Self {
        TeamEntry::Name(s.to_string())
    }
}

/// Positions to store, keyed by [`name_key`] of the player's name.
pub type PositionsByName = HashMap<String, PlayPosition>;
/// Stored positions, keyed by player id (players without one are absent).
pub type PositionsById = HashMap<i64, PlayPosition>;

/// How names are matched to positions: trimmed, case-insensitive.
pub fn name_key(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Split request teams into names and the positions to store. Positions are
/// kept only for a team of exactly two players; a team naming the same
/// position twice is an error (the message is meant for the API caller).
pub fn collect(
    team1: &[TeamEntry],
    team2: &[TeamEntry],
) -> Result<(Vec<String>, Vec<String>, PositionsByName), String> {
    let mut positions = PositionsByName::new();
    for (n, team) in [(1, team1), (2, team2)] {
        if team.len() != 2 {
            continue;
        }
        if let (Some(a), Some(b)) = (team[0].position(), team[1].position())
            && a == b
        {
            let what = if a == PlayPosition::Attack { "attackers" } else { "defenders" };
            return Err(format!("Team {n} has two {what}."));
        }
        for entry in team {
            if let Some(p) = entry.position() {
                positions.insert(name_key(entry.name()), p);
            }
        }
    }
    let names = |t: &[TeamEntry]| t.iter().map(|e| e.name().to_string()).collect();
    Ok((names(team1), names(team2), positions))
}

/// Clients that don't know about positions resend teams as plain names. A
/// side sent without any position that names exactly the players already on
/// that side (`current`) keeps their stored positions instead of losing them.
pub fn keep_unchanged_side(
    names: &[String],
    positions: &mut PositionsByName,
    current: &[crate::models::Player],
    current_positions: &PositionsById,
) {
    if names.is_empty() || names.iter().any(|n| positions.contains_key(&name_key(n))) {
        return;
    }
    let given: std::collections::HashSet<String> = names.iter().map(|n| name_key(n)).collect();
    let now: std::collections::HashSet<String> = current.iter().map(|p| name_key(&p.name)).collect();
    if given != now {
        return;
    }
    for p in current {
        if let Some(pos) = current_positions.get(&p.id) {
            positions.insert(name_key(&p.name), *pos);
        }
    }
}

/// Positions only apply to a team of exactly two: forget them for any other.
pub fn drop_unpaired(team: &[String], positions: &mut PositionsByName) {
    if team.len() != 2 {
        for name in team {
            positions.remove(&name_key(name));
        }
    }
}

/// Stored positions per `key_col` value (session or match id) from a table
/// with `player_id` and `position` columns (`session_players`,
/// `session_lineup`, `match_players`). Keys without any position are absent.
pub fn positions_by(
    conn: &rusqlite::Connection,
    table: &str,
    key_col: &str,
    ids: &[i64],
) -> rusqlite::Result<HashMap<i64, PositionsById>> {
    let mut out: HashMap<i64, PositionsById> = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    // Integer ids and fixed identifiers only, so inlining them is safe.
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let mut stmt = conn.prepare(&format!(
        "SELECT {key_col}, player_id, position FROM {table}
         WHERE {key_col} IN ({list}) AND position IS NOT NULL"
    ))?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, PlayPosition>(2)?)))?;
    for row in rows {
        let (key, player, pos) = row?;
        out.entry(key).or_default().insert(player, pos);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(json: &str) -> Vec<TeamEntry> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn entry_parses_string_and_object() {
        let t = e(r#"["A", {"name":"B","position":"defence"}, {"name":"C"}]"#);
        assert_eq!(t.iter().map(|x| x.name()).collect::<Vec<_>>(), ["A", "B", "C"]);
        assert_eq!(t.iter().map(|x| x.position()).collect::<Vec<_>>(), [None, Some(PlayPosition::Defence), None]);
    }

    #[test]
    fn collect_keeps_positions_of_pairs_only() {
        let (t1, t2, pos) = collect(
            &e(r#"[{"name":"A","position":"attack"},{"name":"B","position":"defence"}]"#),
            &e(r#"[{"name":"C","position":"attack"}]"#),
        )
        .unwrap();
        assert_eq!((t1, t2), (vec!["A".to_string(), "B".into()], vec!["C".to_string()]));
        assert_eq!(pos.len(), 2);
        assert_eq!(pos["a"], PlayPosition::Attack);
        assert_eq!(pos["b"], PlayPosition::Defence);
    }

    #[test]
    fn collect_rejects_two_attackers() {
        let err = collect(
            &e(r#"["A","B"]"#),
            &e(r#"[{"name":"C","position":"attack"},{"name":"D","position":"attack"}]"#),
        )
        .unwrap_err();
        assert_eq!(err, "Team 2 has two attackers.");
        let err = collect(&e(r#"[{"name":"A","position":"defence"},{"name":"B","position":"defence"}]"#), &e(r#"["C"]"#)).unwrap_err();
        assert_eq!(err, "Team 1 has two defenders.");
    }

    #[test]
    fn collect_keys_are_trimmed_lowercase() {
        let (_, _, pos) = collect(&e(r#"[{"name":" Alice ","position":"attack"},"Bob"]"#), &e(r#"["C"]"#)).unwrap();
        assert_eq!(pos.get(&name_key("ALICE")), Some(&PlayPosition::Attack));
        assert_eq!(pos.len(), 1);
    }

    #[test]
    fn unknown_position_value_is_rejected() {
        assert!(serde_json::from_str::<Vec<TeamEntry>>(r#"[{"name":"A","position":"goalie"}]"#).is_err());
        assert_eq!(serde_json::to_string(&PlayPosition::Defence).unwrap(), "\"defence\"");
        assert_eq!(PlayPosition::parse(PlayPosition::Attack.as_str()), Some(PlayPosition::Attack));
    }
}
