//! JSON API + embedded dashboard page. Every `/api` route except login and "request access" needs a session.

mod access;
mod auth;
mod email;
mod handlers;
mod leads;
mod monitor;
mod team;

use std::sync::Arc;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use tokio::sync::mpsc;

use crate::application::ports::{LeadRepository, Mailer, TeamRepository};

#[derive(Clone)]
pub struct AppState {
    pub repo: Arc<dyn LeadRepository>,
    pub team: Arc<dyn TeamRepository>,
    /// Job ids waiting for the crawl worker.
    pub queue: mpsc::UnboundedSender<String>,
    /// `None` when SMTP isn't configured: email is then unavailable.
    pub mailer: Option<Arc<dyn Mailer>>,
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(handlers::dashboard))
        .route("/api/login", post(auth::login))
        .route("/api/logout", post(auth::logout))
        .route("/api/me", get(auth::me))
        .route("/api/stats", get(handlers::stats))
        .route("/api/jobs", get(handlers::list_jobs).post(handlers::create_job))
        .route("/api/jobs/{id}/excel", get(handlers::download_excel))
        .route("/api/leads", get(leads::list_leads))
        .route("/api/leads/{id}", patch(leads::update_lead))
        .route("/api/leads/{id}/claim", post(leads::claim))
        .route("/api/leads/{id}/release", post(leads::release))
        .route("/api/leads/{id}/assign", post(leads::assign))
        .route("/api/leads/{id}/timeline", get(leads::timeline))
        .route("/api/leads/{id}/call-started", post(leads::call_started))
        .route("/api/leads/{id}/calls", post(leads::log_call))
        .route("/api/email-status", get(email::status))
        .route("/api/templates", get(email::list_templates).post(email::create_template))
        .route("/api/templates/{id}", put(email::update_template))
        .route("/api/leads/{id}/email-preview", get(email::preview))
        .route("/api/leads/{id}/email", post(email::send))
        .route("/api/users", get(team::list_users).post(team::create_user))
        .route("/api/users/{id}", patch(team::update_user))
        .route("/api/monitor/summary", get(monitor::summary))
        .route("/api/monitor/activity", get(monitor::activity))
        .route("/api/monitor/export", get(monitor::export))
        .route("/api/access-requests", get(access::list).post(access::create))
        .route("/api/access-requests/{id}/approve", post(access::approve))
        .route("/api/access-requests/{id}/reject", post(access::reject))
        .with_state(state)
}

pub struct ApiError(StatusCode, String);

impl ApiError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, msg.into())
    }
    pub fn unauthorized() -> Self {
        Self(StatusCode::UNAUTHORIZED, "Please log in".into())
    }
    pub fn forbidden(msg: impl Into<String>) -> Self {
        Self(StatusCode::FORBIDDEN, msg.into())
    }
    pub fn conflict(msg: impl Into<String>) -> Self {
        Self(StatusCode::CONFLICT, msg.into())
    }
    pub fn with_status(status: StatusCode, msg: impl Into<String>) -> Self {
        Self(status, msg.into())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("request failed: {e:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "Internal error, see the server log".into())
    }
}

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::test_support::{TestApp, PASSWORD};
    use crate::application::ports::{LeadRepository, TeamRepository};
    use crate::domain::job::CrawlJob;
    use crate::domain::team::Role;

    #[tokio::test]
    async fn api_requires_login() {
        let app = TestApp::new();
        for uri in ["/api/leads", "/api/jobs", "/api/stats", "/api/me"] {
            let (status, err) = app.call("", Method::GET, uri, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
            assert_eq!(err["error"], "Please log in");
        }
        let (status, _) = app.call("lh_session=forged", Method::GET, "/api/leads", None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, _, _) = app.raw("", Method::GET, "/", None).await;
        assert_eq!(status, StatusCode::OK, "the page itself is public: it shows the login form");
    }

    #[tokio::test]
    async fn login_logout_flow() {
        let app = TestApp::new();
        app.user("ravi", Role::Employee);
        assert!(app.login_as("ravi", "wrong-password").await.is_none());
        let (status, err) = app.call("", Method::POST, "/api/login", Some(json!({"username": "nobody", "password": "x"}))).await;
        assert_eq!((status, err["error"].as_str()), (StatusCode::UNAUTHORIZED, Some("Wrong username or password")));

        let (status, headers, _) = app.raw("", Method::POST, "/api/login", Some(json!({"username": "Ravi", "password": PASSWORD}))).await;
        assert_eq!(status, StatusCode::OK);
        let set = headers.get("set-cookie").unwrap().to_str().unwrap();
        for part in ["lh_session=", "HttpOnly", "SameSite=Strict", "Path=/"] {
            assert!(set.contains(part), "{set}");
        }
        assert!(!set.contains("Secure"), "plain http must not set Secure");
        let cookie = set.split(';').next().unwrap();

        let (_, me) = app.call(cookie, Method::GET, "/api/me", None).await;
        assert_eq!((me["username"].as_str(), me["role"].as_str()), (Some("ravi"), Some("employee")));
        assert_eq!(app.call(cookie, Method::POST, "/api/logout", None).await.0, StatusCode::NO_CONTENT);
        assert_eq!(app.call(cookie, Method::GET, "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn https_login_sets_secure_cookie() {
        let app = TestApp::new();
        app.user("ravi", Role::Employee);
        let req = axum::http::Request::builder()
            .method(Method::POST)
            .uri("/api/login")
            .header("content-type", "application/json")
            .header("x-forwarded-proto", "https")
            .body(axum::body::Body::from(json!({"username": "ravi", "password": PASSWORD}).to_string()))
            .unwrap();
        let res = tower::ServiceExt::oneshot(app.router.clone(), req).await.unwrap();
        assert!(res.headers()["set-cookie"].to_str().unwrap().contains("Secure"));
    }

    #[tokio::test]
    async fn lockout_after_five_failures() {
        let app = TestApp::new();
        app.user("ravi", Role::Employee);
        for _ in 0..5 {
            assert!(app.login_as("ravi", "nope").await.is_none());
        }
        let (status, err) = app.call("", Method::POST, "/api/login", Some(json!({"username": "ravi", "password": PASSWORD}))).await;
        assert_eq!(status, StatusCode::LOCKED);
        assert!(err["error"].as_str().unwrap().starts_with("Account locked, try again after "));
        let failed = app.repo.list_activity(&crate::application::ports::ActivityFilter {
            kind: Some(crate::domain::team::ActivityKind::LoginFailed),
            ..Default::default()
        });
        assert_eq!(failed.unwrap().len(), 6);
    }

    #[tokio::test]
    async fn creates_job_and_queues_it() {
        let mut app = TestApp::new();
        let (_, cookie) = app.login("ravi", Role::Employee).await;
        let (status, job) = app.call(&cookie, Method::POST, "/api/jobs", Some(json!({"niche": " dentist ", "city": "Surat", "limit": 20}))).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!((job["niche"].as_str(), job["status"].as_str()), (Some("dentist"), Some("queued")));
        assert_eq!(app.rx.try_recv().unwrap(), job["id"].as_str().unwrap());
        let (_, jobs) = app.call(&cookie, Method::GET, "/api/jobs", None).await;
        assert_eq!(jobs.as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rejects_bad_job_input() {
        let app = TestApp::new();
        let (_, cookie) = app.login("ravi", Role::Employee).await;
        for body in [json!({"niche": "", "city": "Surat"}), json!({"niche": "x", "city": "y", "limit": 500}), json!({"niche": "x".repeat(101), "city": "y"})] {
            let (status, err) = app.call(&cookie, Method::POST, "/api/jobs", Some(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(err["error"].is_string());
        }
    }

    #[tokio::test]
    async fn lists_filters_and_updates_leads() {
        let app = TestApp::new();
        let (_, cookie) = app.login("owner", Role::Admin).await;
        let id = app.leads(&[("Smile", None, None)])[0];
        let job_id = app.repo.get_lead(id).unwrap().unwrap().job_id;

        // No website, phone or reviews: needed, but a weak prospect.
        let (_, leads) = app.call(&cookie, Method::GET, &format!("/api/leads?job_id={job_id}&has_website=no&priority=cold"), None).await;
        assert_eq!(leads[0]["name"], "Smile");
        assert_eq!(leads[0]["site_kind"], "none");
        assert!(leads[0]["score"].is_u64() && leads[0]["score_reasons"][0] == "+40 No website", "{leads}");
        let (_, hot) = app.call(&cookie, Method::GET, &format!("/api/leads?job_id={job_id}&priority=hot"), None).await;
        assert!(hot.as_array().unwrap().is_empty());
        let (status, _) = app.call(&cookie, Method::PATCH, &format!("/api/leads/{id}"), Some(json!({"status": "won", "notes": "paid"}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, stats) = app.call(&cookie, Method::GET, "/api/stats", None).await;
        assert_eq!((stats["total"].as_i64(), stats["won"].as_i64()), (Some(1), Some(1)));
        let (status, _) = app.call(&cookie, Method::PATCH, &format!("/api/leads/{id}"), Some(json!({"status": "maybe"}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, _) = app.call(&cookie, Method::PATCH, "/api/leads/999", Some(json!({"notes": "x"}))).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn excel_download_404s_until_ready() {
        let app = TestApp::new();
        let (_, cookie) = app.login("owner", Role::Admin).await;
        let job = CrawlJob::new("a", "b", 5);
        app.repo.create_job(&job).unwrap();
        let (status, _) = app.call(&cookie, Method::GET, &format!("/api/jobs/{}/excel", job.id), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parallel_wrong_logins_still_lock() {
        let app = std::sync::Arc::new(TestApp::new());
        app.user("ravi", Role::Employee);
        let tries: Vec<_> = (0..12)
            .map(|_| {
                let app = app.clone();
                tokio::spawn(async move { app.login_as("ravi", "wrong-guess").await })
            })
            .collect();
        for t in tries {
            assert!(t.await.unwrap().is_none());
        }
        let (status, _) = app.call("", Method::POST, "/api/login", Some(json!({"username": "ravi", "password": PASSWORD}))).await;
        assert_eq!(status, StatusCode::LOCKED);
    }

    #[tokio::test]
    async fn failed_login_detail_is_bounded() {
        let app = TestApp::new();
        assert!(app.login_as(&"x".repeat(5000), "nope").await.is_none());
        let feed = app.repo.list_activity(&crate::application::ports::ActivityFilter::default()).unwrap();
        assert!(feed[0].detail.chars().count() <= 100, "{}", feed[0].detail.len());
    }
}
