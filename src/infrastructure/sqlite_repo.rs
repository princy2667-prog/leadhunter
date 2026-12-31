//! SQLite storage for jobs and leads.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};

use crate::application::ports::{LeadFilter, LeadRepository, Stats};
use crate::domain::job::{CrawlJob, JobStatus};
use crate::domain::lead::{Email, EmailKind, Lead, LeadStatus, MetaAdvice, PhoneKind, Priority};
use crate::domain::listing::BusinessListing;

const SCHEMA: &str = "
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS jobs (
    id TEXT PRIMARY KEY,
    niche TEXT NOT NULL,
    city TEXT NOT NULL,
    max_results INTEGER NOT NULL,
    status TEXT NOT NULL,
    found INTEGER NOT NULL DEFAULT 0,
    processed INTEGER NOT NULL DEFAULT 0,
    excel_path TEXT,
    error TEXT,
    created_at TEXT NOT NULL,
    finished_at TEXT
);
CREATE TABLE IF NOT EXISTS leads (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    category TEXT,
    address TEXT,
    phone TEXT,
    phone_kind TEXT NOT NULL,
    website TEXT,
    rating REAL,
    review_count INTEGER,
    maps_url TEXT NOT NULL,
    email TEXT,
    email_kind TEXT,
    website_needed_reasons TEXT NOT NULL,
    website_improvements TEXT NOT NULL,
    meta_needed INTEGER NOT NULL,
    meta_reasons TEXT NOT NULL,
    priority TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'new',
    notes TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    UNIQUE (job_id, maps_url)
);
CREATE INDEX IF NOT EXISTS idx_leads_job ON leads(job_id);
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT NOT NULL UNIQUE COLLATE NOCASE,
    display_name TEXT NOT NULL,
    role TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    failed_logins INTEGER NOT NULL DEFAULT 0,
    locked_until TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS sessions (
    token_hash TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS activities (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER REFERENCES users(id),
    lead_id INTEGER REFERENCES leads(id) ON DELETE SET NULL,
    kind TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_activities_user ON activities(user_id, created_at);
CREATE INDEX IF NOT EXISTS idx_activities_lead ON activities(lead_id);
CREATE TABLE IF NOT EXISTS access_requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    phone TEXT NOT NULL DEFAULT '',
    email TEXT NOT NULL DEFAULT '',
    message TEXT NOT NULL DEFAULT '',
    ip TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    created_at TEXT NOT NULL,
    decided_at TEXT,
    decided_by INTEGER REFERENCES users(id),
    user_id INTEGER REFERENCES users(id)
);
CREATE INDEX IF NOT EXISTS idx_access_requests_ip ON access_requests(ip, created_at);
CREATE TABLE IF NOT EXISTS email_templates (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
";

/// Columns added after the first release, as (table, column, definition).
/// `migrate` adds each one that an older database is missing.
const ADDED_COLUMNS: &[(&str, &str, &str)] = &[
    ("leads", "assigned_to", "INTEGER REFERENCES users(id)"),
    ("leads", "follow_up_on", "TEXT"),
    ("jobs", "requested_by", "INTEGER REFERENCES users(id)"),
];

fn migrate(conn: &Connection) -> Result<()> {
    for (table, column, definition) in ADDED_COLUMNS {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let exists = stmt.query_map([], |r| r.get::<_, String>(1))?.filter_map(|c| c.ok()).any(|c| c == *column);
        if !exists {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"))?;
        }
    }
    conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_leads_assigned ON leads(assigned_to)")?;
    let templates: i64 = conn.query_row("SELECT COUNT(*) FROM email_templates", [], |r| r.get(0))?;
    if templates == 0 {
        use crate::application::templates::{DEFAULT_BODY, DEFAULT_NAME, DEFAULT_SUBJECT};
        conn.execute(
            "INSERT INTO email_templates (name, subject, body, updated_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![DEFAULT_NAME, DEFAULT_SUBJECT, DEFAULT_BODY, now()],
        )?;
    }
    Ok(())
}

const JOB_COLS: &str = "id, niche, city, max_results, status, found, processed, excel_path, error, created_at, finished_at, requested_by";
const LEAD_COLS: &str = "id, job_id, name, category, address, phone, phone_kind, website, rating, review_count, maps_url, \
    email, email_kind, website_needed_reasons, website_improvements, meta_needed, meta_reasons, priority, status, notes, created_at";

/// Lead columns for SELECTs over `leads l LEFT JOIN users u ON u.id = l.assigned_to`, in `lead_from_row` order.
pub(crate) const LEAD_SELECT: &str = "l.id, l.job_id, l.name, l.category, l.address, l.phone, l.phone_kind, l.website, l.rating, \
    l.review_count, l.maps_url, l.email, l.email_kind, l.website_needed_reasons, l.website_improvements, l.meta_needed, \
    l.meta_reasons, l.priority, l.status, l.notes, l.created_at, l.assigned_to, u.display_name, l.follow_up_on";
pub(crate) const LEAD_FROM: &str = "leads l LEFT JOIN users u ON u.id = l.assigned_to";

pub struct SqliteLeadRepository {
    conn: Mutex<Connection>,
}

impl SqliteLeadRepository {
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    #[cfg(test)]
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub(crate) fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn now() -> String {
    Utc::now().to_rfc3339()
}

/// Fixed-width timestamp (always 6 fraction digits, `+00:00`), so text order is time order.
pub(crate) fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
}

pub(crate) fn parse_time(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).unwrap_or_default()
}

fn json_list(s: &str) -> Vec<String> {
    serde_json::from_str(s).unwrap_or_default()
}

fn job_from_row(r: &Row) -> rusqlite::Result<CrawlJob> {
    Ok(CrawlJob {
        id: r.get(0)?,
        niche: r.get(1)?,
        city: r.get(2)?,
        limit: r.get(3)?,
        status: JobStatus::parse(&r.get::<_, String>(4)?).unwrap_or(JobStatus::Failed),
        found: r.get(5)?,
        processed: r.get(6)?,
        excel_path: r.get(7)?,
        error: r.get(8)?,
        created_at: parse_time(&r.get::<_, String>(9)?),
        finished_at: r.get::<_, Option<String>>(10)?.map(|s| parse_time(&s)),
        requested_by: r.get(11)?,
    })
}

pub(crate) fn lead_from_row(r: &Row) -> rusqlite::Result<Lead> {
    let email: Option<String> = r.get(11)?;
    let email_kind: Option<String> = r.get(12)?;
    Ok(Lead {
        id: r.get(0)?,
        job_id: r.get(1)?,
        listing: BusinessListing {
            name: r.get(2)?,
            category: r.get(3)?,
            address: r.get(4)?,
            phone: r.get(5)?,
            website: r.get(7)?,
            rating: r.get(8)?,
            review_count: r.get(9)?,
            maps_url: r.get(10)?,
        },
        phone_kind: PhoneKind::parse(&r.get::<_, String>(6)?).unwrap_or(PhoneKind::Unknown),
        email: email.map(|address| Email {
            address,
            kind: email_kind.as_deref().and_then(EmailKind::parse).unwrap_or(EmailKind::Work),
        }),
        website_needed_reasons: json_list(&r.get::<_, String>(13)?),
        website_improvements: json_list(&r.get::<_, String>(14)?),
        meta: MetaAdvice { needed: r.get(15)?, reasons: json_list(&r.get::<_, String>(16)?) },
        priority: Priority::parse(&r.get::<_, String>(17)?).unwrap_or(Priority::Cold),
        status: LeadStatus::parse(&r.get::<_, String>(18)?).unwrap_or(LeadStatus::New),
        notes: r.get(19)?,
        created_at: parse_time(&r.get::<_, String>(20)?),
        assigned_to: r.get(21)?,
        assigned_name: r.get(22)?,
        follow_up_on: r.get::<_, Option<String>>(23)?.and_then(|d| d.parse().ok()),
    })
}

impl LeadRepository for SqliteLeadRepository {
    fn create_job(&self, job: &CrawlJob) -> Result<()> {
        self.conn().execute(
            &format!("INSERT INTO jobs ({JOB_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"),
            params![
                job.id, job.niche, job.city, job.limit, job.status.as_str(), job.found, job.processed,
                job.excel_path, job.error, job.created_at.to_rfc3339(), job.finished_at.map(|t| t.to_rfc3339()),
                job.requested_by
            ],
        )?;
        Ok(())
    }

    fn set_job_status(&self, id: &str, status: JobStatus, error: Option<&str>) -> Result<()> {
        let finished = matches!(status, JobStatus::Done | JobStatus::Failed).then(now);
        self.conn().execute(
            "UPDATE jobs SET status = ?1, error = ?2, finished_at = COALESCE(?3, finished_at) WHERE id = ?4",
            params![status.as_str(), error, finished, id],
        )?;
        Ok(())
    }

    fn set_job_progress(&self, id: &str, found: u32, processed: u32) -> Result<()> {
        self.conn().execute("UPDATE jobs SET found = ?1, processed = ?2 WHERE id = ?3", params![found, processed, id])?;
        Ok(())
    }

    fn finish_job(&self, id: &str, excel_path: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE jobs SET status = 'done', excel_path = ?1, error = NULL, finished_at = ?2 WHERE id = ?3",
            params![excel_path, now(), id],
        )?;
        Ok(())
    }

    fn fail_unfinished_jobs(&self) -> Result<usize> {
        Ok(self.conn().execute(
            "UPDATE jobs SET status = 'failed', error = 'Interrupted: the app stopped before this crawl finished', finished_at = ?1
             WHERE status IN ('queued', 'running')",
            params![now()],
        )?)
    }

    fn get_job(&self, id: &str) -> Result<Option<CrawlJob>> {
        Ok(self
            .conn()
            .query_row(&format!("SELECT {JOB_COLS} FROM jobs WHERE id = ?1"), [id], job_from_row)
            .optional()?)
    }

    fn list_jobs(&self) -> Result<Vec<CrawlJob>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {JOB_COLS} FROM jobs ORDER BY created_at DESC LIMIT 200"))?;
        let jobs = stmt.query_map([], job_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(jobs)
    }

    fn insert_lead(&self, lead: &Lead) -> Result<Option<i64>> {
        let l = &lead.listing;
        let conn = self.conn();
        let changed = conn.execute(
            &format!("INSERT OR IGNORE INTO leads ({LEAD_COLS}) VALUES (NULL, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)"),
            params![
                lead.job_id, l.name, l.category, l.address, l.phone, lead.phone_kind.as_str(), l.website, l.rating,
                l.review_count, l.maps_url, lead.email.as_ref().map(|e| &e.address), lead.email.as_ref().map(|e| e.kind.as_str()),
                serde_json::to_string(&lead.website_needed_reasons)?, serde_json::to_string(&lead.website_improvements)?,
                lead.meta.needed, serde_json::to_string(&lead.meta.reasons)?, lead.priority.as_str(), lead.status.as_str(),
                lead.notes, lead.created_at.to_rfc3339()
            ],
        )?;
        Ok((changed > 0).then(|| conn.last_insert_rowid()))
    }

    fn get_lead(&self, id: i64) -> Result<Option<Lead>> {
        Ok(self
            .conn()
            .query_row(&format!("SELECT {LEAD_SELECT} FROM {LEAD_FROM} WHERE l.id = ?1"), [id], lead_from_row)
            .optional()?)
    }

    fn list_leads(&self, f: &LeadFilter) -> Result<Vec<Lead>> {
        let mut sql = format!("SELECT {LEAD_SELECT} FROM {LEAD_FROM} WHERE 1 = 1");
        let mut args: Vec<String> = Vec::new();
        if let Some(job) = &f.job_id {
            sql.push_str(" AND l.job_id = ?");
            args.push(job.clone());
        }
        match f.has_website {
            Some(true) => sql.push_str(" AND l.website IS NOT NULL AND l.website <> ''"),
            Some(false) => sql.push_str(" AND (l.website IS NULL OR l.website = '')"),
            None => {}
        }
        if let Some(p) = f.priority {
            sql.push_str(" AND l.priority = ?");
            args.push(p.as_str().into());
        }
        if let Some(s) = f.status {
            sql.push_str(" AND l.status = ?");
            args.push(s.as_str().into());
        }
        if let Some(user) = f.visible_to {
            sql.push_str(" AND (l.assigned_to IS NULL OR l.assigned_to = ?)");
            args.push(user.to_string());
        }
        if let Some(user) = f.assigned_to {
            sql.push_str(" AND l.assigned_to = ?");
            args.push(user.to_string());
        }
        if let Some(day) = f.follow_up_by {
            sql.push_str(" AND l.follow_up_on IS NOT NULL AND l.follow_up_on <= ?");
            args.push(day.to_string());
        }
        if let Some(q) = f.search.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
            sql.push_str(" AND (l.name LIKE ? OR l.category LIKE ? OR l.address LIKE ? OR l.email LIKE ? OR l.phone LIKE ?)");
            args.extend(std::iter::repeat(format!("%{q}%")).take(5));
        }
        sql.push_str(" ORDER BY CASE l.priority WHEN 'hot' THEN 0 WHEN 'warm' THEN 1 ELSE 2 END, l.id");
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let leads = stmt.query_map(params_from_iter(args.iter()), lead_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(leads)
    }

    fn stats(&self, assigned_to: Option<i64>) -> Result<Stats> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(website IS NULL OR website = ''), 0),
                    COALESCE(SUM(meta_needed), 0),
                    COALESCE(SUM(priority = 'hot'), 0),
                    COALESCE(SUM(status = 'contacted'), 0),
                    COALESCE(SUM(status = 'won'), 0)
             FROM leads WHERE ?1 IS NULL OR assigned_to = ?1",
            [assigned_to],
            |r| Ok(Stats { total: r.get(0)?, no_website: r.get(1)?, meta_needed: r.get(2)?, hot: r.get(3)?, contacted: r.get(4)?, won: r.get(5)? }),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::analyzer::build_lead;

    fn sample_lead(job: &str, name: &str, website: Option<&str>) -> Lead {
        let listing = BusinessListing {
            name: name.into(),
            phone: Some("079 2656 1234".into()),
            website: website.map(String::from),
            maps_url: format!("https://maps/{name}"),
            review_count: Some(3),
            ..Default::default()
        };
        build_lead(job, listing, None, &["owner@gmail.com".to_string()])
    }

    #[test]
    fn saves_and_filters_leads_and_ignores_duplicates() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let job = CrawlJob::new("dentist", "Surat", 10);
        repo.create_job(&job).unwrap();
        assert!(repo.insert_lead(&sample_lead(&job.id, "A", None)).unwrap().is_some());
        assert!(repo.insert_lead(&sample_lead(&job.id, "A", None)).unwrap().is_none());
        repo.insert_lead(&sample_lead(&job.id, "B", Some("https://b.in"))).unwrap();

        let all = repo.list_leads(&LeadFilter::default()).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].email.as_ref().unwrap().kind, EmailKind::Personal);
        assert_eq!(all[0].phone_kind, PhoneKind::Landline);
        let no_site = repo.list_leads(&LeadFilter { has_website: Some(false), ..Default::default() }).unwrap();
        assert_eq!(no_site.iter().map(|l| l.listing.name.as_str()).collect::<Vec<_>>(), vec!["A"]);
        let search = repo.list_leads(&LeadFilter { search: Some("b".into()), ..Default::default() }).unwrap();
        assert_eq!(search.len(), 1);

        let id = all[0].id;
        use crate::application::ports::TeamRepository;
        let me = repo.create_user("ravi", "Ravi", crate::domain::team::Role::Employee, "h", None).unwrap();
        assert!(repo.update_lead_as(id, me.id, Some(LeadStatus::Contacted), Some("call back Monday")).unwrap());
        assert!(!repo.update_lead_as(9999, me.id, Some(LeadStatus::Won), None).unwrap());
        let updated = repo.list_leads(&LeadFilter { status: Some(LeadStatus::Contacted), ..Default::default() }).unwrap();
        assert_eq!(updated[0].notes, "call back Monday");
        let stats = repo.stats(None).unwrap();
        assert_eq!((stats.total, stats.no_website, stats.contacted), (2, 1, 1));
    }

    #[test]
    fn job_lifecycle_and_restart_recovery() {
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let done = CrawlJob::new("a", "b", 5);
        let stuck = CrawlJob::new("c", "d", 5);
        repo.create_job(&done).unwrap();
        repo.create_job(&stuck).unwrap();
        repo.set_job_progress(&done.id, 5, 5).unwrap();
        repo.finish_job(&done.id, "output/x.xlsx").unwrap();
        repo.set_job_status(&stuck.id, JobStatus::Running, None).unwrap();
        assert_eq!(repo.fail_unfinished_jobs().unwrap(), 1);
        let done = repo.get_job(&done.id).unwrap().unwrap();
        assert_eq!((done.status, done.excel_path.as_deref()), (JobStatus::Done, Some("output/x.xlsx")));
        assert_eq!(repo.get_job(&stuck.id).unwrap().unwrap().status, JobStatus::Failed);
        assert_eq!(repo.list_jobs().unwrap().len(), 2);
    }
}
