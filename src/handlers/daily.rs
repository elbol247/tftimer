use super::*;

/// Get daily summary for a specific date.
/// Query param `date` in "YYYY-MM-DD" format. Defaults to today.
pub async fn daily_summary(path: web::Query<DailySummaryQuery>) -> Result<HttpResponse, ApiError> {
    let date = match path.date.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        None => Local::now().date_naive(),
        Some(d) => chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d")
            .map_err(|_| ApiError::BadRequest(format!("Invalid date '{d}': use YYYY-MM-DD.")))?,
    };

    let summary = blocking(move || get_daily_summary(&connect()?, date).ctx("Failed to get daily summary")).await?;
    Ok(HttpResponse::Ok().json(summary))
}
