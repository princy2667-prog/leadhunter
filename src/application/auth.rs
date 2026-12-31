//! Passwords, session tokens and login lockout rules.

use anyhow::{anyhow, Result};
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use sha2::{Digest, Sha256};

use super::ports::{NewActivity, TeamRepository};
use crate::domain::team::{ActivityKind, User};

pub const SESSION_HOURS: i64 = 12;
pub const MAX_FAILED_LOGINS: u32 = 5;
pub const LOCK_MINUTES: i64 = 15;

pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default().hash_password(password.as_bytes(), &salt).map_err(|e| anyhow!("hashing password: {e}"))?.to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 32 random bytes as hex: the value that goes in the cookie.
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex(&bytes)
}

/// What the database stores instead of the token, so a copied database can't log anyone in.
pub fn token_hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}


pub fn validate_password(password: &str) -> Result<(), String> {
    match password.chars().count() {
        0..=7 => Err("Password must be at least 8 characters".into()),
        129.. => Err("Password must be at most 128 characters".into()),
        _ => Ok(()),
    }
}

pub enum LoginOutcome {
    /// Logged in: the user and the cookie token.
    LoggedIn(User, String),
    WrongCredentials,
    LockedUntil(DateTime<Utc>),
}

/// Checks a login attempt, applies the lockout rule, opens a session and records the activity.
pub fn login(team: &dyn TeamRepository, username: &str, password: &str, now: DateTime<Utc>) -> Result<LoginOutcome> {
    let shown: String = username.trim().chars().take(64).collect();
    let failed = |user_id: Option<i64>| {
        let detail = format!("Failed login as {shown}");
        team.record(&NewActivity { user_id, lead_id: None, kind: ActivityKind::LoginFailed, detail: &detail })
    };
    let Some((user, hash, _, locked_until)) = team.find_login(username.trim())? else {
        failed(None)?;
        return Ok(LoginOutcome::WrongCredentials);
    };
    if let Some(until) = locked_until.filter(|u| *u > now) {
        failed(Some(user.id))?;
        return Ok(LoginOutcome::LockedUntil(until));
    }
    if !user.active || !verify_password(password, &hash) {
        failed(Some(user.id))?;
        return Ok(match team.record_login_failure(user.id, now)? {
            Some(until) => LoginOutcome::LockedUntil(until),
            None => LoginOutcome::WrongCredentials,
        });
    }
    team.set_login_failures(user.id, 0, None)?;
    let token = new_token();
    team.create_session(&token_hash(&token), user.id, now + Duration::hours(SESSION_HOURS))?;
    team.record(&NewActivity { user_id: Some(user.id), lead_id: None, kind: ActivityKind::Login, detail: "" })?;
    Ok(LoginOutcome::LoggedIn(user, token))
}

/// Argon2 is deliberately slow: run it off the async workers so other requests keep flowing.
pub async fn hash_password_blocking(password: String) -> Result<String> {
    tokio::task::spawn_blocking(move || hash_password(&password)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_roundtrip() {
        let hash = hash_password("correct horse").unwrap();
        assert!(hash.starts_with("$argon2"), "stored as an Argon2 hash, never plain");
        assert!(verify_password("correct horse", &hash));
        assert!(!verify_password("wrong horse", &hash));
        assert!(!verify_password("correct horse", "not-a-hash"));
    }

    #[test]
    fn tokens_are_random_and_stored_hashed() {
        let (a, b) = (new_token(), new_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert_eq!(token_hash(&a).len(), 64);
        assert_ne!(token_hash(&a), a);
        assert_eq!(token_hash(&a), token_hash(&a));
    }

    #[test]
    fn passwords_need_eight_characters() {
        assert!(validate_password("1234567").is_err());
        assert!(validate_password("12345678").is_ok());
    }
}
