use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
}
str_enum!(JobStatus { Queued => "queued", Running => "running", Done => "done", Failed => "failed" });

/// One "niche in city" crawl run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrawlJob {
    pub id: String,
    pub niche: String,
    pub city: String,
    pub limit: u32,
    pub status: JobStatus,
    pub found: u32,
    pub processed: u32,
    pub excel_path: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// User who started the crawl (`None` for CLI runs and older jobs).
    pub requested_by: Option<i64>,
}

impl CrawlJob {
    pub fn new(niche: &str, city: &str, limit: u32) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            niche: niche.trim().to_string(),
            city: city.trim().to_string(),
            limit,
            status: JobStatus::Queued,
            found: 0,
            processed: 0,
            excel_path: None,
            error: None,
            created_at: Utc::now(),
            finished_at: None,
            requested_by: None,
        }
    }
}
