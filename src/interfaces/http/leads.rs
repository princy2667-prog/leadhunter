//! Lead routes: the shared pool, claiming, working a lead, and its timeline.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use chrono::Local;
use serde::{Deserialize, Serialize};

use super::auth::{require_admin, CurrentUser};
use super::{ApiError, AppState};
use crate::application::contact::whatsapp_link;
use crate::application::ports::{ActivityFilter, ClaimResult, LeadFilter, NewActivity};
use crate::domain::lead::{Lead, LeadStatus, Priority};
use crate::domain::team::{Activity, ActivityKind, CallOutcome, User};

type ApiResult<T> = Result<T, ApiError>;

/// Who may change a lead, call it, email it or read its timeline: the Admin, or the employee holding it.
pub fn can_work(user: &User, lead: &Lead) -> bool {
    user.is_admin() || lead.assigned_to == Some(user.id)
}

/// Loads a lead the user may work on: 404 when missing, 403 when it isn't theirs.
pub fn workable_lead(s: &AppState, user: &CurrentUser, id: i64) -> ApiResult<Lead> {
    let lead = s.repo.get_lead(id)?.ok_or_else(|| ApiError::not_found("No such lead"))?;
    if can_work(&user.0, &lead) {
        Ok(lead)
    } else if lead.assigned_to.is_none() {
        Err(ApiError::forbidden("Claim this lead first"))
    } else {
        Err(ApiError::forbidden("This lead belongs to someone else"))
    }
}

/// A lead as the dashboard gets it: every lead field plus a ready WhatsApp link for mobiles.
#[derive(Serialize)]
pub struct LeadView {
    #[serde(flatten)]
    lead: Lead,
    whatsapp_url: Option<String>,
}

impl From<Lead> for LeadView {
    fn from(lead: Lead) -> Self {
        let whatsapp_url = lead.listing.phone.as_deref().and_then(whatsapp_link);
        Self { lead, whatsapp_url }
    }
}

#[derive(Deserialize)]
pub struct LeadQuery {
    job_id: Option<String>,
    has_website: Option<String>,
    priority: Option<String>,
    status: Option<String>,
    q: Option<String>,
    mine: Option<String>,
    follow_up: Option<String>,
    assigned_to: Option<i64>,
}

fn non_empty(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub async fn list_leads(State(s): State<AppState>, user: CurrentUser, Query(q): Query<LeadQuery>) -> ApiResult<Json<Vec<LeadView>>> {
    let has_website = match non_empty(q.has_website).as_deref() {
        None => None,
        Some("yes" | "true") => Some(true),
        Some("no" | "false") => Some(false),
        Some(_) => return Err(ApiError::bad_request("has_website must be yes or no")),
    };
    let mine = matches!(non_empty(q.mine).as_deref(), Some("1" | "true" | "yes"));
    let follow_up_by = match non_empty(q.follow_up).as_deref() {
        None => None,
        Some("today") => Some(Local::now().date_naive()),
        Some(_) => return Err(ApiError::bad_request("follow_up must be today")),
    };
    let admin = user.0.is_admin();
    let filter = LeadFilter {
        job_id: non_empty(q.job_id),
        has_website,
        priority: non_empty(q.priority).map(|p| Priority::parse(&p).ok_or_else(|| ApiError::bad_request("Unknown priority"))).transpose()?,
        status: non_empty(q.status).map(|p| LeadStatus::parse(&p).ok_or_else(|| ApiError::bad_request("Unknown status"))).transpose()?,
        search: non_empty(q.q),
        visible_to: (!admin).then_some(user.id()),
        assigned_to: if mine || follow_up_by.is_some() && !admin { Some(user.id()) } else if admin { q.assigned_to } else { None },
        follow_up_by,
    };
    Ok(Json(s.repo.list_leads(&filter)?.into_iter().map(LeadView::from).collect()))
}

#[derive(Deserialize)]
pub struct LeadUpdate {
    status: Option<String>,
    notes: Option<String>,
}

pub async fn update_lead(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(body): Json<LeadUpdate>) -> ApiResult<StatusCode> {
    let status = body
        .status
        .as_deref()
        .map(|st| LeadStatus::parse(st).ok_or_else(|| ApiError::bad_request("Status must be new, contacted, interested, won or lost")))
        .transpose()?;
    if body.notes.as_deref().is_some_and(|n| n.chars().count() > 2000) {
        return Err(ApiError::bad_request("Notes must be at most 2000 characters"));
    }
    workable_lead(&s, &user, id)?;
    if s.team.update_lead_as(id, user.id(), status, body.notes.as_deref())? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("No such lead"))
    }
}

pub async fn claim(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> ApiResult<Json<LeadView>> {
    match s.team.claim_lead(id, user.id())? {
        ClaimResult::Claimed | ClaimResult::AlreadyYours => {}
        ClaimResult::TakenBy(name) => return Err(ApiError::conflict(format!("Already claimed by {name}"))),
        ClaimResult::DuplicateTakenBy(name) => {
            return Err(ApiError::conflict(format!("{name} is already working this business from another search")))
        }
        ClaimResult::NotFound => return Err(ApiError::not_found("No such lead")),
    }
    Ok(Json(s.repo.get_lead(id)?.ok_or_else(|| ApiError::not_found("No such lead"))?.into()))
}

pub async fn release(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    let lead = workable_lead(&s, &user, id)?;
    if lead.assigned_to.is_some() {
        s.team.release_lead(id, user.id())?;
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Assign {
    user_id: Option<i64>,
}

pub async fn assign(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(body): Json<Assign>) -> ApiResult<StatusCode> {
    require_admin(&user)?;
    if let Some(to) = body.user_id {
        match s.team.get_user(to)? {
            Some(u) if u.active => {}
            _ => return Err(ApiError::bad_request("Pick an active team member")),
        }
    }
    if s.team.assign_lead(id, body.user_id, user.id())? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::not_found("No such lead"))
    }
}

pub async fn call_started(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> ApiResult<StatusCode> {
    let lead = workable_lead(&s, &user, id)?;
    let detail = lead.listing.phone.unwrap_or_default();
    s.team.record(&NewActivity { user_id: Some(user.id()), lead_id: Some(id), kind: ActivityKind::CallStarted, detail: &detail })?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct CallLog {
    outcome: String,
    #[serde(default)]
    note: String,
    follow_up_on: Option<String>,
}

/// Checks a call log: a known outcome, a note of at most 2000 characters, and for
/// `call_back` a follow-up date that is today or later (server-local).
fn validate_call(body: &CallLog, today: chrono::NaiveDate) -> Result<(CallOutcome, Option<chrono::NaiveDate>), String> {
    let outcome = CallOutcome::parse(&body.outcome)
        .ok_or("Outcome must be interested, not_interested, no_answer, busy, wrong_number or call_back")?;
    if body.note.chars().count() > 2000 {
        return Err("The call note must be at most 2000 characters".into());
    }
    let date = match body.follow_up_on.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        Some(d) => Some(d.parse::<chrono::NaiveDate>().map_err(|_| "The follow-up date must look like 2026-12-31")?),
        None => None,
    };
    if outcome == CallOutcome::CallBack {
        match date {
            None => return Err("Pick a date to call back".into()),
            Some(d) if d < today => return Err("The call-back date can't be in the past".into()),
            _ => {}
        }
    }
    Ok((outcome, date))
}

pub async fn log_call(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>, Json(body): Json<CallLog>) -> ApiResult<StatusCode> {
    let (outcome, date) = validate_call(&body, Local::now().date_naive()).map_err(ApiError::bad_request)?;
    workable_lead(&s, &user, id)?;
    s.team.log_call(id, user.id(), outcome, body.note.trim(), date)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn timeline(State(s): State<AppState>, user: CurrentUser, Path(id): Path<i64>) -> ApiResult<Json<Vec<Activity>>> {
    workable_lead(&s, &user, id)?;
    Ok(Json(s.team.list_activity(&ActivityFilter { lead_id: Some(id), limit: 500, ..Default::default() })?))
}

#[cfg(test)]
mod tests {
    use axum::http::{Method, StatusCode};
    use serde_json::{json, Value};

    use super::super::test_support::TestApp;
    use crate::domain::team::Role;

    fn names(v: &Value) -> Vec<&str> {
        v.as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect()
    }

    #[tokio::test]
    async fn employee_sees_pool_and_own_only() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        let ids = app.leads(&[("Alpha", None, None), ("Beta", None, None), ("Gamma", None, None)]);
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{}/claim", ids[0]), None).await.0, StatusCode::OK);
        assert_eq!(app.call(&sita, Method::POST, &format!("/api/leads/{}/claim", ids[1]), None).await.0, StatusCode::OK);

        let (_, list) = app.call(&ravi, Method::GET, "/api/leads", None).await;
        assert_eq!(names(&list), ["Alpha", "Gamma"], "pool + own, never Sita's");
        assert_eq!(list[0]["assigned_name"], "RAVI");
        let (_, mine) = app.call(&ravi, Method::GET, "/api/leads?mine=1", None).await;
        assert_eq!(names(&mine), ["Alpha"]);
        let (_, all) = app.call(&app.login("owner", Role::Admin).await.1, Method::GET, "/api/leads", None).await;
        assert_eq!(names(&all).len(), 3, "the Admin sees everything");
    }

    #[tokio::test]
    async fn second_claim_conflicts() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        let uri = format!("/api/leads/{id}/claim");
        let (first, second) = tokio::join!(app.call(&ravi, Method::POST, &uri, None), app.call(&sita, Method::POST, &uri, None));
        let mut statuses = [first.0, second.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT], "exactly one wins");
        let (status, err) = app.call(&sita, Method::POST, &uri, None).await;
        if status == StatusCode::CONFLICT {
            assert!(err["error"].as_str().unwrap().starts_with("Already claimed by "));
        }
        assert_eq!(app.call(&ravi, Method::POST, "/api/leads/999/claim", None).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn duplicate_place_claimed_elsewhere_is_refused() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        // Two crawls found the same clinic: two leads, one Google Maps place.
        let first = app.leads(&[("Smile", None, None)])[0];
        let second = app.leads(&[("Smile", None, None)])[0];
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{first}/claim"), None).await.0, StatusCode::OK);
        let (status, err) = app.call(&sita, Method::POST, &format!("/api/leads/{second}/claim"), None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(err["error"], "RAVI is already working this business from another search");
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{second}/claim"), None).await.0, StatusCode::OK, "same person may");
    }

    #[tokio::test]
    async fn employee_cannot_touch_others_lead() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;

        let patch = app.call(&sita, Method::PATCH, &format!("/api/leads/{id}"), Some(json!({"notes": "mine now"}))).await;
        assert_eq!(patch.0, StatusCode::FORBIDDEN);
        assert_eq!(app.call(&sita, Method::GET, &format!("/api/leads/{id}/timeline"), None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(app.call(&sita, Method::POST, &format!("/api/leads/{id}/release"), None).await.0, StatusCode::FORBIDDEN);
        assert_eq!(app.call(&sita, Method::POST, &format!("/api/leads/{id}/assign"), Some(json!({"user_id": null}))).await.0, StatusCode::FORBIDDEN);
        // Unclaimed leads can't be worked either: claim first.
        let pool = app.leads(&[("Pool", None, None)])[0];
        assert_eq!(app.call(&sita, Method::PATCH, &format!("/api/leads/{pool}"), Some(json!({"status": "won"}))).await.0, StatusCode::FORBIDDEN);

        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{id}/release"), None).await.0, StatusCode::NO_CONTENT);
        assert_eq!(app.call(&sita, Method::POST, &format!("/api/leads/{id}/claim"), None).await.0, StatusCode::OK, "released leads return to the pool");
    }

    #[tokio::test]
    async fn admin_reassigns_and_timeline_shows_it() {
        let app = TestApp::new();
        let (_, owner) = app.login("owner", Role::Admin).await;
        let (ravi_user, ravi) = app.login("ravi", Role::Employee).await;
        let (sita_user, _) = app.login("sita", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        let (status, _) = app.call(&owner, Method::POST, &format!("/api/leads/{id}/assign"), Some(json!({"user_id": sita_user.id}))).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(app.call(&ravi, Method::GET, &format!("/api/leads/{id}/timeline"), None).await.0, StatusCode::FORBIDDEN, "no longer Ravi's");
        let bad = app.call(&owner, Method::POST, &format!("/api/leads/{id}/assign"), Some(json!({"user_id": 999}))).await;
        assert_eq!(bad.0, StatusCode::BAD_REQUEST);

        let (_, timeline) = app.call(&owner, Method::GET, &format!("/api/leads/{id}/timeline"), None).await;
        let kinds: Vec<&str> = timeline.as_array().unwrap().iter().map(|a| a["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["lead_reassigned", "lead_claimed"], "newest first");
        assert_eq!(timeline[0]["detail"], "RAVI → SITA");
        assert_eq!(timeline[1]["user_id"], ravi_user.id);
    }

    #[tokio::test]
    async fn status_change_logs_old_and_new() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        let uri = format!("/api/leads/{id}");
        assert_eq!(app.call(&ravi, Method::PATCH, &uri, Some(json!({"status": "contacted", "notes": "spoke to owner"}))).await.0, StatusCode::NO_CONTENT);
        app.call(&ravi, Method::PATCH, &uri, Some(json!({"status": "contacted", "notes": "spoke to owner"}))).await; // no change: no log

        let (_, timeline) = app.call(&ravi, Method::GET, &format!("{uri}/timeline"), None).await;
        let entries: Vec<(&str, &str)> = timeline.as_array().unwrap().iter().map(|a| (a["kind"].as_str().unwrap(), a["detail"].as_str().unwrap())).collect();
        assert_eq!(entries[..2], [("note_changed", "spoke to owner"), ("status_changed", "new → contacted")]);
        assert_eq!(entries.len(), 3, "claim + status + note, nothing for the repeat");
    }

    #[tokio::test]
    async fn call_back_sets_follow_up_and_list_filter_finds_it() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let ids = app.leads(&[("Alpha", None, Some("9898544320")), ("Beta", None, None)]);
        for id in &ids {
            app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        }
        let today = chrono::Local::now().date_naive();
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{}/call-started", ids[0]), None).await.0, StatusCode::NO_CONTENT);
        let body = json!({"outcome": "call_back", "note": "owner busy, call after lunch", "follow_up_on": today.to_string()});
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{}/calls", ids[0]), Some(body)).await.0, StatusCode::NO_CONTENT);
        let later = json!({"outcome": "call_back", "note": "", "follow_up_on": (today + chrono::Duration::days(3)).to_string()});
        app.call(&ravi, Method::POST, &format!("/api/leads/{}/calls", ids[1]), Some(later)).await;

        let (_, due) = app.call(&ravi, Method::GET, "/api/leads?follow_up=today", None).await;
        assert_eq!(names(&due), ["Alpha"], "only what is due today or earlier");
        assert_eq!(due[0]["follow_up_on"], today.to_string());
        assert_eq!(due[0]["status"], "contacted", "a first call moves new → contacted");

        let (_, timeline) = app.call(&ravi, Method::GET, &format!("/api/leads/{}/timeline", ids[0]), None).await;
        let kinds: Vec<&str> = timeline.as_array().unwrap().iter().map(|a| a["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["status_changed", "call_logged", "call_started", "lead_claimed"]);
        assert_eq!(timeline[1]["detail"], "call_back: owner busy, call after lunch");

        // Any other outcome clears the follow-up.
        app.call(&ravi, Method::POST, &format!("/api/leads/{}/calls", ids[0]), Some(json!({"outcome": "no_answer", "note": ""}))).await;
        let (_, due) = app.call(&ravi, Method::GET, "/api/leads?follow_up=today", None).await;
        assert!(names(&due).is_empty());
    }

    #[tokio::test]
    async fn call_back_needs_future_date() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        let uri = format!("/api/leads/{id}/calls");
        let yesterday = (chrono::Local::now().date_naive() - chrono::Duration::days(1)).to_string();
        for body in [
            json!({"outcome": "call_back", "note": ""}),
            json!({"outcome": "call_back", "note": "", "follow_up_on": yesterday}),
            json!({"outcome": "call_back", "note": "", "follow_up_on": "next week"}),
            json!({"outcome": "maybe", "note": ""}),
            json!({"outcome": "busy", "note": "x".repeat(2001)}),
        ] {
            let (status, err) = app.call(&ravi, Method::POST, &uri, Some(body.clone())).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert!(err["error"].is_string());
        }
    }

    #[tokio::test]
    async fn not_interested_marks_lost() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let ids = app.leads(&[("Alpha", None, None), ("Beta", None, None)]);
        for (id, outcome) in ids.iter().zip(["not_interested", "interested"]) {
            app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
            let (status, _) = app.call(&ravi, Method::POST, &format!("/api/leads/{id}/calls"), Some(json!({"outcome": outcome, "note": ""}))).await;
            assert_eq!(status, StatusCode::NO_CONTENT);
        }
        let (_, mine) = app.call(&ravi, Method::GET, "/api/leads?mine=1", None).await;
        let statuses: Vec<&str> = mine.as_array().unwrap().iter().map(|l| l["status"].as_str().unwrap()).collect();
        assert_eq!(statuses, ["lost", "interested"]);
    }

    #[tokio::test]
    async fn call_needs_claim() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{id}/call-started"), None).await.0, StatusCode::FORBIDDEN);
        let (status, err) = app.call(&ravi, Method::POST, &format!("/api/leads/{id}/calls"), Some(json!({"outcome": "busy", "note": ""}))).await;
        assert_eq!((status, err["error"].as_str()), (StatusCode::FORBIDDEN, Some("Claim this lead first")));
    }

    #[tokio::test]
    async fn lead_json_has_whatsapp_url() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        app.leads(&[("Mobile", None, Some("+91 98985 44320")), ("Landline", None, Some("0261 245 6789"))]);
        let (_, list) = app.call(&ravi, Method::GET, "/api/leads", None).await;
        assert_eq!(list[0]["whatsapp_url"], "https://wa.me/919898544320");
        assert_eq!(list[1]["whatsapp_url"], Value::Null);
        assert_eq!(list[0]["name"], "Mobile", "lead fields stay at the top level");
    }

    #[tokio::test]
    async fn duplicate_check_uses_place_id() {
        use crate::application::analyzer::build_lead;
        use crate::application::ports::LeadRepository;
        use crate::domain::job::CrawlJob;
        use crate::domain::listing::BusinessListing;
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let (_, sita) = app.login("sita", Role::Employee).await;
        // The same clinic found by two searches: same place id, different text around it.
        let urls = [
            "https://www.google.com/maps/place/Smile/data=!4m7!3m6!1s0x3be04d3c084cb5a3:0x67652ced4841c900!8m2!3d21.19!4d72.79",
            "https://www.google.com/maps/place/Smile+Dental+Clinic/data=!4m7!3m6!1s0x3be04d3c084cb5a3:0x67652ced4841c900!8m2!3d21.1957!4d72.7977",
        ];
        let ids: Vec<i64> = urls
            .iter()
            .map(|url| {
                let job = CrawlJob::new("dentist", "Surat", 5);
                app.repo.create_job(&job).unwrap();
                let listing = BusinessListing { name: "Smile".into(), maps_url: url.to_string(), ..Default::default() };
                app.repo.insert_lead(&build_lead(&job.id, listing, None, &[])).unwrap().unwrap()
            })
            .collect();
        assert_eq!(app.call(&ravi, Method::POST, &format!("/api/leads/{}/claim", ids[0]), None).await.0, StatusCode::OK);
        assert_eq!(app.call(&sita, Method::POST, &format!("/api/leads/{}/claim", ids[1]), None).await.0, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn call_keeps_won() {
        let app = TestApp::new();
        let (_, ravi) = app.login("ravi", Role::Employee).await;
        let id = app.leads(&[("Alpha", None, None)])[0];
        app.call(&ravi, Method::POST, &format!("/api/leads/{id}/claim"), None).await;
        app.call(&ravi, Method::PATCH, &format!("/api/leads/{id}"), Some(json!({"status": "won"}))).await;
        for outcome in ["interested", "not_interested", "no_answer"] {
            app.call(&ravi, Method::POST, &format!("/api/leads/{id}/calls"), Some(json!({"outcome": outcome, "note": "upsell"}))).await;
        }
        let (_, mine) = app.call(&ravi, Method::GET, "/api/leads?mine=1", None).await;
        assert_eq!(mine[0]["status"], "won", "a call to a customer never undoes the sale");
    }
}
