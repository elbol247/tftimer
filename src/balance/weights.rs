//! Balancer weights stored in `balancer_weights`; a missing row means the default.

use super::Weights;
use rusqlite::{params, Connection};
use serde::Deserialize;
use utoipa::ToSchema;

/// Largest accepted weight. The search prunes on the assumption that weights
/// are non-negative, and a huge weight only makes the result silly.
pub const MAX_WEIGHT: f64 = 50.0;

/// Any subset of the weights; omitted ones are left as they are.
#[derive(Clone, Copy, Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WeightsPatch {
    pub same_side_pure: Option<f64>,
    pub same_side_leaning: Option<f64>,
    pub both_both: Option<f64>,
    pub bad_record: Option<f64>,
    pub clearly_better: Option<f64>,
}

impl WeightsPatch {
    fn fields(&self) -> [(&'static str, Option<f64>); 5] {
        [
            ("same_side_pure", self.same_side_pure),
            ("same_side_leaning", self.same_side_leaning),
            ("both_both", self.both_both),
            ("bad_record", self.bad_record),
            ("clearly_better", self.clearly_better),
        ]
    }

    /// Every given value must be finite and within `0..=MAX_WEIGHT`.
    pub fn validate(&self) -> Result<(), String> {
        for (name, v) in self.fields() {
            if let Some(v) = v {
                if !valid(v) {
                    return Err(format!("{name} must be a number from 0 to {MAX_WEIGHT}."));
                }
            }
        }
        Ok(())
    }
}

fn valid(v: f64) -> bool {
    v.is_finite() && (0.0..=MAX_WEIGHT).contains(&v)
}

/// Stored weights; defaults for missing rows and for stored values out of range.
pub fn load(conn: &Connection) -> rusqlite::Result<Weights> {
    let mut w = Weights::default();
    let mut stmt = conn.prepare("SELECT name, value FROM balancer_weights")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?;
    for row in rows {
        let (name, value) = row?;
        if !valid(value) {
            continue;
        }
        match name.as_str() {
            "same_side_pure" => w.same_side_pure = value,
            "same_side_leaning" => w.same_side_leaning = value,
            "both_both" => w.both_both = value,
            "bad_record" => w.bad_record = value,
            "clearly_better" => w.clearly_better = value,
            _ => {}
        }
    }
    Ok(w)
}

/// Store the given weights (the caller validates).
pub fn save(conn: &Connection, patch: &WeightsPatch) -> rusqlite::Result<()> {
    for (name, v) in patch.fields() {
        if let Some(v) = v {
            conn.execute(
                "INSERT INTO balancer_weights (name, value) VALUES (?1, ?2)
                 ON CONFLICT(name) DO UPDATE SET value = excluded.value",
                params![name, v],
            )?;
        }
    }
    Ok(())
}

/// Back to the defaults.
pub fn reset(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM balancer_weights", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_reset_and_range() {
        let (path, conn) = crate::db::open_temp("weights_store");
        assert_eq!(load(&conn).unwrap(), Weights::default());
        let patch = WeightsPatch { bad_record: Some(3.0), ..Default::default() };
        save(&conn, &patch).unwrap();
        let w = load(&conn).unwrap();
        assert_eq!(w.bad_record, 3.0);
        assert_eq!(w.same_side_pure, Weights::default().same_side_pure);
        // a hand-edited out-of-range value falls back to the default
        conn.execute("UPDATE balancer_weights SET value = -4 WHERE name = 'bad_record'", []).unwrap();
        assert_eq!(load(&conn).unwrap(), Weights::default());
        reset(&conn).unwrap();
        assert_eq!(load(&conn).unwrap(), Weights::default());
        assert!(WeightsPatch { both_both: Some(f64::NAN), ..Default::default() }.validate().is_err());
        assert!(WeightsPatch { both_both: Some(50.0), ..Default::default() }.validate().is_ok());
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
