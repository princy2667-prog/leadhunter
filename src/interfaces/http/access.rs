//! "Request access": anyone may ask for an account, nobody can make one themselves.
//! The Admin approves a request by choosing its username and password, or rejects it.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::{Duration, Utc};
use serde::Deserialize;

use super::auth::{require_admin, CurrentUser};
use super::team::check_new_user;
use super::{ApiError, AppState};
use crate::application::auth::hash_password_blocking;
use crate::application::ports::NewAccessRequest;
use crate::domain::team::{AccessRequest, RequestStatus, User};

type ApiResult<T> = Result<T, ApiError>;

/// Requests one address may send per hour.
const PER_IP_PER_HOUR: u32 = 3;
/// Above this many waiting requests the form closes, so a flood can't fill the disk.
const MAX_PENDING: usize = 200;

#[derive(Deserialize)]
pub struct RequestBody {
    name: String,
    phone: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    message: String,
    /// Hidden from people; bots that fill every field get a polite "thanks" and nothing is saved.
    #[serde(default)]
    website: String,
}

/// The visitor's address. Cloudflare's tunnel sets `CF-Connecting-IP`; a proxy sets `X-Forwarded-For`.
fn client_ip(headers: &HeaderMap) -> String {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty());
    header("cf-connecting-ip")
        .or_else(|| header("x-forwarded-for").and_then(|v| v.split(',').next()).map(str::trim))
        .unwrap_or("local")
        .chars()
        .take(64)
        .collect()
}

fn looks_like_email(e: &str) -> bool {
    let Some((user, domain)) = e.split_once('@') else { return false };
    !user.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && !e.contains(char::is_whitespace)
}

pub async fn create(State(s): State<AppState>, headers: HeaderMap, Json(b): Json<RequestBody>) -> ApiResult<(StatusCode, Json<serde_json::Value>)> {
    let thanks = (StatusCode::ACCEPTED, Json(serde_json::json!({ "ok": true })));
    if !b.website.trim().is_empty() {
        return Ok(thanks);
    }
    let name = b.name.trim();
    if name.chars().count() < 2 || name.chars().count() > 60 {
        return Err(ApiError::bad_request("Please enter your name (2-60 characters)"));
    }
    let phone = b.phone.trim();
    let digits = phone.chars().filter(char::is_ascii_digit).count();
    if !(7..=15).contains(&digits) || phone.chars().any(|c| !(c.is_ascii_digit() || " +-()".contains(c))) {
        return Err(ApiError::bad_request("Please enter a valid phone number"));
    }
    let email = b.email.trim();
    if !email.is_empty() && (email.len() > 120 || !looks_like_email(email)) {
        return Err(ApiError::bad_request("That email address doesn't look right"));
    }
    let message = b.message.trim();
    if message.chars().count() > 500 {
        return Err(ApiError::bad_request("Please keep the message under 500 characters"));
    }
    let ip = client_ip(&headers);
    if s.team.count_access_requests_from(&ip, Utc::now() - Duration::hours(1))? >= PER_IP_PER_HOUR {
        return Err(ApiError::with_status(StatusCode::TOO_MANY_REQUESTS, "Too many requests from your connection. Please try again in an hour."));
    }
    if s.team.list_access_requests(Some(RequestStatus::Pending))?.len() >= MAX_PENDING {
        return Err(ApiError::with_status(StatusCode::SERVICE_UNAVAILABLE, "We aren't taking new requests right now. Please try again later."));
    }
    s.team.create_access_request(&NewAccessRequest { name, phone, email, message, ip: &ip })?;
    Ok(thanks)
}

#[derive(Deserialize, Default)]
pub struct ListQuery {
    status: Option<String>,
}

pub async fn list(State(s): State<AppState>, user: CurrentUser, Query(q): Query<ListQuery>) -> ApiResult<Json<Vec<AccessRequest>>> {
    require_admin(&user)?;
    let status = match q.status.as_deref().map(str::trim).unwrap_or("pending") {
        "all" => None,
        other => Some(RequestStatus::parse(other).ok_or_else(|| ApiError::bad_request("Unknown status"))?),
    };
    Ok(Json(s.team.list_access_requests(status)?))
}

#[derive(Deserialize)]
pub struct Approval {
    username: String,
    display_name: String,
    password: String,
    #[serde(default = "employee")]
    role: String,
}

fn employee() -> String {
    "employee".into()
}

pub async fn approve(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(b): Json<Approval>) -> ApiResult<(StatusCode, Json<User>)> {
    require_admin(&user)?;
    let (username, display_name, role) = check_new_user(&b.username, &b.display_name, &b.role, &b.password)?;
    let hash = hash_password_blocking(b.password.clone()).await?;
    match s.team.approve_access_request(id, username, display_name, role, &hash, user.id()) {
        Ok(Some(created)) => Ok((StatusCode::CREATED, Json(created))),
        Ok(None) => Err(ApiError::not_found("No such request")),
        Err(e) if e.to_string() == "username taken" => Err(ApiError::conflict("That username is taken")),
        Err(e) if e.to_string() == "request already decided" => Err(ApiError::conflict("This request was already approved or rejected")),
        Err(e) => Err(e.into()),
    }
}

pub async fn reject(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    require_admin(&user)?;
    if s.team.reject_access_request(id, user.id())? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("No pending request with that id"))
    }
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::super::test_support::TestApp;
    use crate::domain::team::Role;

    fn ask(name: &str) -> serde_json::Value {
        json!({"name": name, "phone": "+91 98765 43210", "email": "a@b.in", "message": "I want to sell"})
    }

    #[tokio::test]
    async fn anyone_can_ask_and_only_the_admin_decides() {
        let app = TestApp::new();
        let (status, _) = app.call("", Method::POST, "/api/access-requests", Some(ask("Asha Patel"))).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        // Asking is not signing up: there is still no way in.
        assert!(app.login_as("asha", super::super::test_support::PASSWORD).await.is_none());

        let (_, ravi) = app.login("ravi", Role::Employee).await;
        assert_eq!(app.call(&ravi, Method::GET, "/api/access-requests", None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(app.call("", Method::GET, "/api/access-requests", None).await.0, StatusCode::UNAUTHORIZED);

        let (_, owner) = app.login("owner", Role::Admin).await;
        let (_, list) = app.call(&owner, Method::GET, "/api/access-requests", None).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["name"], "Asha Patel");
        let id = list[0]["id"].as_i64().unwrap();

        let approval = json!({"username": "asha", "display_name": "Asha Patel", "password": "sunrise-2027"});
        let uri = format!("/api/access-requests/{id}/approve");
        assert_eq!(app.call(&ravi, Method::POST, &uri, Some(approval.clone())).await.0, StatusCode::FORBIDDEN);
        let (status, user) = app.call(&owner, Method::POST, &uri, Some(approval.clone())).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(user["role"], "employee");
        assert!(app.login_as("asha", "sunrise-2027").await.is_some(), "the approved person can now log in");
        assert_eq!(app.call(&owner, Method::POST, &uri, Some(approval)).await.0, StatusCode::CONFLICT);
        let (_, pending) = app.call(&owner, Method::GET, "/api/access-requests", None).await;
        assert!(pending.as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn rejects_bad_input_spam_and_floods() {
        let app = TestApp::new();
        for bad in [json!({"name": "A", "phone": "98765 43210"}), json!({"name": "Asha", "phone": "call me"}),
                    json!({"name": "Asha", "phone": "98765 43210", "email": "nope"})] {
            assert_eq!(app.call("", Method::POST, "/api/access-requests", Some(bad)).await.0, StatusCode::BAD_REQUEST);
        }
        let mut bot = ask("Bot");
        bot["website"] = json!("http://spam.example");
        assert_eq!(app.call("", Method::POST, "/api/access-requests", Some(bot)).await.0, StatusCode::ACCEPTED);
        for i in 0..3 {
            assert_eq!(app.call("", Method::POST, "/api/access-requests", Some(ask(&format!("Person {i}")))).await.0, StatusCode::ACCEPTED);
        }
        assert_eq!(app.call("", Method::POST, "/api/access-requests", Some(ask("Fourth"))).await.0, StatusCode::TOO_MANY_REQUESTS);

        let (_, owner) = app.login("owner", Role::Admin).await;
        let (_, list) = app.call(&owner, Method::GET, "/api/access-requests?status=all", None).await;
        assert_eq!(list.as_array().unwrap().len(), 3, "the honeypot bot was not saved");
        let id = list[0]["id"].as_i64().unwrap();
        assert_eq!(app.call(&owner, Method::POST, &format!("/api/access-requests/{id}/reject"), None).await.0, StatusCode::NO_CONTENT);
        assert_eq!(app.call(&owner, Method::POST, &format!("/api/access-requests/{id}/reject"), None).await.0, StatusCode::NOT_FOUND);
    }
}
