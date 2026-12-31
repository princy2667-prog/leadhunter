//! Shared helpers for API tests: an app on an in-memory database and logged-in users.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Result};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tower::ServiceExt;

use super::{router, AppState};
use crate::application::analyzer::build_lead;
use crate::application::auth::hash_password;
use crate::application::ports::{LeadRepository, Mailer, TeamRepository};
use crate::domain::job::CrawlJob;
use crate::domain::listing::BusinessListing;
use crate::domain::team::{Role, User};
use crate::infrastructure::sqlite_repo::SqliteLeadRepository;

pub const PASSWORD: &str = "password123";

/// Records every email instead of sending it; fails every send when `fail` is set.
#[derive(Default)]
pub struct FakeMailer {
    pub sent: Mutex<Vec<(String, String, String)>>,
    pub fail: bool,
}

#[async_trait]
impl Mailer for FakeMailer {
    async fn send(&self, to: &str, subject: &str, body: &str, _reply_to: Option<&str>) -> Result<()> {
        if self.fail {
            bail!("connection refused by mail server");
        }
        self.sent.lock().unwrap().push((to.into(), subject.into(), body.into()));
        Ok(())
    }
    fn from_address(&self) -> &str {
        "sales@example.com"
    }
}

pub struct TestApp {
    pub router: Router,
    pub repo: Arc<SqliteLeadRepository>,
    pub rx: mpsc::UnboundedReceiver<String>,
}

impl TestApp {
    pub fn new() -> Self {
        Self::with_mailer(None)
    }

    pub fn with_mailer(mailer: Option<Arc<dyn Mailer>>) -> Self {
        let repo = Arc::new(SqliteLeadRepository::in_memory().unwrap());
        let (tx, rx) = mpsc::unbounded_channel();
        let state = AppState { repo: repo.clone(), team: repo.clone(), queue: tx, mailer };
        Self { router: router(state), repo, rx }
    }

    pub fn user(&self, username: &str, role: Role) -> User {
        self.repo.create_user(username, &username.to_uppercase(), role, &hash_password(PASSWORD).unwrap(), None).unwrap()
    }

    /// Creates the user and logs in; returns (user, cookie header value).
    pub async fn login(&self, username: &str, role: Role) -> (User, String) {
        let user = self.user(username, role);
        let cookie = self.login_as(username, PASSWORD).await.expect("login works");
        (user, cookie)
    }

    pub async fn login_as(&self, username: &str, password: &str) -> Option<String> {
        let body = serde_json::json!({ "username": username, "password": password });
        let (status, headers, _) = self.raw("", Method::POST, "/api/login", Some(body)).await;
        if status != StatusCode::OK {
            return None;
        }
        let set = headers.get("set-cookie")?.to_str().ok()?;
        Some(set.split(';').next()?.to_string())
    }

    pub async fn raw(&self, cookie: &str, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        if !cookie.is_empty() {
            req = req.header("cookie", cookie);
        }
        let req = req.body(body.map_or(Body::empty(), |b| Body::from(b.to_string()))).unwrap();
        let res = self.router.clone().oneshot(req).await.unwrap();
        let (status, headers) = (res.status(), res.headers().clone());
        (status, headers, res.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    pub async fn call(&self, cookie: &str, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (status, _, bytes) = self.raw(cookie, method, uri, body).await;
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// Inserts a crawl job and one lead per (name, email, phone); returns the lead ids.
    pub fn leads(&self, specs: &[(&str, Option<&str>, Option<&str>)]) -> Vec<i64> {
        let job = CrawlJob::new("dentist", "Surat", 50);
        self.repo.create_job(&job).unwrap();
        specs
            .iter()
            .map(|(name, email, phone)| {
                let listing = BusinessListing {
                    name: name.to_string(),
                    phone: phone.map(String::from),
                    maps_url: format!("https://maps/{name}"),
                    ..Default::default()
                };
                let emails: Vec<String> = email.iter().map(|e| e.to_string()).collect();
                self.repo.save_lead(&build_lead(&job.id, listing, None, &emails)).unwrap().id
            })
            .collect()
    }
}
