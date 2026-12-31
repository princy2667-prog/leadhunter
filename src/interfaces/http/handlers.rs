use std::path::Path as FsPath;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse};
use axum::Json;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::auth::CurrentUser;
use super::{ApiError, AppState};
use crate::application::ports::{NewActivity, Stats};
use crate::domain::team::ActivityKind;
use crate::domain::job::CrawlJob;

type ApiResult<T> = Result<T, ApiError>;

pub async fn dashboard() -> Html<&'static str> {
    Html(include_str!("../../../static/dashboard.html"))
}

/// Admins see totals for every lead; employees for the leads they hold.
pub async fn stats(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Stats>> {
    let scope = (!user.0.is_admin()).then_some(user.id());
    Ok(Json(s.repo.stats(scope)?))
}

/// A crawl as the dashboard shows it: with the name of whoever started it.
#[derive(Serialize)]
pub struct JobView {
    #[serde(flatten)]
    job: CrawlJob,
    requested_by_name: Option<String>,
}

pub async fn list_jobs(State(s): State<AppState>, _user: CurrentUser) -> ApiResult<Json<Vec<JobView>>> {
    let users: HashMap<i64, String> = s.team.list_users()?.into_iter().map(|u| (u.id, u.display_name)).collect();
    let jobs = s.repo.list_jobs()?;
    Ok(Json(
        jobs.into_iter()
            .map(|job| JobView { requested_by_name: job.requested_by.and_then(|id| users.get(&id).cloned()), job })
            .collect(),
    ))
}

#[derive(Deserialize)]
pub struct NewJob {
    niche: String,
    city: String,
    limit: Option<u32>,
}

fn validate(job: &NewJob) -> Result<(String, String, u32), String> {
    let niche = job.niche.trim();
    let city = job.city.trim();
    if niche.is_empty() || city.is_empty() {
        return Err("Niche and city are both required".into());
    }
    if niche.chars().count() > 100 || city.chars().count() > 100 {
        return Err("Niche and city must be at most 100 characters".into());
    }
    let limit = job.limit.unwrap_or(30);
    if !(1..=200).contains(&limit) {
        return Err("Max results must be between 1 and 200".into());
    }
    Ok((niche.to_string(), city.to_string(), limit))
}

pub async fn create_job(State(s): State<AppState>, user: CurrentUser, Json(body): Json<NewJob>) -> ApiResult<(StatusCode, Json<CrawlJob>)> {
    let (niche, city, limit) = validate(&body).map_err(ApiError::bad_request)?;
    let mut job = CrawlJob::new(&niche, &city, limit);
    job.requested_by = Some(user.id());
    s.repo.create_job(&job)?;
    let detail = format!("{niche} in {city}, {limit}");
    s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: None, kind: ActivityKind::CrawlRequested, detail: &detail })?;
    s.queue.send(job.id.clone()).map_err(|_| anyhow::anyhow!("crawl worker is not running"))?;
    Ok((StatusCode::ACCEPTED, Json(job)))
}

/// The crawl's workbook, for the Admin or whoever started the crawl.
pub async fn download_excel(State(s): State<AppState>, user: CurrentUser, Path(id): Path<String>) -> ApiResult<impl IntoResponse> {
    let job = s.repo.get_job(&id)?.ok_or_else(|| ApiError::not_found("No such job"))?;
    if !user.0.is_admin() && job.requested_by != Some(user.id()) {
        return Err(ApiError::forbidden("Only the Admin or whoever started this crawl can download it"));
    }
    let path = job.excel_path.ok_or_else(|| ApiError::not_found("This job has no Excel report yet"))?;
    let bytes = tokio::fs::read(&path).await.map_err(|_| ApiError::not_found("The Excel file was moved or deleted"))?;
    let detail = format!("{} in {}", job.niche, job.city);
    s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: None, kind: ActivityKind::ExcelDownloaded, detail: &detail })?;
    let name: String = FsPath::new(&path)
        .file_name()
        .map(|n| n.to_string_lossy().chars().map(|c| if c.is_ascii_graphic() && c != '"' { c } else { '_' }).collect())
        .unwrap_or_else(|| "leads.xlsx".into());
    Ok((
        [
            (header::CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\"")),
        ],
        bytes,
    ))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::super::test_support::TestApp;
    use crate::application::ports::{ActivityFilter, LeadRepository, TeamRepository};
    use crate::domain::team::{ActivityKind, Role};

    #[tokio::test]
    async fn crawl_records_requester() {
        let app = TestApp::new();
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        let (status, job) = app.call(&ravi, Method::POST, "/api/jobs", Some(json!({"niche": "dentist", "city": "Surat", "limit": 30}))).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(job["requested_by"], ravi_user.id);
        let stored = app.repo.get_job(job["id"].as_str().unwrap()).unwrap().unwrap();
        assert_eq!(stored.requested_by, Some(ravi_user.id));

        let (_, jobs) = app.call(&ravi, Method::GET, "/api/jobs", None).await;
        assert_eq!(jobs[0]["requested_by_name"], "RAVI");
        let feed = app.repo.list_activity(&ActivityFilter { kind: Some(ActivityKind::CrawlRequested), ..Default::default() }).unwrap();
        assert_eq!(feed[0].detail, "dentist in Surat, 30");
    }

    #[tokio::test]
    async fn excel_only_for_requester_or_admin() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        let (_, job) = app.call(&ravi, Method::POST, "/api/jobs", Some(json!({"niche": "dentist", "city": "Surat"}))).await;
        let id = job["id"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dentist_Surat.xlsx");
        std::fs::write(&file, b"xlsx-bytes").unwrap();
        app.repo.finish_job(id, file.to_str().unwrap()).unwrap();

        let uri = format!("/api/jobs/{id}/excel");
        assert_eq!(app.call(&sita, Method::GET, &uri, None).await.0, StatusCode::FORBIDDEN);
        let (status, _, bytes) = app.raw(&ravi, Method::GET, &uri, None).await;
        assert_eq!((status, bytes.as_slice()), (StatusCode::OK, b"xlsx-bytes".as_slice()));
        assert_eq!(app.raw(&owner, Method::GET, &uri, None).await.0, StatusCode::OK);
        let feed = app.repo.list_activity(&ActivityFilter { kind: Some(ActivityKind::ExcelDownloaded), ..Default::default() }).unwrap();
        assert_eq!(feed.len(), 2);
    }

    #[tokio::test]
    async fn employee_stats_count_only_their_leads() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let ids = app.leads(&[("Alpha", None, None), ("Beta", None, None)]);
        app.call(&ravi, Method::POST, &format!("/api/leads/{}/claim", ids[0]), None).await;
        assert_eq!(app.call(&ravi, Method::GET, "/api/stats", None).await.1["total"], 1);
        assert_eq!(app.call(&owner, Method::GET, "/api/stats", None).await.1["total"], 2);
    }
}
