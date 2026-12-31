//! SQLite storage for jobs and leads.

use std::path::Path;
use std::sync::Mutex;

use anyhow::Result;
use chrono::{DateTime, Utc};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};

use crate::application::analyzer::SCORE_VERSION;
use crate::application::ports::{LeadFilter, LeadRepository, SavedLead, Stats};
use crate::domain::listing::place_key;
use crate::domain::site::{classify_site, SiteKind};
use crate::domain::job::{CrawlJob, JobStatus};
use crate::domain::lead::{Email, EmailKind, Lead, LeadStatus, MetaAdvice, PhoneKind, Priority};
use crate::domain::listing::{BusinessListing, BusinessStatus};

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
CREATE TABLE IF NOT EXISTS lead_jobs (
    lead_id INTEGER NOT NULL REFERENCES leads(id) ON DELETE CASCADE,
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    PRIMARY KEY (lead_id, job_id)
);
CREATE INDEX IF NOT EXISTS idx_lead_jobs_job ON lead_jobs(job_id);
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
    ("leads", "site_kind", "TEXT NOT NULL DEFAULT ''"),
    ("leads", "score", "INTEGER NOT NULL DEFAULT 0"),
    ("leads", "score_reasons", "TEXT NOT NULL DEFAULT '[]'"),
    ("leads", "score_version", "INTEGER NOT NULL DEFAULT 0"),
    ("leads", "place_key", "TEXT"),
    ("leads", "business_status", "TEXT NOT NULL DEFAULT 'open'"),
    ("leads", "has_hours", "INTEGER"),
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
    merge_duplicate_places(conn)?;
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

/// One row per business: fills in `place_key`, links every lead to the crawl that found it, then merges
/// leads that are the same Google Maps place, keeping the one the team worked on most.
fn merge_duplicate_places(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare("SELECT id, maps_url FROM leads WHERE place_key IS NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, url) in rows {
            tx.execute("UPDATE leads SET place_key = ?1 WHERE id = ?2", params![place_key(&url), id])?;
        }
    }
    tx.execute("INSERT OR IGNORE INTO lead_jobs (lead_id, job_id) SELECT id, job_id FROM leads", [])?;
    let keys: Vec<String> = {
        let mut stmt = tx.prepare("SELECT place_key FROM leads GROUP BY place_key HAVING COUNT(*) > 1")?;
        let keys = stmt.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        keys
    };
    for key in keys {
        let copies: Vec<(i64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT id, notes FROM leads WHERE place_key = ?1
                 ORDER BY (assigned_to IS NOT NULL) + (status <> 'new') + (notes <> '') DESC, id",
            )?;
            let rows = stmt.query_map([&key], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let keep = copies[0].0;
        for (other, notes) in &copies[1..] {
            tx.execute("UPDATE activities SET lead_id = ?1 WHERE lead_id = ?2", params![keep, other])?;
            tx.execute("INSERT OR IGNORE INTO lead_jobs (lead_id, job_id) SELECT ?1, job_id FROM lead_jobs WHERE lead_id = ?2", params![keep, other])?;
            if !notes.trim().is_empty() {
                tx.execute(
                    "UPDATE leads SET notes = CASE WHEN notes = '' THEN ?1 WHEN instr(notes, ?1) > 0 THEN notes ELSE notes || char(10) || ?1 END WHERE id = ?2",
                    params![notes, keep],
                )?;
            }
            tx.execute("DELETE FROM leads WHERE id = ?1", [other])?;
        }
    }
    tx.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS idx_leads_place ON leads(place_key)")?;
    tx.commit()?;
    Ok(())
}

const JOB_COLS: &str = "id, niche, city, max_results, status, found, processed, excel_path, error, created_at, finished_at, requested_by";
const LEAD_COLS: &str = "job_id, name, category, address, phone, phone_kind, website, rating, review_count, maps_url, \
    email, email_kind, website_needed_reasons, website_improvements, meta_needed, meta_reasons, priority, status, notes, created_at, \
    site_kind, score, score_reasons, score_version, place_key";

/// Lead columns for SELECTs over `leads l LEFT JOIN users u ON u.id = l.assigned_to`, in `lead_from_row` order.
pub(crate) const LEAD_SELECT: &str = "l.id, l.job_id, l.name, l.category, l.address, l.phone, l.phone_kind, l.website, l.rating, \
    l.review_count, l.maps_url, l.email, l.email_kind, l.website_needed_reasons, l.website_improvements, l.meta_needed, \
    l.meta_reasons, l.priority, l.status, l.notes, l.created_at, l.assigned_to, u.display_name, l.follow_up_on, \
    l.site_kind, l.score, l.score_reasons, l.business_status, l.has_hours";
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

/// Refreshes what the crawl and the rules decide about a lead, never what the team did with it.
/// An email found earlier is kept when this crawl found none.
fn write_analysis(conn: &Connection, id: i64, lead: &Lead, version: u32) -> Result<()> {
    let l = &lead.listing;
    conn.execute(
        "UPDATE leads SET name = ?1, category = ?2, address = ?3, phone = ?4, phone_kind = ?5, website = ?6, rating = ?7,
            review_count = ?8, maps_url = ?9, email = COALESCE(?10, email), email_kind = CASE WHEN ?10 IS NULL THEN email_kind ELSE ?11 END,
            website_needed_reasons = ?12, website_improvements = ?13, meta_needed = ?14, meta_reasons = ?15, priority = ?16,
            site_kind = ?17, score = ?18, score_reasons = ?19, score_version = ?20, business_status = ?22, has_hours = ?23
         WHERE id = ?21",
        params![
            l.name, l.category, l.address, l.phone, lead.phone_kind.as_str(), l.website, l.rating, l.review_count, l.maps_url,
            lead.email.as_ref().map(|e| &e.address), lead.email.as_ref().map(|e| e.kind.as_str()),
            serde_json::to_string(&lead.website_needed_reasons)?, serde_json::to_string(&lead.website_improvements)?,
            lead.meta.needed, serde_json::to_string(&lead.meta.reasons)?, lead.priority.as_str(), lead.site_kind.as_str(),
            lead.score, serde_json::to_string(&lead.score_reasons)?, version, id, l.business_status.as_str(), l.has_hours
        ],
    )?;
    Ok(())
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
            business_status: BusinessStatus::parse(&r.get::<_, String>(27)?).unwrap_or_default(),
            has_hours: r.get(28)?,
        },
        phone_kind: PhoneKind::parse(&r.get::<_, String>(6)?).unwrap_or(PhoneKind::Unknown),
        email: email.map(|address| Email {
            address,
            kind: email_kind.as_deref().and_then(EmailKind::parse).unwrap_or(EmailKind::Work),
        }),
        website_needed_reasons: json_list(&r.get::<_, String>(13)?),
        website_improvements: json_list(&r.get::<_, String>(14)?),
        meta: MetaAdvice { needed: r.get(15)?, reasons: json_list(&r.get::<_, String>(16)?) },
        site_kind: SiteKind::parse(&r.get::<_, String>(24)?).unwrap_or_else(|| classify_site(r.get::<_, Option<String>>(7).ok().flatten().as_deref())),
        score: r.get(25)?,
        score_reasons: json_list(&r.get::<_, String>(26)?),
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

    fn save_lead(&self, lead: &Lead) -> Result<SavedLead> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let key = lead.listing.place_key();
        let existing: Option<i64> = tx.query_row("SELECT id FROM leads WHERE place_key = ?1", [&key], |r| r.get(0)).optional()?;
        let saved = match existing {
            Some(id) => {
                write_analysis(&tx, id, lead, SCORE_VERSION)?;
                SavedLead { id, new: false }
            }
            None => {
                let l = &lead.listing;
                tx.execute(
                    &format!("INSERT INTO leads ({LEAD_COLS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)"),
                    params![
                        lead.job_id, l.name, l.category, l.address, l.phone, lead.phone_kind.as_str(), l.website, l.rating,
                        l.review_count, l.maps_url, lead.email.as_ref().map(|e| &e.address), lead.email.as_ref().map(|e| e.kind.as_str()),
                        serde_json::to_string(&lead.website_needed_reasons)?, serde_json::to_string(&lead.website_improvements)?,
                        lead.meta.needed, serde_json::to_string(&lead.meta.reasons)?, lead.priority.as_str(), lead.status.as_str(),
                        lead.notes, lead.created_at.to_rfc3339(), lead.site_kind.as_str(), lead.score,
                        serde_json::to_string(&lead.score_reasons)?, SCORE_VERSION, key
                    ],
                )?;
                let id = tx.last_insert_rowid();
                write_analysis(&tx, id, lead, SCORE_VERSION)?;
                SavedLead { id, new: true }
            }
        };
        tx.execute("INSERT OR IGNORE INTO lead_jobs (lead_id, job_id) VALUES (?1, ?2)", params![saved.id, lead.job_id])?;
        tx.commit()?;
        Ok(saved)
    }

    fn leads_to_rescore(&self, version: u32) -> Result<Vec<Lead>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(&format!("SELECT {LEAD_SELECT} FROM {LEAD_FROM} WHERE l.score_version < ?1 ORDER BY l.id"))?;
        let leads = stmt.query_map([version], lead_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(leads)
    }

    fn save_analysis(&self, lead: &Lead, version: u32) -> Result<()> {
        write_analysis(&self.conn(), lead.id, lead, version)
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
            sql.push_str(" AND l.id IN (SELECT lead_id FROM lead_jobs WHERE job_id = ?)");
            args.push(job.clone());
        }
        match f.has_website {
            Some(true) => sql.push_str(" AND l.site_kind IN ('own', 'free_builder')"),
            Some(false) => sql.push_str(" AND l.site_kind NOT IN ('own', 'free_builder')"),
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
        sql.push_str(" ORDER BY l.score DESC, l.id");
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let leads = stmt.query_map(params_from_iter(args.iter()), lead_from_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(leads)
    }

    fn stats(&self, assigned_to: Option<i64>) -> Result<Stats> {
        Ok(self.conn().query_row(
            "SELECT COUNT(*),
                    COALESCE(SUM(site_kind NOT IN ('own', 'free_builder')), 0),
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
        let first = repo.save_lead(&sample_lead(&job.id, "A", None)).unwrap();
        assert!(first.new);
        assert_eq!(repo.save_lead(&sample_lead(&job.id, "A", None)).unwrap(), SavedLead { id: first.id, new: false });
        repo.save_lead(&sample_lead(&job.id, "B", Some("https://b.in"))).unwrap();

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
    fn same_place_in_two_crawls_is_one_lead_in_both() {
        use crate::application::ports::TeamRepository;
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let (first, second) = (CrawlJob::new("dentist", "Surat", 5), CrawlJob::new("orthodontist", "Surat", 5));
        repo.create_job(&first).unwrap();
        repo.create_job(&second).unwrap();
        let ad = "https://www.google.com/maps/place/Mavani/data=!4m7!3m6!1s0x3be04fecce62c0e7:0xe8f8ec6fe60eedcb!8m2!3d21.214144!4d72.886654";
        let organic = "https://www.google.com/maps/place/Mavani/data=!4m7!3m6!1s0x3be04fecce62c0e7:0xe8f8ec6fe60eedcb!8m2!3d21.2141435!4d72.8866544";
        let mut lead = sample_lead(&first.id, "Mavani", None);
        lead.listing.maps_url = ad.into();
        lead.email = Some(Email { address: "hi@mavani.in".into(), kind: EmailKind::Work });
        let saved = repo.save_lead(&lead).unwrap();
        let me = repo.create_user("ravi", "Ravi", crate::domain::team::Role::Employee, "h", None).unwrap();
        repo.update_lead_as(saved.id, me.id, Some(LeadStatus::Interested), Some("wants a quote")).unwrap();

        let mut again = sample_lead(&second.id, "Mavani Dental", None);
        again.listing.maps_url = organic.into();
        again.email = None;
        assert_eq!(repo.save_lead(&again).unwrap(), SavedLead { id: saved.id, new: false });

        let all = repo.list_leads(&LeadFilter::default()).unwrap();
        assert_eq!(all.len(), 1);
        let l = &all[0];
        assert_eq!((l.listing.name.as_str(), l.status, l.notes.as_str()), ("Mavani Dental", LeadStatus::Interested, "wants a quote"));
        assert_eq!(l.email.as_ref().unwrap().address, "hi@mavani.in", "an email found before is kept");
        for job in [&first, &second] {
            let by_job = repo.list_leads(&LeadFilter { job_id: Some(job.id.clone()), ..Default::default() }).unwrap();
            assert_eq!(by_job.len(), 1, "the lead is in both crawls' lists");
        }
    }

    #[test]
    fn opening_an_old_database_merges_duplicate_places() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("leads.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE jobs (id TEXT PRIMARY KEY, niche TEXT NOT NULL, city TEXT NOT NULL, max_results INTEGER NOT NULL,
                    status TEXT NOT NULL, found INTEGER NOT NULL DEFAULT 0, processed INTEGER NOT NULL DEFAULT 0, excel_path TEXT,
                    error TEXT, created_at TEXT NOT NULL, finished_at TEXT);
                CREATE TABLE leads (id INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
                    name TEXT NOT NULL, category TEXT, address TEXT, phone TEXT, phone_kind TEXT NOT NULL, website TEXT, rating REAL,
                    review_count INTEGER, maps_url TEXT NOT NULL, email TEXT, email_kind TEXT, website_needed_reasons TEXT NOT NULL,
                    website_improvements TEXT NOT NULL, meta_needed INTEGER NOT NULL, meta_reasons TEXT NOT NULL, priority TEXT NOT NULL,
                    status TEXT NOT NULL DEFAULT 'new', notes TEXT NOT NULL DEFAULT '', created_at TEXT NOT NULL, UNIQUE (job_id, maps_url));
                INSERT INTO jobs VALUES ('j1', 'dentist', 'Surat', 10, 'done', 2, 2, NULL, NULL, '2026-12-30T10:00:00+00:00', NULL);
                INSERT INTO leads (job_id, name, phone_kind, maps_url, website_needed_reasons, website_improvements, meta_needed,
                    meta_reasons, priority, status, notes, created_at) VALUES
                    ('j1', 'Mavani', 'mobile', 'm/x!1s0xaa:0xbb!3d1', '[]', '[]', 0, '[]', 'warm', 'new', '', '2026-12-30T10:00:00+00:00'),
                    ('j1', 'Mavani', 'mobile', 'm/x!1s0xaa:0xbb!3d2', '[]', '[]', 0, '[]', 'hot', 'contacted', 'busy, try 5pm', '2026-12-30T10:00:00+00:00'),
                    ('j1', 'Other', 'mobile', 'm/y!1s0xcc:0xdd', '[]', '[]', 0, '[]', 'hot', 'new', '', '2026-12-30T10:00:00+00:00');",
            )
            .unwrap();
        }
        let repo = SqliteLeadRepository::open(&path).unwrap();
        let leads = repo.list_leads(&LeadFilter { job_id: Some("j1".into()), ..Default::default() }).unwrap();
        assert_eq!(leads.len(), 2);
        let mavani = leads.iter().find(|l| l.listing.name == "Mavani").unwrap();
        assert_eq!((mavani.id, mavani.status, mavani.notes.as_str()), (2, LeadStatus::Contacted, "busy, try 5pm"), "the worked copy is kept");
        drop(repo);
        SqliteLeadRepository::open(&path).unwrap();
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
