//! Email routes: status, templates, preview and send.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};

use super::auth::{require_admin, CurrentUser};
use super::leads::workable_lead;
use super::{ApiError, AppState};
use crate::application::ports::NewActivity;
use crate::application::templates::render;
use crate::domain::lead::LeadStatus;
use crate::domain::team::{ActivityKind, EmailTemplate};

type ApiResult<T> = Result<T, ApiError>;

#[derive(Serialize)]
pub struct EmailStatus {
    configured: bool,
    from: Option<String>,
}

pub async fn status(State(s): State<AppState>, _user: CurrentUser) -> Json<EmailStatus> {
    Json(EmailStatus { configured: s.mailer.is_some(), from: s.mailer.as_ref().map(|m| m.from_address().to_string()) })
}

pub async fn list_templates(State(s): State<AppState>, _user: CurrentUser) -> ApiResult<Json<Vec<EmailTemplate>>> {
    Ok(Json(s.team.list_templates()?))
}

#[derive(Deserialize)]
pub struct TemplateBody {
    name: String,
    subject: String,
    body: String,
}

fn check_subject(subject: &str, max: usize) -> Result<(), String> {
    if subject.trim().is_empty() {
        return Err("The subject is empty".into());
    }
    if subject.contains(['\r', '\n']) {
        return Err("The subject must be a single line".into());
    }
    if subject.chars().count() > max {
        return Err(format!("The subject must be at most {max} characters"));
    }
    Ok(())
}

fn check_template(t: &TemplateBody) -> Result<(), String> {
    let name = t.name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err("The name must be 1-100 characters".into());
    }
    check_subject(&t.subject, 200)?;
    if t.body.trim().is_empty() || t.body.chars().count() > 10_000 {
        return Err("The body must be 1-10000 characters".into());
    }
    Ok(())
}

pub async fn create_template(State(s): State<AppState>, user: CurrentUser, Json(t): Json<TemplateBody>) -> ApiResult<(StatusCode, Json<EmailTemplate>)> {
    require_admin(&user)?;
    check_template(&t).map_err(ApiError::bad_request)?;
    Ok((StatusCode::CREATED, Json(s.team.save_template(None, t.name.trim(), t.subject.trim(), &t.body, user.id())?)))
}

pub async fn update_template(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(t): Json<TemplateBody>) -> ApiResult<Json<EmailTemplate>> {
    require_admin(&user)?;
    check_template(&t).map_err(ApiError::bad_request)?;
    if s.team.get_template(id)?.is_none() {
        return Err(ApiError::not_found("No such template"));
    }
    Ok(Json(s.team.save_template(Some(id), t.name.trim(), t.subject.trim(), &t.body, user.id())?))
}

#[derive(Deserialize)]
pub struct PreviewQuery {
    template_id: i64,
}

#[derive(Serialize)]
pub struct Preview {
    to: Option<String>,
    subject: String,
    body: String,
}

pub async fn preview(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Query(q): Query<PreviewQuery>) -> ApiResult<Json<Preview>> {
    let lead = workable_lead(&s, &user, id)?;
    let t = s.team.get_template(q.template_id)?.ok_or_else(|| ApiError::not_found("No such template"))?;
    let me = &user.0.display_name;
    Ok(Json(Preview {
        to: lead.email.as_ref().map(|e| e.address.clone()),
        subject: render(&t.subject, &lead, me).replace(['\r', '\n'], " "),
        body: render(&t.body, &lead, me),
    }))
}

#[derive(Deserialize)]
pub struct SendBody {
    subject: String,
    body: String,
}

pub async fn send(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(b): Json<SendBody>) -> ApiResult<StatusCode> {
    check_subject(&b.subject, 300).map_err(ApiError::bad_request)?;
    if b.body.trim().is_empty() || b.body.chars().count() > 20_000 {
        return Err(ApiError::bad_request("The message must be 1-20000 characters"));
    }
    let lead = workable_lead(&s, &user, id)?;
    let to = lead.email.as_ref().map(|e| e.address.clone()).ok_or_else(|| ApiError::bad_request("This lead has no email"))?;
    let mailer = s.mailer.as_ref().ok_or_else(|| {
        ApiError::with_status(StatusCode::SERVICE_UNAVAILABLE, "Email isn't set up yet. Ask the Admin to add the SMTP settings.")
    })?;
    let subject = b.subject.trim();
    if let Err(e) = mailer.send(&to, subject, &b.body, None).await {
        let detail = format!("To {to}: {e}");
        s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: Some(id), kind: ActivityKind::EmailFailed, detail: &detail })?;
        return Err(ApiError::with_status(StatusCode::BAD_GATEWAY, format!("Email failed: {e}")));
    }
    let detail = format!("To {to}: {subject}");
    s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: Some(id), kind: ActivityKind::EmailSent, detail: &detail })?;
    if lead.status == LeadStatus::New {
        s.team.update_lead_as(id, user.id(), Some(LeadStatus::Contacted), None)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::http::{Method, StatusCode};
    use serde_json::json;

    use super::super::test_support::{FakeMailer, TestApp};
    use crate::domain::team::Role;

    #[tokio::test]
    async fn email_sends_and_logs() {
        let mailer = Arc::new(FakeMailer::default());
        let app = TestApp::with_mailer(Some(mailer.clone()));
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Smile Dental", Some("owner@smile.in"), None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;

        let (_, status) = app.call(&ravi, Method::GET, "/api/email-status", None).await;
        assert_eq!(status, json!({"configured": true, "from": "sales@example.com"}));
        let (_, templates) = app.call(&ravi, Method::GET, "/api/templates", None).await;
        let tid = templates[0]["id"].as_i64().unwrap();
        let (status, preview) = app.call(&ravi, Method::GET, &format!("/api/leads/{id}/email-preview?template_id={tid}"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((preview["to"].as_str(), preview["subject"].as_str()), (Some("owner@smile.in"), Some("Website for Smile Dental")));
        assert!(preview["body"].as_str().unwrap().contains("RAVI"));

        let body = json!({"subject": "Website for Smile Dental", "body": "Hello!"});
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{id}/email"), Some(body)).await.0, StatusCode::NO_CONTENT);
        assert_eq!(mailer.sent.lock().unwrap().as_slice(), [("owner@smile.in".into(), "Website for Smile Dental".into(), "Hello!".into())]);

        let (_, timeline) = app.call(&ravi, Method::GET, &format!("/api/leads/{id}/timeline"), None).await;
        assert_eq!(timeline[0]["kind"], "status_changed");
        assert_eq!(timeline[1]["kind"], "email_sent");
        assert_eq!(timeline[1]["detail"], "To owner@smile.in: Website for Smile Dental");
    }

    #[tokio::test]
    async fn email_failure_is_logged_and_502() {
        let app = TestApp::with_mailer(Some(Arc::new(FakeMailer { fail: true, ..Default::default() })));
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Smile", Some("owner@smile.in"), None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        let (status, err) = app.call(&ravi, Method::POST, &format!("/api/leads/{id}/email"), Some(json!({"subject": "Hi", "body": "x"}))).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(err["error"], "Email failed: connection refused by mail server");
        let (_, timeline) = app.call(&ravi, Method::GET, &format!("/api/leads/{id}/timeline"), None).await;
        assert_eq!(timeline[0]["kind"], "email_failed");
        let (_, mine) = app.call(&ravi, Method::GET, "/api/leads?mine=1", None).await;
        assert_eq!(mine[0]["status"], "new", "a failed send doesn't count as contact");
    }

    #[tokio::test]
    async fn email_without_address_400() {
        let app = TestApp::with_mailer(Some(Arc::new(FakeMailer::default())));
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("No Mail", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        let (status, err) = app.call(&ravi, Method::POST, &format!("/api/leads/{id}/email"), Some(json!({"subject": "Hi", "body": "x"}))).await;
        assert_eq!((status, err["error"].as_str()), (StatusCode::BAD_REQUEST, Some("This lead has no email")));

        // Without SMTP settings email is switched off.
        let off = TestApp::new();
        let (_, cookie) = off.login("ravi", Role::Employee).await;
        let id = off.leads(&[("Smile", Some("owner@smile.in"), None)])[0];
        off.call(&cookie, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        assert_eq!(off.call(&cookie, Method::GET, "/api/email-status", None).await.1, json!({"configured": false, "from": null}));
        let (status, _) = off.call(&cookie, Method::POST, &format!("/api/leads/{id}/email"), Some(json!({"subject": "Hi", "body": "x"}))).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn subject_newline_rejected() {
        let mailer = Arc::new(FakeMailer::default());
        let app = TestApp::with_mailer(Some(mailer.clone()));
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Smile", Some("owner@smile.in"), None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        for subject in ["Hi\r\nBcc: everyone@example.com", "Hi\nthere", ""] {
            let (status, _) = app.call(&ravi, Method::POST, &format!("/api/leads/{id}/email"), Some(json!({"subject": subject, "body": "x"}))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{subject:?}");
        }
        assert!(mailer.sent.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn employee_cannot_edit_templates() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, owner) = app.login("owner", Role::Admin).await;
        let body = json!({"name": "Follow-up", "subject": "About {business}", "body": "Hi {business}"});
        assert_eq!(app.call(&ravi, Method::POST, "/api/templates", Some(body.clone())).await.0, StatusCode::FORBIDDEN);
        let (status, created) = app.call(&owner, Method::POST, "/api/templates", Some(body)).await;
        assert_eq!(status, StatusCode::CREATED);
        let id = created["id"].as_i64().unwrap();
        let edit = json!({"name": "Follow-up", "subject": "Re: {business}", "body": "Hello"});
        assert_eq!(app.call(&ravi, Method::PUT, &format!("/api/templates/{id}"), Some(edit.clone())).await.0, StatusCode::FORBIDDEN);
        assert_eq!(app.call(&owner, Method::PUT, &format!("/api/templates/{id}"), Some(edit)).await.0, StatusCode::OK);
        let long = json!({"name": "x", "subject": "s".repeat(201), "body": "b"});
        assert_eq!(app.call(&owner, Method::POST, "/api/templates", Some(long)).await.0, StatusCode::BAD_REQUEST);
        let (_, list) = app.call(&ravi, Method::GET, "/api/templates", None).await;
        assert_eq!(list.as_array().unwrap().len(), 2, "the default template plus the new one");
    }
}
