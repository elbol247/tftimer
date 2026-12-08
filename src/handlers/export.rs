//! Match export (CSV or JSON), for backups and analysis elsewhere.

use super::*;
use std::collections::HashMap;

#[derive(Debug, Serialize, ToSchema)]
pub struct ExportedMatch {
    pub match_id: i64,
    pub session_id: i64,
    /// Session start, `YYYY-MM-DD HH:MM:SS` (local time).
    pub started_at: String,
    pub tournament: Option<String>,
    pub team1: Vec<String>,
    pub team2: Vec<String>,
    pub team1_score: Option<i64>,
    pub team2_score: Option<i64>,
    /// 1 or 2; `null` is a draw.
    pub winner: Option<i64>,
    /// Name of the API key that entered the match (older matches: `null`).
    pub entered_by: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ExportQuery {
    /// `csv` (default) or `json`.
    pub format: Option<String>,
}

/// Every match, oldest first (the order Elo is computed in).
pub(crate) fn export_rows(conn: &Connection) -> rusqlite::Result<Vec<ExportedMatch>> {
    let mut teams: HashMap<i64, (Vec<String>, Vec<String>)> = HashMap::new();
    {
        let mut stmt = conn.prepare(
            "SELECT mp.match_id, mp.team, p.name FROM match_players mp
             JOIN players p ON p.id = mp.player_id ORDER BY mp.match_id, mp.team, p.name",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?)))?;
        for row in rows {
            let (mid, team, name) = row?;
            let e = teams.entry(mid).or_default();
            if team == 1 { e.0.push(name) } else { e.1.push(name) }
        }
    }
    let mut stmt = conn.prepare(
        "SELECT m.id, m.session_id, s.started_at, c.name, m.team1_score, m.team2_score, m.winner, k.name
         FROM matches m
         JOIN sessions s ON s.id = m.session_id
         LEFT JOIN competitions c ON c.id = s.tournament_id
         LEFT JOIN api_keys k ON k.id = m.entered_by
         ORDER BY m.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(ExportedMatch {
            match_id: r.get(0)?,
            session_id: r.get(1)?,
            started_at: r.get(2)?,
            tournament: r.get(3)?,
            team1: Vec::new(),
            team2: Vec::new(),
            team1_score: r.get(4)?,
            team2_score: r.get(5)?,
            winner: r.get(6)?,
            entered_by: r.get(7)?,
        })
    })?;
    rows.map(|row| {
        let mut m = row?;
        if let Some((t1, t2)) = teams.remove(&m.match_id) {
            m.team1 = t1;
            m.team2 = t2;
        }
        Ok(m)
    })
    .collect()
}

/// One CSV field: quoted when needed, and with a leading `'` when it would
/// otherwise start a spreadsheet formula.
fn csv_field(v: &str) -> String {
    let v = if v.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{v}") } else { v.to_string() };
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

pub(crate) fn to_csv(rows: &[ExportedMatch]) -> String {
    let opt = |v: Option<i64>| v.map(|x| x.to_string()).unwrap_or_default();
    let mut out = String::from(
        "match_id,session_id,started_at,tournament,team1,team2,team1_score,team2_score,winner,entered_by\r\n",
    );
    for m in rows {
        let fields = [
            m.match_id.to_string(),
            m.session_id.to_string(),
            csv_field(&m.started_at),
            csv_field(m.tournament.as_deref().unwrap_or("")),
            csv_field(&m.team1.join(" + ")),
            csv_field(&m.team2.join(" + ")),
            opt(m.team1_score),
            opt(m.team2_score),
            m.winner.map(|w| w.to_string()).unwrap_or_else(|| "draw".into()),
            csv_field(m.entered_by.as_deref().unwrap_or("")),
        ];
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    out
}

#[utoipa::path(
    get,
    path = "/export/matches",
    params(ExportQuery),
    responses(
        (status = 200, description = "Every match, oldest first, as a CSV or JSON download", body = [ExportedMatch]),
        (status = 400, description = "Unknown format", body = ErrorResponse),
        (status = 500, description = "Internal server error", body = ErrorResponse),
    )
)]
pub async fn export_matches(query: web::Query<ExportQuery>) -> Result<HttpResponse, ApiError> {
    let format = query.format.as_deref().unwrap_or("csv").to_ascii_lowercase();
    if format != "csv" && format != "json" {
        return Err(ApiError::BadRequest("format must be 'csv' or 'json'.".into()));
    }
    let conn = connect()?;
    let rows = export_rows(&conn).ctx("Failed to export matches")?;
    let file = format!("tftimer-matches-{}.{format}", Local::now().format("%Y-%m-%d"));
    let mut resp = HttpResponse::Ok();
    resp.insert_header(("Content-Disposition", format!("attachment; filename=\"{file}\"")));
    Ok(if format == "csv" {
        resp.content_type("text/csv; charset=utf-8").body(to_csv(&rows))
    } else {
        resp.json(rows)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_field_quotes_and_defuses_formulas() {
        assert_eq!(csv_field("Alice"), "Alice");
        assert_eq!(csv_field("A, B"), "\"A, B\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_field("=1+1"), "'=1+1");
        assert_eq!(csv_field("@x,y"), "\"'@x,y\"");
    }

    #[test]
    fn export_lists_matches_with_teams() {
        let (path, mut conn) = crate::db::open_temp("export");
        let names = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let sid = crate::models::insert_session(&mut conn, "2026-12-01 18:00:00", None,
            &names(&["Bob", "Alice"]), &names(&["=Evil"]), None).unwrap();
        let tx = conn.transaction().unwrap();
        crate::models::insert_match(&tx, sid, &[], &[], Some(10), Some(4), Some(1)).unwrap();
        crate::models::insert_match(&tx, sid, &[], &[], Some(10), Some(10), None).unwrap();
        tx.commit().unwrap();
        let rows = export_rows(&conn).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].team1, ["Alice", "Bob"]);
        let csv = to_csv(&rows);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[1], "1,1,2026-12-01 18:00:00,,Alice + Bob,'=Evil,10,4,1,");
        assert!(lines[2].ends_with(",10,10,draw,"));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }
}
