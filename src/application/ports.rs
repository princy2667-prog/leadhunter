//! Interfaces the application needs from the outside world (implemented in `infrastructure`).

use std::path::PathBuf;

use std::collections::BTreeMap;

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;

use crate::domain::job::{CrawlJob, JobStatus};
use crate::domain::lead::{Lead, LeadStatus, Priority};
use crate::domain::listing::BusinessListing;
use crate::domain::site::SiteFailure;
use crate::domain::team::{AccessRequest, Activity, ActivityKind, CallOutcome, EmailTemplate, RequestStatus, Role, User};

/// The site refused us (CAPTCHA / "unusual traffic"). The crawl stops instead of retrying.
#[derive(Debug, Clone)]
pub struct Blocked(pub String);

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Blocked {}

/// Finds businesses (Google Maps today; the Places API could plug in here later).
#[async_trait]
pub trait LeadSource: Send + Sync {
    /// Returns place URLs for "<niche> in <city>", at most `limit`.
    async fn search(&self, niche: &str, city: &str, limit: usize) -> Result<Vec<String>>;
    /// Reads one place's listing.
    async fn details(&self, place_url: &str) -> Result<BusinessListing>;
}

#[derive(Debug, Clone)]
pub struct PageCapture {
    pub final_url: String,
    pub html: String,
    pub load_ms: u64,
}

#[derive(Debug, Clone)]
pub struct SitePages {
    pub home: PageCapture,
    pub contact: Option<PageCapture>,
    /// The About page, read only when home and contact pages had no email.
    pub about: Option<PageCapture>,
}

/// What a plain request found when the browser could not load a site.
#[derive(Debug, Clone)]
pub enum SiteCheck {
    /// The site answers (just slowly, or not to the browser): its raw home page.
    Works(PageCapture),
    Broken(SiteFailure),
}

/// Loads a business website (home, contact and about pages).
#[async_trait]
pub trait SiteFetcher: Send + Sync {
    async fn fetch(&self, url: &str) -> Result<SitePages>;

    /// Second opinion after `fetch` fails: is the site really broken, and how?
    async fn diagnose(&self, _url: &str) -> SiteCheck {
        SiteCheck::Broken(SiteFailure::NoAnswer)
    }
}

#[derive(Debug, Clone, Default)]
pub struct LeadFilter {
    pub job_id: Option<String>,
    pub has_website: Option<bool>,
    pub priority: Option<Priority>,
    pub status: Option<LeadStatus>,
    pub search: Option<String>,
    /// Leads in the shared pool or assigned to this user.
    pub visible_to: Option<i64>,
    pub assigned_to: Option<i64>,
    /// Leads whose follow-up date is on or before this day.
    pub follow_up_by: Option<NaiveDate>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stats {
    pub total: i64,
    pub no_website: i64,
    pub meta_needed: i64,
    pub hot: i64,
    pub contacted: i64,
    pub won: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedLead {
    pub id: i64,
    /// False when the business was already saved, by this crawl or an earlier one.
    pub new: bool,
}

pub trait LeadRepository: Send + Sync {
    fn create_job(&self, job: &CrawlJob) -> Result<()>;
    fn set_job_status(&self, id: &str, status: JobStatus, error: Option<&str>) -> Result<()>;
    fn set_job_progress(&self, id: &str, found: u32, processed: u32) -> Result<()>;
    fn finish_job(&self, id: &str, excel_path: &str) -> Result<()>;
    /// Marks jobs left queued/running by a previous run as failed. Returns how many.
    fn fail_unfinished_jobs(&self) -> Result<usize>;
    fn get_job(&self, id: &str) -> Result<Option<CrawlJob>>;
    fn list_jobs(&self) -> Result<Vec<CrawlJob>>;
    /// Saves a crawled lead. A business is stored once, by its Google Maps place: finding it again
    /// (in this crawl or a later one) refreshes its listing and analysis, links it to this crawl, and keeps
    /// everything the team did with it (status, notes, owner, follow-up).
    fn save_lead(&self, lead: &Lead) -> Result<SavedLead>;
    /// Leads analysed by an older version of the rules than `version`.
    fn leads_to_rescore(&self, version: u32) -> Result<Vec<Lead>>;
    /// Stores a lead's re-run analysis (score, reasons, website type...) and marks it as `version`.
    fn save_analysis(&self, lead: &Lead, version: u32) -> Result<()>;
    fn get_lead(&self, id: i64) -> Result<Option<Lead>>;
    fn list_leads(&self, filter: &LeadFilter) -> Result<Vec<Lead>>;
    /// Returns false when no lead has this id.
    /// Totals over every lead, or only those assigned to one user.
    fn stats(&self, assigned_to: Option<i64>) -> Result<Stats>;
}

/// Writes the per-run Excel workbook.
pub trait ReportWriter: Send + Sync {
    fn write(&self, job: &CrawlJob, leads: &[Lead]) -> Result<PathBuf>;
}

/// An action to add to the activity log.
#[derive(Debug, Clone)]
pub struct NewActivity<'a> {
    pub user_id: Option<i64>,
    pub lead_id: Option<i64>,
    pub kind: ActivityKind,
    pub detail: &'a str,
}

#[derive(Debug, Clone, Default)]
pub struct ActivityFilter {
    pub user_id: Option<i64>,
    pub kind: Option<ActivityKind>,
    pub lead_id: Option<i64>,
    /// Local dates, inclusive.
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    /// 0 means the default of 1000.
    pub limit: u32,
}

/// Users, sessions, the activity log and email templates.
/// Every method that changes something records its activity in the same transaction.
pub trait TeamRepository: Send + Sync {
    /// Fails with "username taken" on a duplicate (case-insensitive). Records `user_created`.
    fn create_user(&self, username: &str, display_name: &str, role: Role, password_hash: &str, by: Option<i64>) -> Result<User>;
    /// User, password hash, failed logins in a row, locked-until.
    fn find_login(&self, username: &str) -> Result<Option<(User, String, u32, Option<DateTime<Utc>>)>>;
    /// One more failed login, counted atomically. Returns the lock end time when the account is (now) locked;
    /// a failure during a lock changes nothing.
    fn record_login_failure(&self, user_id: i64, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>>;
    fn set_login_failures(&self, user_id: i64, failed: u32, locked_until: Option<DateTime<Utc>>) -> Result<()>;
    fn list_users(&self) -> Result<Vec<User>>;
    fn get_user(&self, id: i64) -> Result<Option<User>>;
    /// Deactivating ends the user's sessions and records `user_disabled`. False when no such user.
    fn set_user_active(&self, id: i64, active: bool, by: i64) -> Result<bool>;
    /// Ends the user's sessions and records `password_reset`. False when no such user.
    fn set_password(&self, id: i64, password_hash: &str, by: i64) -> Result<bool>;
    fn create_session(&self, token_hash: &str, user_id: i64, expires_at: DateTime<Utc>) -> Result<()>;
    /// `None` when the session is unknown, expired, or its user is inactive.
    fn session_user(&self, token_hash: &str, now: DateTime<Utc>) -> Result<Option<User>>;
    fn delete_session(&self, token_hash: &str) -> Result<()>;
    fn record(&self, activity: &NewActivity) -> Result<()>;
    /// Newest first.
    fn list_activity(&self, filter: &ActivityFilter) -> Result<Vec<Activity>>;
    fn list_templates(&self) -> Result<Vec<EmailTemplate>>;
    fn get_template(&self, id: i64) -> Result<Option<EmailTemplate>>;
    /// Creates (`id` None) or updates a template. Records `template_saved`.
    fn save_template(&self, id: Option<i64>, name: &str, subject: &str, body: &str, by: i64) -> Result<EmailTemplate>;

    /// Takes a lead from the shared pool. Atomic: of two simultaneous claims exactly one wins.
    fn claim_lead(&self, lead_id: i64, user_id: i64) -> Result<ClaimResult>;
    /// Puts a lead back in the pool (and clears its follow-up). False when it was not assigned.
    fn release_lead(&self, lead_id: i64, by: i64) -> Result<bool>;
    /// Admin: give a lead to someone, or back to the pool with `None`. False when no such lead.
    fn assign_lead(&self, lead_id: i64, to: Option<i64>, by: i64) -> Result<bool>;
    /// Changes status and/or notes, logging each value that actually changed. False when no such lead.
    fn update_lead_as(&self, lead_id: i64, by: i64, status: Option<LeadStatus>, notes: Option<&str>) -> Result<bool>;
    /// Records a finished call, sets or clears the follow-up date and moves the status on.
    fn log_call(&self, lead_id: i64, by: i64, outcome: CallOutcome, note: &str, follow_up_on: Option<NaiveDate>) -> Result<()>;
    /// One row per active user for local days `from..=to`, people with no activity included.
    fn summary(&self, from: NaiveDate, to: NaiveDate) -> Result<Vec<EmployeeSummary>>;

    /// Saves a request for an account. Records `access_requested`.
    fn create_access_request(&self, req: &NewAccessRequest) -> Result<AccessRequest>;
    /// Requests from this IP address since `since`, to slow down spam.
    fn count_access_requests_from(&self, ip: &str, since: DateTime<Utc>) -> Result<u32>;
    /// Newest first; all statuses when `status` is `None`.
    fn list_access_requests(&self, status: Option<RequestStatus>) -> Result<Vec<AccessRequest>>;
    /// Creates the account and marks the request approved, in one transaction.
    /// Fails with "username taken", or "request already decided" when it is not pending.
    /// `None` when there is no such request.
    fn approve_access_request(&self, id: i64, username: &str, display_name: &str, role: Role, password_hash: &str, by: i64)
        -> Result<Option<User>>;
    /// False when there is no such pending request.
    fn reject_access_request(&self, id: i64, by: i64) -> Result<bool>;
}

/// What a visitor typed on the "Request access" form.
#[derive(Debug, Clone)]
pub struct NewAccessRequest<'a> {
    pub name: &'a str,
    pub phone: &'a str,
    pub email: &'a str,
    pub message: &'a str,
    pub ip: &'a str,
}

/// What one person did over a date range, for the Admin's monitor.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EmployeeSummary {
    pub user: User,
    pub calls: u32,
    pub calls_by_outcome: BTreeMap<String, u32>,
    pub emails_sent: u32,
    pub emails_failed: u32,
    pub claimed: u32,
    /// Leads moved to interested / won during the range.
    pub interested: u32,
    pub won: u32,
    /// Latest activity of any kind, at any time.
    pub last_active: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimResult {
    Claimed,
    AlreadyYours,
    /// Someone else holds this lead; their display name.
    TakenBy(String),
    /// Someone else holds another lead for the same Google Maps place.
    DuplicateTakenBy(String),
    NotFound,
}

/// Sends email from the company mailbox.
#[async_trait]
pub trait Mailer: Send + Sync {
    async fn send(&self, to: &str, subject: &str, body: &str, reply_to: Option<&str>) -> Result<()>;
    /// The address mail is sent from, shown to employees.
    fn from_address(&self) -> &str;
}
