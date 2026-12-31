//! Login, logout, and the `CurrentUser` extractor that guards every API route.

use axum::extract::{FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Local, Utc};
use serde::Deserialize;

use super::{ApiError, AppState};
use crate::application::auth::{self, token_hash, LoginOutcome, SESSION_HOURS};
use crate::application::ports::NewActivity;
use crate::domain::team::{ActivityKind, User};

pub const COOKIE: &str = "lh_session";

/// The logged-in user. Any handler that takes it answers 401 to anyone without a valid session.
pub struct CurrentUser(pub User);

impl CurrentUser {
    pub fn id(&self) -> i64 {
        self.0.id
    }
}

/// 403 unless the user is an Admin.
pub fn require_admin(user: &CurrentUser) -> Result<(), ApiError> {
    if user.0.is_admin() {
        Ok(())
    } else {
        Err(ApiError::forbidden("Only the Admin can do this"))
    }
}

fn session_token(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == COOKIE)
        .map(|(_, value)| value.to_string())
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let token = session_token(&parts.headers).ok_or_else(ApiError::unauthorized)?;
        let user = state.team.session_user(&token_hash(&token), Utc::now())?.ok_or_else(ApiError::unauthorized)?;
        Ok(CurrentUser(user))
    }
}

fn is_https(headers: &HeaderMap) -> bool {
    headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()).is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

fn cookie_header(value: &str, max_age: i64, secure: bool) -> String {
    format!("{COOKIE}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{}", if secure { "; Secure" } else { "" })
}

#[derive(Deserialize)]
pub struct LoginBody {
    username: String,
    password: String,
}

pub async fn login(State(s): State<AppState>, headers: HeaderMap, Json(body): Json<LoginBody>) -> Result<Response, ApiError> {
    let team = s.team.clone();
    let outcome = tokio::task::spawn_blocking(move || auth::login(&*team, &body.username, &body.password, Utc::now()))
        .await
        .map_err(anyhow::Error::from)??;
    match outcome {
        LoginOutcome::LoggedIn(user, token) => {
            let cookie = cookie_header(&token, SESSION_HOURS * 3600, is_https(&headers));
            Ok(([(header::SET_COOKIE, cookie)], Json(user)).into_response())
        }
        LoginOutcome::WrongCredentials => Err(ApiError::with_status(StatusCode::UNAUTHORIZED, "Wrong username or password")),
        LoginOutcome::LockedUntil(until) => Err(ApiError::with_status(
            StatusCode::LOCKED,
            format!("Account locked, try again after {}", until.with_timezone(&Local).format("%H:%M")),
        )),
    }
}

pub async fn logout(State(s): State<AppState>, headers: HeaderMap, user: CurrentUser) -> Result<Response, ApiError> {
    if let Some(token) = session_token(&headers) {
        s.team.delete_session(&token_hash(&token))?;
    }
    s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: None, kind: ActivityKind::Logout, detail: "" })?;
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie_header("", 0, is_https(&headers)))]).into_response())
}

pub async fn me(user: CurrentUser) -> Json<User> {
    Json(user.0)
}
