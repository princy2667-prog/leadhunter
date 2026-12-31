//! Admin-only team management: create employees, disable them, reset passwords.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;

use super::auth::{require_admin, CurrentUser};
use super::{ApiError, AppState};
use crate::application::auth::{hash_password_blocking, validate_password};
use crate::application::team_rules::valid_username;
use crate::domain::team::{Role, User};

type ApiResult<T> = Result<T, ApiError>;

pub async fn list_users(State(s): State<AppState>, user: CurrentUser) -> ApiResult<Json<Vec<User>>> {
    require_admin(&user)?;
    Ok(Json(s.team.list_users()?))
}

#[derive(Deserialize)]
pub struct NewUser {
    username: String,
    display_name: String,
    password: String,
    role: String,
}

/// Checks a new account's fields; returns the trimmed username and name and the role.
pub(super) fn check_new_user<'a>(username: &'a str, display_name: &'a str, role: &str, password: &str) -> ApiResult<(&'a str, &'a str, Role)> {
    let username = username.trim();
    if !valid_username(username) {
        return Err(ApiError::bad_request("Username must be 3-32 letters, digits, dots, dashes or underscores"));
    }
    let display_name = display_name.trim();
    if display_name.is_empty() || display_name.chars().count() > 60 {
        return Err(ApiError::bad_request("Name must be 1-60 characters"));
    }
    let role = Role::parse(role).ok_or_else(|| ApiError::bad_request("Role must be admin or employee"))?;
    validate_password(password).map_err(ApiError::bad_request)?;
    Ok((username, display_name, role))
}

pub async fn create_user(State(s): State<AppState>, user: CurrentUser, Json(b): Json<NewUser>) -> ApiResult<(StatusCode, Json<User>)> {
    require_admin(&user)?;
    let (username, display_name, role) = check_new_user(&b.username, &b.display_name, &b.role, &b.password)?;
    match s.team.create_user(username, display_name, role, &hash_password_blocking(b.password.clone()).await?, Some(user.id())) {
        Ok(created) => Ok((StatusCode::CREATED, Json(created))),
        Err(e) if e.to_string() == "username taken" => Err(ApiError::conflict("That username is taken")),
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
pub struct UserChange {
    active: Option<bool>,
    password: Option<String>,
}

pub async fn update_user(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(b): Json<UserChange>) -> ApiResult<StatusCode> {
    require_admin(&user)?;
    if b.active == Some(false) && id == user.id() {
        return Err(ApiError::bad_request("You can't disable your own account"));
    }
    if let Some(p) = &b.password {
        validate_password(p).map_err(ApiError::bad_request)?;
    }
    if s.team.get_user(id)?.is_none() {
        return Err(ApiError::not_found("No such user"));
    }
    if let Some(p) = &b.password {
        s.team.set_password(id, &hash_password_blocking(p.clone()).await?, user.id())?;
    }
    if let Some(active) = b.active {
        s.team.set_user_active(id, active, user.id())?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::super::test_support::TestApp;
    use crate::domain::team::Role;

    #[tokio::test]
    async fn admin_creates_employee_who_can_log_in() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let body = json!({"username": "ravi.k", "display_name": "Ravi Kumar", "password": "sunrise-2027", "role": "employee"});
        let (status, user) = app.call(&owner, Method::POST, "/api/users", Some(body.clone())).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!((user["username"].as_str(), user["role"].as_str()), (Some("ravi.k"), Some("employee")));
        assert!(user.get("password_hash").is_none(), "hashes never leave the server");
        assert!(app.login_as("ravi.k", "sunrise-2027").await.is_some());

        assert_eq!(app.call(&owner, Method::POST, "/api/users", Some(body)).await.0, StatusCode::CONFLICT);
        for bad in [
            json!({"username": "ab", "display_name": "X", "password": "sunrise-2027", "role": "employee"}),
            json!({"username": "has space", "display_name": "X", "password": "sunrise-2027", "role": "employee"}),
            json!({"username": "sita", "display_name": "Sita", "password": "short", "role": "employee"}),
            json!({"username": "sita", "display_name": "Sita", "password": "sunrise-2027", "role": "boss"}),
            json!({"username": "sita", "display_name": "", "password": "sunrise-2027", "role": "employee"}),
        ] {
            assert_eq!(app.call(&owner, Method::POST, "/api/users", Some(bad.clone())).await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
        let (_, users) = app.call(&owner, Method::GET, "/api/users", None).await;
        assert_eq!(users.as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn employee_gets_403_on_team_routes() {
        let app = TestApp::new();
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        assert_eq!(app.call(&ravi, Method::GET, "/api/users", None).await.0, StatusCode::FORBIDDEN);
        let body = json!({"username": "sneaky", "display_name": "S", "password": "sunrise-2027", "role": "admin"});
        assert_eq!(app.call(&ravi, Method::POST, "/api/users", Some(body)).await.0, StatusCode::FORBIDDEN);
        let patch = app.call(&ravi, Method::PATCH, &format!("/api/users/{}", ravi_user.id), Some(json!({"password": "new-password-1"}))).await;
        assert_eq!(patch.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn disabled_user_is_logged_out() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        assert_eq!(app.call(&ravi, Method::GET, "/api/me", None).await.0, StatusCode::OK);
        let (status, _) = app.call(&owner, Method::PATCH, &format!("/api/users/{}", ravi_user.id), Some(json!({"active": false}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(app.call(&ravi, Method::GET, "/api/leads", None).await.0, StatusCode::UNAUTHORIZED);
        assert!(app.login_as("ravi", super::super::test_support::PASSWORD).await.is_none(), "can't log back in");

        app.call(&owner, Method::PATCH, &format!("/api/users/{}", ravi_user.id), Some(json!({"active": true}))).await;
        assert!(app.login_as("ravi", super::super::test_support::PASSWORD).await.is_some());
        assert_eq!(app.call(&owner, Method::PATCH, "/api/users/999", Some(json!({"active": false}))).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn password_reset_ends_sessions() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        let uri = format!("/api/users/{}", ravi_user.id);
        assert_eq!(app.call(&owner, Method::PATCH, &uri, Some(json!({"password": "short"}))).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(app.call(&owner, Method::PATCH, &uri, Some(json!({"password": "monsoon-2027"}))).await.0, StatusCode::NO_CONTENT);
        assert_eq!(app.call(&ravi, Method::GET, "/api/me", None).await.0, StatusCode::UNAUTHORIZED);
        assert!(app.login_as("ravi", "monsoon-2027").await.is_some());
    }

    #[tokio::test]
    async fn admin_cannot_disable_self() {
        let app = TestApp::new();
        let (owner_user, owner) = app.login("owner", Role::Admin).await;
        let (status, err) = app.call(&owner, Method::PATCH, &format!("/api/users/{}", owner_user.id), Some(json!({"active": false}))).await;
        assert_eq!((status, err["error"].as_str()), (StatusCode::BAD_REQUEST, Some("You can't disable your own account")));
        assert_eq!(app.call(&owner, Method::GET, "/api/me", None).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn disabling_returns_their_leads_to_pool() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        app.call(&owner, Method::PATCH, &format!("/api/users/{}", ravi_user.id), Some(json!({"active": false}))).await;

        let (status, _) = app.call(&sita, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        assert_eq!(status, StatusCode::OK, "Ravi's lead went back to the pool");
        let (_, timeline) = app.call(&owner, Method::GET, &format!("/api/leads/{id}/timeline"), None).await;
        let kinds: Vec<&str> = timeline.as_array().unwrap().iter().map(|a| a["kind"].as_str().unwrap()).collect();
        assert!(kinds.contains(&"lead_released"), "{kinds:?}");
    }
}
