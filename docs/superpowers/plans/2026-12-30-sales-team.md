# LeadHunter Sales Team Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Logins for an Admin and sales employees, lead claiming, call and email logging, a full activity log, and an Admin monitor page, all in the existing LeadHunter app.

**Architecture:** Same Axum server and SQLite database. New domain types live in `domain/team.rs`. A new `TeamRepository` port is implemented on the existing `SqliteLeadRepository`, and every write that changes a lead also inserts its activity row in the same SQLite transaction. An auth extractor resolves the session cookie to a `CurrentUser` on every `/api` route. Email goes out through a `Mailer` port with an SMTP adapter (lettre).

**Tech Stack:** Rust 2021, axum 0.8, rusqlite 0.32, tokio. New crates: `argon2` (password hashes), `sha2` (session token hashes), `lettre` (SMTP: `tokio1-rustls-tls`, `builder`, `smtp-transport`), `rpassword` (admin prompt), `axum-extra` (`cookie` feature).

**Spec:** `docs/superpowers/specs/2026-12-30-sales-team-design.md`

## Global Constraints

- Roles: `admin`, `employee`. Sessions last **12 hours**. **5** failed logins in a row lock the account for **15 minutes**.
- Session cookie: name `lh_session`, `HttpOnly`, `SameSite=Strict`, `Path=/`, plus `Secure` when the request arrived over HTTPS (`X-Forwarded-Proto: https`).
- Passwords are stored only as Argon2 hashes. Session tokens are stored only as SHA-256 hex. The SMTP password is never logged, returned by the API, or stored in the database.
- SMTP settings come only from the env vars `SMTP_HOST`, `SMTP_PORT`, `SMTP_USER`, `SMTP_PASSWORD`, `SMTP_FROM`.
- Template placeholders: `{business}`, `{employee}`, `{improvements}`, `{why_website}`.
- Call outcomes: `interested`, `not_interested`, `no_answer`, `busy`, `wrong_number`, `call_back` (the last one requires a date).
- Activity kinds, exactly: `login, logout, login_failed, crawl_requested, lead_claimed, lead_released, lead_reassigned, call_started, call_logged, email_sent, email_failed, status_changed, note_changed, excel_downloaded, user_created, user_disabled, password_reset, template_saved`.
- "Today" and every date range use the server's **local** date (`chrono::Local`), not UTC.
- Existing `leads.db` files must open and migrate in place. Old leads become unclaimed.
- Not a git repository: there are no commit steps. Run `cargo test` at the end of every task.

## Review Focus

1. **An employee calls the API directly for a lead someone else claimed.** Every lead write and the timeline return 403. The list never includes another employee's leads. (Task 3 test `employee_cannot_touch_others_lead`.)
2. **Two employees claim the same lead at the same moment.** Exactly one wins, because the claim is a conditional `UPDATE … WHERE assigned_to IS NULL`. The other gets 409. (Task 3 test `second_claim_conflicts`.)
3. **The owner's existing `leads.db` from before this change.** It opens, gains the new columns and tables, and keeps every lead, now unclaimed. (Task 1 test `migrates_old_database`.)
4. **An employee is disabled while logged in.** Their next request gets 401. (Task 6 test `disabled_user_is_logged_out`.)
5. **Late-evening activity in India.** A call at 23:30 IST counts toward that day's totals and follow-ups, not the next UTC day. (Task 7 test `summary_uses_local_dates`.)

---

### Task 1: Team domain types and storage

**Files:**
- Create: `src/domain/team.rs`, `src/infrastructure/sqlite_team.rs`
- Modify: `src/domain/mod.rs`, `src/domain/lead.rs`, `src/domain/job.rs`, `src/application/ports.rs`, `src/infrastructure/sqlite_repo.rs`, `src/infrastructure/mod.rs`

**Interfaces:**
- Produces in `domain/team.rs` (all `Serialize`/`Deserialize`; enums use `str_enum!` with the snake_case names):
  - `enum Role { Admin, Employee }`
  - `struct User { id: i64, username: String, display_name: String, role: Role, active: bool, created_at: DateTime<Utc> }`
  - `enum ActivityKind { …the 18 kinds… }`
  - `struct Activity { id: i64, user_id: Option<i64>, username: Option<String>, lead_id: Option<i64>, lead_name: Option<String>, kind: ActivityKind, detail: String, created_at: DateTime<Utc> }`
  - `enum CallOutcome { Interested, NotInterested, NoAnswer, Busy, WrongNumber, CallBack }`
  - `struct EmailTemplate { id: i64, name: String, subject: String, body: String, updated_at: DateTime<Utc> }`
- `Lead` gains `assigned_to: Option<i64>`, `assigned_name: Option<String>`, `follow_up_on: Option<NaiveDate>`. `CrawlJob` gains `requested_by: Option<i64>`, which `CrawlJob::new` sets to `None`.
- `ports.rs` gains `struct NewActivity<'a> { user_id: Option<i64>, lead_id: Option<i64>, kind: ActivityKind, detail: &'a str }`, `struct ActivityFilter { user_id: Option<i64>, kind: Option<ActivityKind>, lead_id: Option<i64>, from: Option<NaiveDate>, to: Option<NaiveDate>, limit: u32 }`, and `trait TeamRepository: Send + Sync` with:
  - `create_user(&self, username: &str, display_name: &str, role: Role, password_hash: &str, by: Option<i64>) -> Result<User>`. It errors with "username taken" on a duplicate and records `user_created`.
  - `find_login(&self, username: &str) -> Result<Option<(User, String /*hash*/, u32 /*failed*/, Option<DateTime<Utc>> /*locked_until*/)>>`
  - `set_login_failures(&self, user_id: i64, failed: u32, locked_until: Option<DateTime<Utc>>) -> Result<()>`
  - `list_users(&self) -> Result<Vec<User>>`, `get_user(&self, id: i64) -> Result<Option<User>>`
  - `set_user_active(&self, id: i64, active: bool, by: i64) -> Result<bool>`. Deactivating deletes that user's sessions and records `user_disabled`.
  - `set_password(&self, id: i64, hash: &str, by: i64) -> Result<bool>`. Deletes that user's sessions and records `password_reset`.
  - `create_session(&self, token_hash: &str, user_id: i64, expires_at: DateTime<Utc>) -> Result<()>`, `session_user(&self, token_hash: &str, now: DateTime<Utc>) -> Result<Option<User>>` (returns `None` when expired or the user is inactive), `delete_session(&self, token_hash: &str) -> Result<()>`
  - `record(&self, a: &NewActivity) -> Result<()>`, `list_activity(&self, f: &ActivityFilter) -> Result<Vec<Activity>>` (newest first, with username and lead name joined)
  - `list_templates(&self) -> Result<Vec<EmailTemplate>>`, `get_template(&self, id: i64) -> Result<Option<EmailTemplate>>`, `save_template(&self, id: Option<i64>, name: &str, subject: &str, body: &str, by: i64) -> Result<EmailTemplate>` (records `template_saved`)
- Schema additions in `sqlite_repo.rs`. Table `users` has `username UNIQUE COLLATE NOCASE`, `password_hash`, `failed_logins`, `locked_until`. Table `sessions` has `token_hash PK`, `user_id`, `expires_at`. Table `activities` is indexed on `(user_id, created_at)` and `(lead_id)`. Table `email_templates`. Columns `leads.assigned_to`, `leads.follow_up_on` and `jobs.requested_by` are added through `fn migrate(conn)`, which checks `PRAGMA table_info` before each `ALTER TABLE`.

- [ ] **Step 1: Write failing tests in `sqlite_team.rs`:** `migrates_old_database` builds a file DB with the *old* `SCHEMA` text (copy it into the test), inserts one lead, reopens with `SqliteLeadRepository::open` and asserts the lead is still there with `assigned_to == None`. `users_sessions_and_lockout_fields` creates a user, gets a duplicate-username error, gets a session user back, gets `None` after `expires_at` and `None` after `set_user_active(false)`. `activity_is_recorded_and_filtered` records 3 activities for 2 users and filters by user and kind.
- [ ] **Step 2: Run `cargo test sqlite_team`.** Expected: compile errors (types missing).
- [ ] **Step 3: Implement the types, the schema, `migrate`, and `impl TeamRepository for SqliteLeadRepository`.** Extend `LEAD_COLS`, `lead_from_row` (LEFT JOIN users for `assigned_name`) and `JOB_COLS`.
- [ ] **Step 4: Run `cargo test`.** Expected: all pass, including the 37 existing tests.

### Task 2: Login, sessions and protected API

**Files:**
- Create: `src/application/auth.rs`, `src/interfaces/http/auth.rs`
- Modify: `Cargo.toml`, `src/application/mod.rs`, `src/interfaces/http/mod.rs`, `src/interfaces/http/handlers.rs`, `src/interfaces/cli.rs`, `src/app.rs`, `src/main.rs`

**Interfaces:**
- `application/auth.rs`:
  - `hash_password(pw: &str) -> Result<String>`, `verify_password(pw: &str, hash: &str) -> bool`, `new_token() -> String` (32 random bytes as hex), `token_hash(token: &str) -> String` (SHA-256 hex)
  - `fn login_state_after_failure(failed: u32, now: DateTime<Utc>) -> (u32, Option<DateTime<Utc>>)`: the 5th failure returns `(0, Some(now + 15 min))`
  - `validate_password(pw: &str) -> Result<(), String>`: at least 8 characters
- `AppState` gains `team: Arc<dyn TeamRepository>` and `mailer: Option<Arc<dyn Mailer>>` (`Mailer` comes from Task 5; use `None` until then).
- `http/auth.rs`: `struct CurrentUser(pub User)` implementing `FromRequestParts<AppState>` (401 `{"error":"Please log in"}` when missing), and `fn require_admin(u: &CurrentUser) -> Result<(), ApiError>` (403). `ApiError` gains `unauthorized`, `forbidden` and `conflict`.
- Routes: `POST /api/login {username,password}` → 200 with the user, plus `Set-Cookie`. A wrong password or unknown user gets 401 "Wrong username or password". A locked account gets 423 "Account locked, try again after HH:MM". `POST /api/logout` → 204 and clears the cookie. `GET /api/me` → the user. Every existing `/api/*` handler takes `CurrentUser`. `/` stays public.
- Records `login`, `logout` and `login_failed` (the detail holds the attempted username).
- CLI: `leadhunter create-admin --username <u> [--display-name <n>] [--data-dir data]` prompts twice with `rpassword` and refuses a mismatch or a short password. `serve` gains `--host` (default `127.0.0.1`).

- [ ] **Step 1: Write failing tests.** In `auth.rs`: `hash_roundtrip` and `fifth_failure_locks_for_15_minutes`. In `http/mod.rs`: `api_requires_login` (GET `/api/leads` without a cookie → 401) and `login_logout_flow` (wrong password → 401, right one → cookie, `/api/me` → username, logout → `/api/me` 401). Then `lockout_after_five_failures` (6th try with the correct password → 423). Change the existing API tests to log in through a helper `logged_in(app, role) -> String /*cookie*/` that creates the user directly in the repo.
- [ ] **Step 2: Run `cargo test`.** Expected: the new tests fail.
- [ ] **Step 3: Implement.** The extractor reads `lh_session` and calls `session_user(token_hash(..), Utc::now())`.
- [ ] **Step 4: Run `cargo test`.** Expected: all pass.

### Task 3: Claiming, scoped lead access, and the timeline

**Files:** Modify `src/application/ports.rs`, `src/infrastructure/sqlite_team.rs`, `src/interfaces/http/handlers.rs`, `src/interfaces/http/mod.rs`. Create `src/interfaces/http/leads.rs`, and move the lead handlers there.

**Interfaces:**
- `TeamRepository` adds:
  - `claim_lead(&self, lead_id: i64, user_id: i64) -> Result<ClaimResult>` where `enum ClaimResult { Claimed, AlreadyYours, TakenBy(String), DuplicateTakenBy(String), NotFound }`. The duplicate check is another lead with the same `maps_url` and a different `assigned_to`.
  - `release_lead(&self, lead_id: i64, user_id: i64) -> Result<bool>`
  - `assign_lead(&self, lead_id: i64, to: Option<i64>, by: i64) -> Result<bool>`
  - `update_lead_as(&self, lead_id: i64, by: i64, status: Option<LeadStatus>, notes: Option<&str>) -> Result<bool>`. Records `status_changed` ("new → contacted") and/or `note_changed` only when the value actually changes.
- `LeadFilter` gains `visible_to: Option<i64>` (unassigned OR assigned to this user), `assigned_to: Option<i64>`, `follow_up_by: Option<NaiveDate>` (`follow_up_on <= date`).
- Routes: `GET /api/leads` (employees always get `visible_to = me`; `?mine=1` → `assigned_to = me`; `?follow_up=today`; admins may pass `?assigned_to=<id>`), `PATCH /api/leads/{id}`, `POST /api/leads/{id}/claim` (409 with "Already claimed by <name>"), `POST /api/leads/{id}/release`, `POST /api/leads/{id}/assign {user_id|null}` (admin), `GET /api/leads/{id}/timeline` → `Vec<Activity>`.
- Access rule `fn can_work(user: &User, lead: &Lead) -> bool`: admin, or `lead.assigned_to == Some(user.id)`. PATCH, call, email and timeline require it. Claim requires the lead to be unassigned.

- [ ] **Step 1: Write failing tests:** `employee_sees_pool_and_own_only`, `second_claim_conflicts`, `duplicate_place_claimed_elsewhere_is_refused`, `employee_cannot_touch_others_lead` (PATCH, timeline and release all return 403), `admin_reassigns_and_timeline_shows_it`, `status_change_logs_old_and_new`.
- [ ] **Step 2: Run `cargo test`.** Expected: fail.
- [ ] **Step 3: Implement.** Claim runs `UPDATE leads SET assigned_to=?1 WHERE id=?2 AND assigned_to IS NULL` inside a transaction together with its activity insert.
- [ ] **Step 4: Run `cargo test`.** Expected: all pass.

### Task 4: Calls and follow-ups

**Files:** Modify `src/infrastructure/sqlite_team.rs`, `src/interfaces/http/leads.rs`, `src/application/ports.rs`

**Interfaces:**
- `TeamRepository::log_call(&self, lead_id: i64, by: i64, outcome: CallOutcome, note: &str, follow_up_on: Option<NaiveDate>) -> Result<()>` records `call_logged` with detail `"<outcome>: <note>"`. It sets `leads.follow_up_on` (cleared unless the outcome is `call_back`), and moves the status `new → contacted`, `interested → interested`, and `not_interested → lost`.
- Routes: `POST /api/leads/{id}/call-started` → 204 and records `call_started`. `POST /api/leads/{id}/calls {outcome, note, follow_up_on}`: `call_back` without a date, or with a date before today, → 400. A note over 2000 characters → 400.

- [ ] **Step 1: Write failing tests:** `call_back_sets_follow_up_and_list_filter_finds_it`, `call_back_needs_future_date`, `not_interested_marks_lost`, `call_needs_claim` (403 for an unclaimed lead).
- [ ] **Step 2–4:** Run (fail), implement, then run `cargo test` (pass).

### Task 5: Email sending and templates

**Files:**
- Create: `src/application/templates.rs`, `src/infrastructure/smtp_mailer.rs`
- Modify: `Cargo.toml`, `src/application/ports.rs`, `src/app.rs`, `src/interfaces/http/leads.rs`, `src/interfaces/http/mod.rs`

**Interfaces:**
- `ports.rs`: `#[async_trait] trait Mailer: Send + Sync { async fn send(&self, to: &str, subject: &str, body: &str, reply_to: Option<&str>) -> Result<()>; }`
- `smtp_mailer.rs`: `SmtpMailer::from_env() -> Result<Option<SmtpMailer>>` returns `Ok(None)` when `SMTP_HOST` is unset, and errors naming the missing variable when only some are set. It uses STARTTLS on port 587, and implicit TLS when `SMTP_PORT=465`.
- `templates.rs`: `render(text: &str, lead: &Lead, employee: &str) -> String`. `{improvements}` and `{why_website}` become "- " bullet lines (empty when there are none). Unknown `{…}` is left as written.
- Routes:
  - `GET /api/email-status` → `{configured: bool, from: Option<String>}`
  - Templates: `GET /api/templates`; `POST /api/templates` and `PUT /api/templates/{id}`, admin only, with name ≤ 100, subject ≤ 200 and body ≤ 10000 characters
  - `GET /api/leads/{id}/email-preview?template_id=` → `{to, subject, body}`
  - `POST /api/leads/{id}/email {subject, body}` needs `can_work` and a lead email (otherwise 400 "This lead has no email"). A subject with `\r` or `\n` gets 400. It sends with `reply_to = None`, records `email_sent` with detail `"To <addr>: <subject>"`, or `email_failed` with the error, then returns 502 `{"error":"Email failed: …"}`. A successful send moves the status `new → contacted`.
- Tests use `struct FakeMailer(Mutex<Vec<(String,String,String)>>)` and a variant that always errors.

- [ ] **Step 1: Write failing tests:** `render_fills_placeholders`, `from_env_none_when_unset`, `email_sends_and_logs`, `email_failure_is_logged_and_502`, `email_without_address_400`, `subject_newline_rejected`, `employee_cannot_edit_templates`.
- [ ] **Step 2–4:** Run (fail), implement, then run `cargo test` (pass). Seed one default template on first run when the table is empty: "Website for {business}".

### Task 6: Team management (Admin)

**Files:** Create `src/interfaces/http/team.rs`. Modify `src/interfaces/http/mod.rs`.

**Interfaces:**
- Routes, admin only:
  - `GET /api/users`
  - `POST /api/users {username, display_name, password, role}`: the username is 3–32 characters from `[a-zA-Z0-9._-]`, the password passes `validate_password`, and a duplicate gets 409
  - `PATCH /api/users/{id} {active?, password?}`: an admin can't deactivate themselves (400)

- [ ] **Step 1: Write failing tests:** `admin_creates_employee_who_can_log_in`, `employee_gets_403_on_team_routes`, `disabled_user_is_logged_out`, `password_reset_ends_sessions`, `admin_cannot_disable_self`.
- [ ] **Step 2–4:** Run (fail), implement, then run `cargo test` (pass).

### Task 7: Monitor page data and Excel export

**Files:** Create `src/interfaces/http/monitor.rs`. Modify `src/application/ports.rs`, `src/infrastructure/sqlite_team.rs`, `src/infrastructure/excel_report.rs`.

**Interfaces:**
- `TeamRepository::summary(&self, from: NaiveDate, to: NaiveDate) -> Result<Vec<EmployeeSummary>>` with `struct EmployeeSummary { user: User, calls: u32, calls_by_outcome: BTreeMap<String, u32>, emails_sent: u32, emails_failed: u32, claimed: u32, interested: u32, won: u32, last_active: Option<DateTime<Utc>> }`. One row per active user, including people with zero activity. Interested and won count `status_changed` activities into those statuses during the range.
- Date filtering converts the local `from` 00:00 and `to` 23:59:59 into UTC bounds with `chrono::Local`.
- `excel_report.rs`: `write_activity_report(path: &Path, summary: &[EmployeeSummary], feed: &[Activity]) -> Result<()>` writes two sheets: "Team Summary" and "Activity".
- Routes, admin only: `GET /api/monitor/summary?from=&to=` (defaults to today, and `from > to` gets 400), `GET /api/monitor/activity?user_id=&kind=&from=&to=` (limit 1000), `GET /api/monitor/export?from=&to=&user_id=` (xlsx download, records `excel_downloaded`).

- [ ] **Step 1: Write failing tests:** `summary_counts_per_employee` (2 employees with known activity), `summary_uses_local_dates` (insert an activity at `Local` 23:30 converted to UTC, query that local date, count 1), `employee_gets_403_on_monitor`, `export_has_both_sheets`.
- [ ] **Step 2–4:** Run (fail), implement, then run `cargo test` (pass).

### Task 8: Crawl ownership

**Files:** Modify `src/interfaces/http/handlers.rs`, `src/infrastructure/sqlite_repo.rs`

**Interfaces:**
- `POST /api/jobs` sets `requested_by = me` and records `crawl_requested` ("dentist in Surat, 30").
- `GET /api/jobs` includes `requested_by_name`.
- `GET /api/jobs/{id}/excel` is allowed for an admin or for whoever requested the crawl (otherwise 403), and records `excel_downloaded`.
- `GET /api/stats` stays as it is for admins. For employees it counts only their claimed leads.

- [ ] **Step 1: Write failing tests:** `crawl_records_requester`, `excel_only_for_requester_or_admin`.
- [ ] **Step 2–4:** Run (fail), implement, then run `cargo test` (pass).

### Task 9: Dashboard UI

**Files:** Modify `static/dashboard.html` (keep the single-file, no-build style and the existing CSS).

**Layout:**
- Not logged in: a centred login form only.
- Header: name, role and Log out.
- Tabs for everyone: **My leads** (claimed; follow-ups due today highlighted at the top), **Find leads** (the pool, with Claim buttons), **Crawls**.
- Admin-only tabs: **Monitor**, **Team**, **Templates**.
- Lead row on My leads: **Call** (`<a href="tel:…">`; the click POSTs `call-started`, then opens the outcome dialog), **Email** (disabled with a tooltip when there's no email or SMTP isn't configured; opens template picker → editable subject and body → Send), **WhatsApp** (the `wa.me` link from the existing helper, exposed as `whatsapp_url` on the Lead JSON), Status, Note (saved on blur), Release, and Details (the existing detail plus a **Timeline**).
- Monitor: from/to date inputs, a summary table (one row per employee), employee and kind filters for the feed, and Export Excel.
- Team: a user table with Disable/Enable, Reset password, and an Add user form.
- Templates: a list on the left and an editor on the right with the placeholder help text.
- Any 401 from fetch → show the login form.

- [ ] **Step 1:** Implement the page.
- [ ] **Step 2: Manual check in the browser pane.** Run `serve`, create an admin with `create-admin`, add one employee on the Team page, log in as the employee in a second tab, claim a lead, log a call-back outcome, and confirm the Admin's Monitor shows 1 claim and 1 call. Also confirm that a Network-tab request for another employee's lead gets 403.

### Task 10: Docs and final check

**Files:** Modify `README.md`

- [ ] **Step 1:** Add a "Team use" section: `create-admin`, `serve --host 0.0.0.0`, the SMTP env vars, the HTTPS requirement for internet use, and a one-line note that the activity log records employee actions.
- [ ] **Step 2:** Run `cargo test` and `cargo build --release`. Expected: all tests pass and there are no warnings.
