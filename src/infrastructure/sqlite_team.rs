//! SQLite storage for the sales team: users, sessions, activity log, email templates.

use anyhow::{bail, Result};
use chrono::{DateTime, Local, NaiveDate, TimeZone, Utc};
use rusqlite::{params, params_from_iter, Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior};

use super::sqlite_repo::{parse_time, ts, SqliteLeadRepository};
use crate::application::ports::{ActivityFilter, ClaimResult, EmployeeSummary, NewAccessRequest, NewActivity, TeamRepository};
use crate::domain::lead::LeadStatus;
use crate::domain::team::{AccessRequest, Activity, ActivityKind, CallOutcome, EmailTemplate, RequestStatus, Role, User};

const USER_COLS: &str = "id, username, display_name, role, active, created_at";

fn user_from_row(r: &Row) -> rusqlite::Result<User> {
    Ok(User {
        id: r.get(0)?,
        username: r.get(1)?,
        display_name: r.get(2)?,
        role: Role::parse(&r.get::<_, String>(3)?).unwrap_or(Role::Employee),
        active: r.get(4)?,
        created_at: parse_time(&r.get::<_, String>(5)?),
    })
}

fn template_from_row(r: &Row) -> rusqlite::Result<EmailTemplate> {
    Ok(EmailTemplate { id: r.get(0)?, name: r.get(1)?, subject: r.get(2)?, body: r.get(3)?, updated_at: parse_time(&r.get::<_, String>(4)?) })
}

/// Adds one line to the activity log, on whatever connection or transaction the caller holds.
pub(crate) fn insert_activity(conn: &Connection, a: &NewActivity) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO activities (user_id, lead_id, kind, detail, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![a.user_id, a.lead_id, a.kind.as_str(), a.detail, ts(Utc::now())],
    )?;
    Ok(())
}

/// The UTC instant where a local calendar day starts.
pub(crate) fn local_day_start(day: NaiveDate) -> DateTime<Utc> {
    let midnight = day.and_hms_opt(0, 0, 0).expect("midnight exists");
    Local
        .from_local_datetime(&midnight)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&midnight))
}

/// UTC bounds `[start, end)` covering local days `from..=to`, as stored-timestamp strings.
pub(crate) fn local_range(from: Option<NaiveDate>, to: Option<NaiveDate>) -> (Option<String>, Option<String>) {
    (
        from.map(|d| ts(local_day_start(d))),
        to.and_then(|d| d.succ_opt()).map(|d| ts(local_day_start(d))),
    )
}

fn display_name(conn: &Connection, user_id: i64) -> rusqlite::Result<String> {
    conn.query_row("SELECT display_name FROM users WHERE id = ?1", [user_id], |r| r.get(0))
}

fn is_unique_violation(e: &rusqlite::Error) -> bool {
    matches!(e, rusqlite::Error::SqliteFailure(f, _) if f.code == ErrorCode::ConstraintViolation)
}

/// Adds a user and records `user_created`, inside the caller's transaction.
fn insert_user(tx: &Connection, username: &str, display_name: &str, role: Role, password_hash: &str, by: Option<i64>) -> Result<User> {
    let inserted = tx.execute(
        "INSERT INTO users (username, display_name, role, password_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![username, display_name, role.as_str(), password_hash, ts(Utc::now())],
    );
    match inserted {
        Err(e) if is_unique_violation(&e) => bail!("username taken"),
        other => other?,
    };
    let id = tx.last_insert_rowid();
    let detail = format!("Created {username} ({})", role.as_str());
    insert_activity(tx, &NewActivity { user_id: by, lead_id: None, kind: ActivityKind::UserCreated, detail: &detail })?;
    Ok(tx.query_row(&format!("SELECT {USER_COLS} FROM users WHERE id = ?1"), [id], user_from_row)?)
}

const REQUEST_COLS: &str = "id, name, phone, email, message, status, created_at, decided_at, user_id";

fn request_from_row(r: &Row) -> rusqlite::Result<AccessRequest> {
    Ok(AccessRequest {
        id: r.get(0)?,
        name: r.get(1)?,
        phone: r.get(2)?,
        email: r.get(3)?,
        message: r.get(4)?,
        status: RequestStatus::parse(&r.get::<_, String>(5)?).unwrap_or(RequestStatus::Pending),
        created_at: parse_time(&r.get::<_, String>(6)?),
        decided_at: r.get::<_, Option<String>>(7)?.map(|t| parse_time(&t)),
        user_id: r.get(8)?,
    })
}

impl TeamRepository for SqliteLeadRepository {
    fn create_user(&self, username: &str, display_name: &str, role: Role, password_hash: &str, by: Option<i64>) -> Result<User> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let user = insert_user(&tx, username, display_name, role, password_hash, by)?;
        tx.commit()?;
        Ok(user)
    }

    fn find_login(&self, username: &str) -> Result<Option<(User, String, u32, Option<DateTime<Utc>>)>> {
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {USER_COLS}, password_hash, failed_logins, locked_until FROM users WHERE username = ?1"),
                [username],
                |r| Ok((user_from_row(r)?, r.get(6)?, r.get(7)?, r.get::<_, Option<String>>(8)?.map(|t| parse_time(&t)))),
            )
            .optional()?)
    }

    fn record_login_failure(&self, user_id: i64, now: DateTime<Utc>) -> Result<Option<DateTime<Utc>>> {
        use crate::application::auth::{LOCK_MINUTES, MAX_FAILED_LOGINS};
        let conn = self.conn();
        // One statement, so parallel failures can't overwrite each other or clear a lock.
        conn.execute(
            "UPDATE users SET
                failed_logins = CASE WHEN failed_logins + 1 >= ?1 THEN 0 ELSE failed_logins + 1 END,
                locked_until = CASE WHEN failed_logins + 1 >= ?1 THEN ?2 ELSE locked_until END
             WHERE id = ?3 AND (locked_until IS NULL OR locked_until <= ?4)",
            params![MAX_FAILED_LOGINS, ts(now + chrono::Duration::minutes(LOCK_MINUTES)), user_id, ts(now)],
        )?;
        let lock: Option<String> = conn.query_row("SELECT locked_until FROM users WHERE id = ?1", [user_id], |r| r.get(0))?;
        Ok(lock.map(|t| parse_time(&t)).filter(|t| *t > now))
    }

    fn set_login_failures(&self, user_id: i64, failed: u32, locked_until: Option<DateTime<Utc>>) -> Result<()> {
        self.conn().execute(
            "UPDATE users SET failed_logins = ?1, locked_until = ?2 WHERE id = ?3",
            params![failed, locked_until.map(ts), user_id],
        )?;
        Ok(())
    }

    fn list_users(&self) -> Result<Vec<User>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {USER_COLS} FROM users ORDER BY role, display_name COLLATE NOCASE"))?;
        let users = stmt.query_map([], user_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(users)
    }

    fn get_user(&self, id: i64) -> Result<Option<User>> {
        Ok(self.conn().query_row(&format!("SELECT {USER_COLS} FROM users WHERE id = ?1"), [id], user_from_row).optional()?)
    }

    fn set_user_active(&self, id: i64, active: bool, by: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(name): Option<String> = tx.query_row("SELECT username FROM users WHERE id = ?1", [id], |r| r.get(0)).optional()? else {
            return Ok(false);
        };
        tx.execute("UPDATE users SET active = ?1, failed_logins = 0, locked_until = NULL WHERE id = ?2", params![active, id])?;
        let (kind, detail) = if active {
            (ActivityKind::UserEnabled, format!("Enabled {name}"))
        } else {
            tx.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
            let held: Vec<i64> = {
                let mut stmt = tx.prepare("SELECT id FROM leads WHERE assigned_to = ?1")?;
                let ids = stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
                ids
            };
            tx.execute("UPDATE leads SET assigned_to = NULL, follow_up_on = NULL WHERE assigned_to = ?1", [id])?;
            let detail = format!("Back to the pool: {name} was disabled");
            for lead in held {
                insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead), kind: ActivityKind::LeadReleased, detail: &detail })?;
            }
            (ActivityKind::UserDisabled, format!("Disabled {name}"))
        };
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: None, kind, detail: &detail })?;
        tx.commit()?;
        Ok(true)
    }

    fn set_password(&self, id: i64, password_hash: &str, by: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(name): Option<String> = tx.query_row("SELECT username FROM users WHERE id = ?1", [id], |r| r.get(0)).optional()? else {
            return Ok(false);
        };
        tx.execute("UPDATE users SET password_hash = ?1, failed_logins = 0, locked_until = NULL WHERE id = ?2", params![password_hash, id])?;
        tx.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
        let detail = format!("Reset password for {name}");
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: None, kind: ActivityKind::PasswordReset, detail: &detail })?;
        tx.commit()?;
        Ok(true)
    }

    fn create_session(&self, token_hash: &str, user_id: i64, expires_at: DateTime<Utc>) -> Result<()> {
        let conn = self.conn();
        conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [ts(Utc::now())])?;
        conn.execute("INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)", params![token_hash, user_id, ts(expires_at)])?;
        Ok(())
    }

    fn session_user(&self, token_hash: &str, now: DateTime<Utc>) -> Result<Option<User>> {
        let cols = USER_COLS.split(", ").map(|c| format!("u.{c}")).collect::<Vec<_>>().join(", ");
        Ok(self
            .conn()
            .query_row(
                &format!("SELECT {cols} FROM sessions s JOIN users u ON u.id = s.user_id WHERE s.token_hash = ?1 AND s.expires_at > ?2 AND u.active = 1"),
                params![token_hash, ts(now)],
                user_from_row,
            )
            .optional()?)
    }

    fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.conn().execute("DELETE FROM sessions WHERE token_hash = ?1", [token_hash])?;
        Ok(())
    }

    fn record(&self, activity: &NewActivity) -> Result<()> {
        insert_activity(&self.conn(), activity)?;
        Ok(())
    }

    fn list_activity(&self, f: &ActivityFilter) -> Result<Vec<Activity>> {
        let mut sql = String::from(
            "SELECT a.id, a.user_id, u.username, a.lead_id, l.name, a.kind, a.detail, a.created_at
             FROM activities a LEFT JOIN users u ON u.id = a.user_id LEFT JOIN leads l ON l.id = a.lead_id WHERE 1 = 1",
        );
        let mut args: Vec<String> = Vec::new();
        if let Some(u) = f.user_id {
            sql.push_str(" AND a.user_id = ?");
            args.push(u.to_string());
        }
        if let Some(k) = f.kind {
            sql.push_str(" AND a.kind = ?");
            args.push(k.as_str().into());
        }
        if let Some(l) = f.lead_id {
            sql.push_str(" AND a.lead_id = ?");
            args.push(l.to_string());
        }
        let (start, end) = local_range(f.from, f.to);
        if let Some(start) = start {
            sql.push_str(" AND a.created_at >= ?");
            args.push(start);
        }
        if let Some(end) = end {
            sql.push_str(" AND a.created_at < ?");
            args.push(end);
        }
        let limit = if f.limit == 0 { 1000 } else { f.limit };
        sql.push_str(&format!(" ORDER BY a.created_at DESC, a.id DESC LIMIT {limit}"));
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(args.iter()), |r| {
                Ok(Activity {
                    id: r.get(0)?,
                    user_id: r.get(1)?,
                    username: r.get(2)?,
                    lead_id: r.get(3)?,
                    lead_name: r.get(4)?,
                    kind: ActivityKind::parse(&r.get::<_, String>(5)?).unwrap_or(ActivityKind::Login),
                    detail: r.get(6)?,
                    created_at: parse_time(&r.get::<_, String>(7)?),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn claim_lead(&self, lead_id: i64, user_id: i64) -> Result<ClaimResult> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((maps_url, holder)): Option<(String, Option<i64>)> =
            tx.query_row("SELECT maps_url, assigned_to FROM leads WHERE id = ?1", [lead_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?
        else {
            return Ok(ClaimResult::NotFound);
        };
        match holder {
            Some(h) if h == user_id => return Ok(ClaimResult::AlreadyYours),
            Some(h) => return Ok(ClaimResult::TakenBy(display_name(&tx, h)?)),
            None => {}
        }
        // Two searches can link one business with different URL text; its `!1s0x…:0x…` place id stays the same.
        let key = crate::infrastructure::google_maps::place_key(&maps_url);
        let (same_place, needle) = if key != maps_url { ("instr(maps_url, ?1) > 0", format!("!1s{key}")) } else { ("maps_url = ?1", maps_url) };
        let other: Option<i64> = tx
            .query_row(
                &format!("SELECT assigned_to FROM leads WHERE {same_place} AND id <> ?2 AND assigned_to IS NOT NULL AND assigned_to <> ?3 LIMIT 1"),
                params![needle, lead_id, user_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(other) = other {
            return Ok(ClaimResult::DuplicateTakenBy(display_name(&tx, other)?));
        }
        if tx.execute("UPDATE leads SET assigned_to = ?1 WHERE id = ?2 AND assigned_to IS NULL", params![user_id, lead_id])? == 0 {
            // Lost a race with another claim between the read and the write.
            let h: Option<i64> = tx.query_row("SELECT assigned_to FROM leads WHERE id = ?1", [lead_id], |r| r.get(0))?;
            return Ok(match h {
                Some(h) if h == user_id => ClaimResult::AlreadyYours,
                Some(h) => ClaimResult::TakenBy(display_name(&tx, h)?),
                None => ClaimResult::NotFound,
            });
        }
        insert_activity(&tx, &NewActivity { user_id: Some(user_id), lead_id: Some(lead_id), kind: ActivityKind::LeadClaimed, detail: "" })?;
        tx.commit()?;
        Ok(ClaimResult::Claimed)
    }

    fn release_lead(&self, lead_id: i64, by: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if tx.execute("UPDATE leads SET assigned_to = NULL, follow_up_on = NULL WHERE id = ?1 AND assigned_to IS NOT NULL", [lead_id])? == 0 {
            return Ok(false);
        }
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead_id), kind: ActivityKind::LeadReleased, detail: "" })?;
        tx.commit()?;
        Ok(true)
    }

    fn assign_lead(&self, lead_id: i64, to: Option<i64>, by: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some(from): Option<Option<i64>> = tx.query_row("SELECT assigned_to FROM leads WHERE id = ?1", [lead_id], |r| r.get(0)).optional()? else {
            return Ok(false);
        };
        if from == to {
            return Ok(true);
        }
        tx.execute("UPDATE leads SET assigned_to = ?1, follow_up_on = NULL WHERE id = ?2", params![to, lead_id])?;
        let name = |id: Option<i64>| -> Result<String> { Ok(match id { Some(id) => display_name(&tx, id)?, None => "shared pool".into() }) };
        let detail = format!("{} → {}", name(from)?, name(to)?);
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead_id), kind: ActivityKind::LeadReassigned, detail: &detail })?;
        tx.commit()?;
        Ok(true)
    }

    fn update_lead_as(&self, lead_id: i64, by: i64, status: Option<LeadStatus>, notes: Option<&str>) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let Some((old_status, old_notes)): Option<(String, String)> =
            tx.query_row("SELECT status, notes FROM leads WHERE id = ?1", [lead_id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?
        else {
            return Ok(false);
        };
        if let Some(new) = status.filter(|s| s.as_str() != old_status) {
            tx.execute("UPDATE leads SET status = ?1 WHERE id = ?2", params![new.as_str(), lead_id])?;
            let detail = format!("{old_status} → {}", new.as_str());
            insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead_id), kind: ActivityKind::StatusChanged, detail: &detail })?;
        }
        if let Some(new) = notes.filter(|n| *n != old_notes) {
            tx.execute("UPDATE leads SET notes = ?1 WHERE id = ?2", params![new, lead_id])?;
            let detail: String = new.chars().take(200).collect();
            insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead_id), kind: ActivityKind::NoteChanged, detail: &detail })?;
        }
        tx.commit()?;
        Ok(true)
    }

    fn log_call(&self, lead_id: i64, by: i64, outcome: CallOutcome, note: &str, follow_up_on: Option<NaiveDate>) -> Result<()> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let old: String = tx.query_row("SELECT status FROM leads WHERE id = ?1", [lead_id], |r| r.get(0))?;
        let follow_up = if outcome == CallOutcome::CallBack { follow_up_on.map(|d| d.to_string()) } else { None };
        tx.execute("UPDATE leads SET follow_up_on = ?1 WHERE id = ?2", params![follow_up, lead_id])?;
        let detail = format!("{}: {note}", outcome.as_str());
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead_id), kind: ActivityKind::CallLogged, detail: &detail })?;
        let new = match outcome {
            _ if old == LeadStatus::Won.as_str() => LeadStatus::Won,
            CallOutcome::Interested => LeadStatus::Interested,
            CallOutcome::NotInterested => LeadStatus::Lost,
            _ if old == LeadStatus::New.as_str() => LeadStatus::Contacted,
            _ => LeadStatus::parse(&old).unwrap_or(LeadStatus::Contacted),
        };
        if new.as_str() != old {
            tx.execute("UPDATE leads SET status = ?1 WHERE id = ?2", params![new.as_str(), lead_id])?;
            let detail = format!("{old} → {}", new.as_str());
            insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: Some(lead_id), kind: ActivityKind::StatusChanged, detail: &detail })?;
        }
        tx.commit()?;
        Ok(())
    }

    fn summary(&self, from: NaiveDate, to: NaiveDate) -> Result<Vec<EmployeeSummary>> {
        let mut rows: Vec<EmployeeSummary> = self
            .list_users()?
            .into_iter()
            .filter(|u| u.active)
            .map(|user| EmployeeSummary {
                user,
                calls: 0,
                calls_by_outcome: Default::default(),
                emails_sent: 0,
                emails_failed: 0,
                claimed: 0,
                interested: 0,
                won: 0,
                last_active: None,
            })
            .collect();
        rows.sort_by_key(|r| r.user.display_name.to_lowercase());
        let (start, end) = local_range(Some(from), Some(to));
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT user_id, kind, detail FROM activities
             WHERE user_id IS NOT NULL AND created_at >= ?1 AND created_at < ?2
               AND kind IN ('call_logged', 'email_sent', 'email_failed', 'lead_claimed', 'status_changed')",
        )?;
        let events = stmt.query_map(params![start, end], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
        for event in events {
            let (user_id, kind, detail) = event?;
            let Some(row) = rows.iter_mut().find(|r| r.user.id == user_id) else { continue };
            match kind.as_str() {
                "call_logged" => {
                    row.calls += 1;
                    let outcome = detail.split(':').next().unwrap_or_default().to_string();
                    *row.calls_by_outcome.entry(outcome).or_default() += 1;
                }
                "email_sent" => row.emails_sent += 1,
                "email_failed" => row.emails_failed += 1,
                "lead_claimed" => row.claimed += 1,
                _ if detail.ends_with("→ interested") => row.interested += 1,
                _ if detail.ends_with("→ won") => row.won += 1,
                _ => {}
            }
        }
        let mut last = conn.prepare("SELECT user_id, MAX(created_at) FROM activities WHERE user_id IS NOT NULL GROUP BY user_id")?;
        for item in last.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
            let (user_id, at) = item?;
            if let Some(row) = rows.iter_mut().find(|r| r.user.id == user_id) {
                row.last_active = Some(parse_time(&at));
            }
        }
        Ok(rows)
    }

    fn list_templates(&self) -> Result<Vec<EmailTemplate>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, name, subject, body, updated_at FROM email_templates ORDER BY name COLLATE NOCASE")?;
        let rows = stmt.query_map([], template_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn get_template(&self, id: i64) -> Result<Option<EmailTemplate>> {
        Ok(self
            .conn()
            .query_row("SELECT id, name, subject, body, updated_at FROM email_templates WHERE id = ?1", [id], template_from_row)
            .optional()?)
    }

    fn save_template(&self, id: Option<i64>, name: &str, subject: &str, body: &str, by: i64) -> Result<EmailTemplate> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let now = ts(Utc::now());
        let id = match id {
            Some(id) => {
                if tx.execute("UPDATE email_templates SET name = ?1, subject = ?2, body = ?3, updated_at = ?4 WHERE id = ?5", params![name, subject, body, now, id])? == 0 {
                    bail!("no such template");
                }
                id
            }
            None => {
                tx.execute("INSERT INTO email_templates (name, subject, body, updated_at) VALUES (?1, ?2, ?3, ?4)", params![name, subject, body, now])?;
                tx.last_insert_rowid()
            }
        };
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: None, kind: ActivityKind::TemplateSaved, detail: name })?;
        let saved = tx.query_row("SELECT id, name, subject, body, updated_at FROM email_templates WHERE id = ?1", [id], template_from_row)?;
        tx.commit()?;
        Ok(saved)
    }

    fn create_access_request(&self, req: &NewAccessRequest) -> Result<AccessRequest> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO access_requests (name, phone, email, message, ip, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![req.name, req.phone, req.email, req.message, req.ip, ts(Utc::now())],
        )?;
        let id = tx.last_insert_rowid();
        let detail = format!("{} asked for access", req.name);
        insert_activity(&tx, &NewActivity { user_id: None, lead_id: None, kind: ActivityKind::AccessRequested, detail: &detail })?;
        let saved = tx.query_row(&format!("SELECT {REQUEST_COLS} FROM access_requests WHERE id = ?1"), [id], request_from_row)?;
        tx.commit()?;
        Ok(saved)
    }

    fn count_access_requests_from(&self, ip: &str, since: DateTime<Utc>) -> Result<u32> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*) FROM access_requests WHERE ip = ?1 AND created_at >= ?2",
            params![ip, ts(since)],
            |r| r.get(0),
        )?)
    }

    fn list_access_requests(&self, status: Option<RequestStatus>) -> Result<Vec<AccessRequest>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!(
            "SELECT {REQUEST_COLS} FROM access_requests WHERE ?1 IS NULL OR status = ?1 ORDER BY created_at DESC, id DESC LIMIT 500"
        ))?;
        let rows = stmt.query_map([status.map(|s| s.as_str())], request_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    fn approve_access_request(&self, id: i64, username: &str, display_name: &str, role: Role, password_hash: &str, by: i64)
        -> Result<Option<User>> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((status, name)): Option<(String, String)> =
            tx.query_row("SELECT status, name FROM access_requests WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?))).optional()?
        else {
            return Ok(None);
        };
        if status != RequestStatus::Pending.as_str() {
            bail!("request already decided");
        }
        let user = insert_user(&tx, username, display_name, role, password_hash, Some(by))?;
        tx.execute(
            "UPDATE access_requests SET status = 'approved', decided_at = ?1, decided_by = ?2, user_id = ?3 WHERE id = ?4",
            params![ts(Utc::now()), by, user.id, id],
        )?;
        let detail = format!("Approved {name} as {username}");
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: None, kind: ActivityKind::AccessApproved, detail: &detail })?;
        tx.commit()?;
        Ok(Some(user))
    }

    fn reject_access_request(&self, id: i64, by: i64) -> Result<bool> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let name: Option<String> =
            tx.query_row("SELECT name FROM access_requests WHERE id = ?1 AND status = 'pending'", [id], |r| r.get(0)).optional()?;
        let Some(name) = name else { return Ok(false) };
        tx.execute(
            "UPDATE access_requests SET status = 'rejected', decided_at = ?1, decided_by = ?2 WHERE id = ?3",
            params![ts(Utc::now()), by, id],
        )?;
        let detail = format!("Rejected {name}");
        insert_activity(&tx, &NewActivity { user_id: Some(by), lead_id: None, kind: ActivityKind::AccessRejected, detail: &detail })?;
        tx.commit()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone, Utc};

    use crate::application::ports::{ActivityFilter, LeadFilter, LeadRepository, NewActivity, TeamRepository};
    use crate::domain::team::{ActivityKind, Role};
    use crate::infrastructure::sqlite_repo::SqliteLeadRepository;

    /// The schema shipped before the team features, to prove old databases still open.
    const OLD_SCHEMA: &str = "
    CREATE TABLE jobs (id TEXT PRIMARY KEY, niche TEXT NOT NULL, city TEXT NOT NULL, max_results INTEGER NOT NULL,
        status TEXT NOT NULL, found INTEGER NOT NULL DEFAULT 0, processed INTEGER NOT NULL DEFAULT 0, excel_path TEXT,
        error TEXT, created_at TEXT NOT NULL, finished_at TEXT);
    CREATE TABLE leads (id INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
        name TEXT NOT NULL, category TEXT, address TEXT, phone TEXT, phone_kind TEXT NOT NULL, website TEXT, rating REAL,
        review_count INTEGER, maps_url TEXT NOT NULL, email TEXT, email_kind TEXT, website_needed_reasons TEXT NOT NULL,
        website_improvements TEXT NOT NULL, meta_needed INTEGER NOT NULL, meta_reasons TEXT NOT NULL, priority TEXT NOT NULL,
        status TEXT NOT NULL DEFAULT 'new', notes TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, UNIQUE (job_id, maps_url));
    INSERT INTO jobs VALUES ('j1', 'dentist', 'Surat', 10, 'done', 1, 1, NULL, NULL, '2026-12-30T10:00:00+00:00', NULL);
    INSERT INTO leads (job_id, name, phone_kind, maps_url, website_needed_reasons, website_improvements, meta_needed,
        meta_reasons, priority, created_at) VALUES ('j1', 'Old Clinic', 'mobile', 'm/1', '[]', '[]', 0, '[]', 'hot',
        '2026-12-30T10:00:00+00:00');
    ";

    #[test]
    fn migrates_old_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("leads.db");
        rusqlite::Connection::open(&path).unwrap().execute_batch(OLD_SCHEMA).unwrap();

        let repo = SqliteLeadRepository::open(&path).unwrap();
        let leads = repo.list_leads(&LeadFilter::default()).unwrap();
        assert_eq!(leads.len(), 1);
        assert_eq!((leads[0].listing.name.as_str(), leads[0].assigned_to), ("Old Clinic", None));
        assert_eq!(repo.get_job("j1").unwrap().unwrap().requested_by, None);
        drop(repo);
        // Opening twice must not try to add the columns again.
        SqliteLeadRepository::open(&path).unwrap();
    }

    #[test]
    fn users_sessions_and_lockout_fields() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let admin = repo.create_user("owner", "Owner", Role::Admin, "hash-a", None).unwrap();
        let emp = repo.create_user("ravi", "Ravi", Role::Employee, "hash-r", Some(admin.id)).unwrap();
        assert!(repo.create_user("RAVI", "Other", Role::Employee, "x", Some(admin.id)).is_err(), "usernames ignore case");

        let (user, hash, failed, locked) = repo.find_login("Ravi").unwrap().unwrap();
        assert_eq!((user.id, hash.as_str(), failed, locked), (emp.id, "hash-r", 0, None));
        let until = Utc::now() + Duration::minutes(15);
        repo.set_login_failures(emp.id, 0, Some(until)).unwrap();
        assert!(repo.find_login("ravi").unwrap().unwrap().3.is_some());

        let now = Utc::now();
        repo.create_session("tok", emp.id, now + Duration::hours(12)).unwrap();
        assert_eq!(repo.session_user("tok", now).unwrap().unwrap().username, "ravi");
        assert!(repo.session_user("tok", now + Duration::hours(13)).unwrap().is_none(), "expired");
        assert!(repo.set_user_active(emp.id, false, admin.id).unwrap());
        assert!(repo.session_user("tok", now).unwrap().is_none(), "disabled user loses sessions");
        assert!(!repo.get_user(emp.id).unwrap().unwrap().active);
        assert_eq!(repo.list_users().unwrap().len(), 2);
    }

    #[test]
    fn activity_is_recorded_and_filtered() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let a = repo.create_user("a", "A", Role::Employee, "h", None).unwrap();
        let b = repo.create_user("b", "B", Role::Employee, "h", None).unwrap();
        for (user, kind) in [(a.id, ActivityKind::Login), (a.id, ActivityKind::Logout), (b.id, ActivityKind::Login)] {
            repo.record(&NewActivity { user_id: Some(user), lead_id: None, kind, detail: "" }).unwrap();
        }
        let all = |f: ActivityFilter| repo.list_activity(&f).unwrap();
        let base = ActivityFilter { limit: 100, ..Default::default() };
        // create_user also records user_created for each user.
        assert_eq!(all(ActivityFilter { user_id: Some(a.id), ..base.clone() }).len(), 2);
        let logins = all(ActivityFilter { kind: Some(ActivityKind::Login), ..base.clone() });
        assert_eq!(logins.len(), 2);
        assert_eq!(logins[0].username.as_deref(), Some("b"), "newest first, with username");
        assert_eq!(all(ActivityFilter { kind: Some(ActivityKind::UserCreated), ..base }).len(), 2);
    }

    fn add_at(repo: &SqliteLeadRepository, user: i64, kind: ActivityKind, detail: &str, at: chrono::DateTime<Utc>) {
        repo.conn()
            .execute(
                "INSERT INTO activities (user_id, kind, detail, created_at) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![user, kind.as_str(), detail, crate::infrastructure::sqlite_repo::ts(at)],
            )
            .unwrap();
    }

    #[test]
    fn summary_counts_per_employee() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let a = repo.create_user("ravi", "Ravi", Role::Employee, "h", None).unwrap();
        let b = repo.create_user("sita", "Sita", Role::Employee, "h", None).unwrap();
        let idle = repo.create_user("idle", "Idle", Role::Employee, "h", None).unwrap();
        let gone = repo.create_user("gone", "Gone", Role::Employee, "h", None).unwrap();
        repo.set_user_active(gone.id, false, a.id).unwrap();
        let now = Utc::now();
        for (user, kind, detail) in [
            (a.id, ActivityKind::CallLogged, "no_answer: "),
            (a.id, ActivityKind::CallLogged, "interested: wants a quote"),
            (a.id, ActivityKind::StatusChanged, "contacted → interested"),
            (a.id, ActivityKind::LeadClaimed, ""),
            (a.id, ActivityKind::EmailSent, "To x@y.in: Hi"),
            (b.id, ActivityKind::EmailFailed, "To z@y.in: refused"),
            (b.id, ActivityKind::StatusChanged, "interested → won"),
            (b.id, ActivityKind::CallLogged, "no_answer: "),
        ] {
            add_at(&repo, user, kind, detail, now);
        }
        let today = chrono::Local::now().date_naive();
        let rows = repo.summary(today, today).unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.user.username.as_str()).collect();
        assert_eq!(names, ["idle", "ravi", "sita"], "every active user, zero rows included, disabled ones left out");
        let ravi = &rows[1];
        assert_eq!((ravi.calls, ravi.emails_sent, ravi.claimed, ravi.interested, ravi.won), (2, 1, 1, 1, 0));
        assert_eq!(ravi.calls_by_outcome.get("no_answer"), Some(&1));
        assert_eq!(ravi.calls_by_outcome.get("interested"), Some(&1));
        let sita = &rows[2];
        assert_eq!((sita.calls, sita.emails_failed, sita.won), (1, 1, 1));
        assert!(sita.last_active.is_some());
        assert_eq!(rows[0].calls, 0);
        assert_eq!(rows[0].user.id, idle.id);
    }

    #[test]
    fn summary_uses_local_dates() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let a = repo.create_user("ravi", "Ravi", Role::Employee, "h", None).unwrap();
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let late = chrono::Local.from_local_datetime(&day.and_hms_opt(23, 30, 0).unwrap()).unwrap().with_timezone(&Utc);
        add_at(&repo, a.id, ActivityKind::CallLogged, "busy: ", late);
        assert_eq!(repo.summary(day, day).unwrap()[0].calls, 1, "23:30 local belongs to that local day");
        let next = day.succ_opt().unwrap();
        assert_eq!(repo.summary(next, next).unwrap()[0].calls, 0);
        let feed = repo.list_activity(&ActivityFilter { from: Some(day), to: Some(day), kind: Some(ActivityKind::CallLogged), ..Default::default() });
        assert_eq!(feed.unwrap().len(), 1);
    }

    #[test]
    fn failures_are_counted_atomically_and_never_unlock() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let u = repo.create_user("ravi", "Ravi", Role::Employee, "h", None).unwrap();
        let now = Utc::now();
        for _ in 0..4 {
            assert!(repo.record_login_failure(u.id, now).unwrap().is_none());
        }
        let lock = repo.record_login_failure(u.id, now).unwrap().expect("the 5th failure locks");
        assert!(lock > now + Duration::minutes(14));
        // More failures during the lock neither reset nor move it.
        assert_eq!(repo.record_login_failure(u.id, now).unwrap(), Some(lock));
        assert_eq!(repo.find_login("ravi").unwrap().unwrap().3, Some(lock));
    }

    #[test]
    fn access_requests_are_approved_once_into_a_real_account() {
        use crate::application::ports::NewAccessRequest;
        use crate::domain::team::RequestStatus;
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let owner = repo.create_user("owner", "Owner", Role::Admin, "h", None).unwrap();
        let ask = |name: &'static str| NewAccessRequest { name, phone: "98765 43210", email: "", message: "I sell websites", ip: "1.2.3.4" };
        let a = repo.create_access_request(&ask("Asha")).unwrap();
        let b = repo.create_access_request(&ask("Bilal")).unwrap();
        assert_eq!(a.status, RequestStatus::Pending);
        assert_eq!(repo.count_access_requests_from("1.2.3.4", Utc::now() - Duration::hours(1)).unwrap(), 2);
        assert_eq!(repo.count_access_requests_from("5.6.7.8", Utc::now() - Duration::hours(1)).unwrap(), 0);

        let user = repo.approve_access_request(a.id, "asha", "Asha", Role::Employee, "hash", owner.id).unwrap().unwrap();
        assert!(repo.find_login("asha").unwrap().is_some(), "approval creates a login");
        assert_eq!(repo.approve_access_request(a.id, "asha2", "Asha", Role::Employee, "h", owner.id).unwrap_err().to_string(), "request already decided");
        assert!(repo.approve_access_request(999, "x", "x", Role::Employee, "h", owner.id).unwrap().is_none());
        // A taken username leaves the request pending, so the Admin can pick another.
        assert_eq!(repo.approve_access_request(b.id, "ASHA", "Bilal", Role::Employee, "h", owner.id).unwrap_err().to_string(), "username taken");
        assert!(repo.reject_access_request(b.id, owner.id).unwrap());
        assert!(!repo.reject_access_request(b.id, owner.id).unwrap(), "already decided");

        let pending = repo.list_access_requests(Some(RequestStatus::Pending)).unwrap();
        assert!(pending.is_empty());
        let all = repo.list_access_requests(None).unwrap();
        assert_eq!(all.iter().find(|r| r.id == a.id).unwrap().user_id, Some(user.id));
        assert_eq!(all.iter().find(|r| r.id == b.id).unwrap().status, RequestStatus::Rejected);
        let kinds: Vec<_> = repo.list_activity(&ActivityFilter::default()).unwrap().into_iter().map(|a| a.kind).collect();
        for k in [ActivityKind::AccessRequested, ActivityKind::AccessApproved, ActivityKind::AccessRejected] {
            assert!(kinds.contains(&k), "{k:?} recorded");
        }
    }
}
