use super::*;

/// Get daily summary for a specific date.
/// Query param `date` in "YYYY-MM-DD" format. Defaults to today.
pub async fn daily_summary(path: web::Query<DailySummaryQuery>) -> Result<HttpResponse, ApiError> {
    let date = path.date.clone().unwrap_or_else(|| Local::now().format("%Y-%m-%d").to_string());

    let conn = connect()?;

    let summary = get_daily_summary(&conn, &date).ctx("Failed to get daily summary")?;
    Ok(HttpResponse::Ok().json(summary))
}
