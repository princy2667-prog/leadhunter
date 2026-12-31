use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use super::listing::BusinessListing;
use super::site::{SiteFailure, SiteKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmailKind {
    Work,
    Personal,
}
str_enum!(EmailKind { Work => "work", Personal => "personal" });

impl EmailKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Work => "Work",
            Self::Personal => "Gmail/Personal",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Email {
    pub address: String,
    pub kind: EmailKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhoneKind {
    Mobile,
    Landline,
    TollFree,
    Unknown,
}
str_enum!(PhoneKind { Mobile => "mobile", Landline => "landline", TollFree => "toll_free", Unknown => "unknown" });

impl PhoneKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Mobile => "Private (mobile)",
            Self::Landline => "Company (landline)",
            Self::TollFree => "Company (toll-free)",
            Self::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Hot,
    Warm,
    Cold,
}
str_enum!(Priority { Hot => "hot", Warm => "warm", Cold => "cold" });

impl Priority {
    /// Hot from 65 points, Warm from 45.
    pub fn from_score(score: u8) -> Self {
        match score {
            65.. => Self::Hot,
            45.. => Self::Warm,
            _ => Self::Cold,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Hot => "Hot",
            Self::Warm => "Warm",
            Self::Cold => "Cold",
        }
    }
}

/// Where a lead is in your sales follow-up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeadStatus {
    New,
    Contacted,
    Interested,
    Won,
    Lost,
}
str_enum!(LeadStatus { New => "new", Contacted => "contacted", Interested => "interested", Won => "won", Lost => "lost" });

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MetaAdvice {
    pub needed: bool,
    pub reasons: Vec<String>,
}

/// What the website audit found.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WebsiteAudit {
    /// Set when the site doesn't work: then `issues` holds just its message.
    pub failure: Option<SiteFailure>,
    pub issues: Vec<String>,
    pub has_meta_pixel: bool,
    pub has_facebook: bool,
    pub has_instagram: bool,
    pub has_analytics: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lead {
    pub id: i64,
    pub job_id: String,
    #[serde(flatten)]
    pub listing: BusinessListing,
    pub phone_kind: PhoneKind,
    pub email: Option<Email>,
    pub website_needed_reasons: Vec<String>,
    pub website_improvements: Vec<String>,
    pub meta: MetaAdvice,
    /// What the listed website really is.
    pub site_kind: SiteKind,
    /// 0-100: how much they need us and how likely they are to buy. Sets `priority`.
    pub score: u8,
    /// Each point the score got or lost, e.g. "+40 No website".
    pub score_reasons: Vec<String>,
    pub priority: Priority,
    pub status: LeadStatus,
    pub notes: String,
    pub created_at: DateTime<Utc>,
    /// Employee working this lead; `None` while it is in the shared pool.
    pub assigned_to: Option<i64>,
    pub assigned_name: Option<String>,
    /// Date the assigned employee promised to call back.
    pub follow_up_on: Option<NaiveDate>,
}
