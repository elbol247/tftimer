// Nothing calls this module yet; later tasks of the event page wire it in.
#![allow(dead_code)]

pub mod order;
pub mod playoff;
pub mod standings;
pub mod store;

/// Which side of a play-off tie or bracket slot a team plays on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    A,
    B,
}
