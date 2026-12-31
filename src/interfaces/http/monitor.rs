//! The Admin's monitor: per-employee totals, the activity feed, and its Excel export.

use axum::extract::{Query, State};
use axum::http::header;
use axum::response::IntoResponse;
use axum::Json;
use chrono::{Local, NaiveDate};
use serde::Deserialize;

use super::auth::{require_admin, CurrentUser};
use super::{ApiError, AppState};
use crate::application::ports::{ActivityFilter, EmployeeSummary, NewActivity};
use crate::domain::team::{Activity, ActivityKind};
use crate::infrastructure::excel_report::activity_report_bytes;

type ApiResult<T> = Result<T, ApiError>;

#[derive(Deserialize, Default)]
pub struct MonitorQuery {
    from: Option<String>,
    to: Option<String>,
    user_id: Option<i64>,
    kind: Option<String>,
}

fn date(v: &Option<String>) -> ApiResult<Option<NaiveDate>> {
    match v.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(None),
        Some(v) => v.parse().map(Some).map_err(|_| ApiError::bad_request("Dates must look like 2026-12-31")),
    }
}

/// `from`/`to` as local dates; both default to today.
fn range(q: &MonitorQuery) -> ApiResult<(NaiveDate, NaiveDate)> {
    let today = Local::now().date_naive();
    let from = date(&q.from)?.unwrap_or(today);
    let to = date(&q.to)?.unwrap_or(today.max(from));
    if from > to {
        return Err(ApiError::bad_request("The start date is after the end date"));
    }
    Ok((from, to))
}

fn feed_filter(q: &MonitorQuery, from: NaiveDate, to: NaiveDate) -> ApiResult<ActivityFilter> {
    let kind = match q.kind.as_deref().map(str::trim).filter(|k| !k.is_empty()) {
        None => None,
        Some(k) => Some(ActivityKind::parse(k).ok_or_else(|| ApiError::bad_request("Unknown activity kind"))?),
    };
    Ok(ActivityFilter { user_id: q.user_id, kind, lead_id: None, from: Some(from), to: Some(to), limit: 1000 })
}

pub async fn summary(State(s): State<AppState>, user: CurrentUser, Query(q): Query<MonitorQuery>) -> ApiResult<Json<Vec<EmployeeSummary>>> {
    require_admin(&user)?;
    let (from, to) = range(&q)?;
    Ok(Json(s.team.summary(from, to)?))
}

pub async fn activity(State(s): State<AppState>, user: CurrentUser, Query(q): Query<MonitorQuery>) -> ApiResult<Json<Vec<Activity>>> {
    require_admin(&user)?;
    let (from, to) = range(&q)?;
    Ok(Json(s.team.list_activity(&feed_filter(&q, from, to)?)?))
}

pub async fn export(State(s): State<AppState>, user: CurrentUser, Query(q): Query<MonitorQuery>) -> ApiResult<impl IntoResponse> {
    require_admin(&user)?;
    let (from, to) = range(&q)?;
    let mut summary = s.team.summary(from, to)?;
    if let Some(id) = q.user_id {
        summary.retain(|r| r.user.id == id);
    }
    // The on-screen feed stops at 1000 rows; the export carries everything in the range.
    let feed = s.team.list_activity(&ActivityFilter { kind: None, limit: u32::MAX, ..feed_filter(&q, from, to)? })?;
    let bytes = activity_report_bytes(&summary, &feed)?;
    let detail = format!("Team activity {from} to {to}");
    s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: None, kind: ActivityKind::ExcelDownloaded, detail: &detail })?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"team_activity_{from}_{to}.xlsx\"")),
        ],
        bytes,
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::super::test_support::TestApp;
    use crate::domain::team::Role;

    #[tokio::test]
    async fn employee_gets_403_on_monitor() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        for uri in ["/api/monitor/summary", "/api/monitor/activity", "/api/monitor/export"] {
            assert_eq!(app.call(&ravi, Method::GET, uri, None).await.0, StatusCode::FORBIDDEN, "{uri}");
        }
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (status, _) = app.call(&owner, Method::GET, "/api/monitor/summary?from=2026-12-30&to=2026-12-01", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "from after to");
        assert_eq!(app.call(&owner, Method::GET, "/api/monitor/summary?from=yesterday", None).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn monitor_shows_todays_work() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/calls"), Some(json!({"outcome": "busy", "note": ""}))).await;

        let (_, summary) = app.call(&owner, Method::GET, "/api/monitor/summary", None).await;
        let row = summary.as_array().unwrap().iter().find(|r| r["user"]["username"] == "ravi").unwrap();
        assert_eq!((row["calls"].as_u64(), row["claimed"].as_u64()), (Some(1), Some(1)));
        let (_, feed) = app.call(&owner, Method::GET, &format!("/api/monitor/activity?user_id={}&kind=call_logged", ravi_user.id), None).await;
        assert_eq!(feed.as_array().unwrap().len(), 1);
        assert_eq!(feed[0]["lead_name"], "Alpha");
        assert_eq!(app.call(&owner, Method::GET, "/api/monitor/activity?kind=dancing", None).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn export_has_both_sheets() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (status, headers, bytes) = app.raw(&owner, Method::GET, "/api/monitor/export", None).await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers["content-disposition"].to_str().unwrap().contains("team_activity_"));
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut workbook = String::new();
        zip.by_name("xl/workbook.xml").unwrap().read_to_string(&mut workbook).unwrap();
        assert!(workbook.contains("Team Summary") && workbook.contains("Activity"), "{workbook}");

        let (_, feed) = app.call(&owner, Method::GET, "/api/monitor/activity?kind=excel_downloaded", None).await;
        assert_eq!(feed.as_array().unwrap().len(), 1, "downloads are recorded");
    }

    #[tokio::test]
    async fn export_is_not_capped() {
        use crate::application::ports::{NewActivity, TeamRepository};
        use crate::domain::team::ActivityKind;
        let app = TestApp::new();
        let (owner_user, owner) = app.login("owner", Role::Admin).await;
        for _ in 0..1100 {
            app.repo.record(&NewActivity { user_id: Some(owner_user.id), lead_id: None, kind: ActivityKind::CallStarted, detail: "" }).unwrap();
        }
        let (_, _, bytes) = app.raw(&owner, Method::GET, "/api/monitor/export", None).await;
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut sheet = String::new();
        zip.by_name("xl/worksheets/sheet2.xml").unwrap().read_to_string(&mut sheet).unwrap();
        assert!(sheet.matches("<row ").count() > 1100, "every activity row is exported");
    }
}
