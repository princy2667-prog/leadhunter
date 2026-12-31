//! Sales-team types: who works the leads, and the record of what they did.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Employee,
}
str_enum!(Role { Admin => "admin", Employee => "employee" });

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub role: Role,
    pub active: bool,
    pub created_at: DateTime<Utc>,
}

impl User {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }
}

/// Every kind of action the activity log records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    Login,
    Logout,
    LoginFailed,
    CrawlRequested,
    LeadClaimed,
    LeadReleased,
    LeadReassigned,
    CallStarted,
    CallLogged,
    EmailSent,
    EmailFailed,
    StatusChanged,
    NoteChanged,
    ExcelDownloaded,
    UserCreated,
    UserDisabled,
    UserEnabled,
    PasswordReset,
    TemplateSaved,
    AccessRequested,
    AccessApproved,
    AccessRejected,
}
str_enum!(ActivityKind {
    Login => "login", Logout => "logout", LoginFailed => "login_failed", CrawlRequested => "crawl_requested",
    LeadClaimed => "lead_claimed", LeadReleased => "lead_released", LeadReassigned => "lead_reassigned",
    CallStarted => "call_started", CallLogged => "call_logged", EmailSent => "email_sent", EmailFailed => "email_failed",
    StatusChanged => "status_changed", NoteChanged => "note_changed", ExcelDownloaded => "excel_downloaded",
    UserCreated => "user_created", UserDisabled => "user_disabled", UserEnabled => "user_enabled", PasswordReset => "password_reset",
    TemplateSaved => "template_saved", AccessRequested => "access_requested", AccessApproved => "access_approved",
    AccessRejected => "access_rejected",
});

/// One line of the activity log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub id: i64,
    pub user_id: Option<i64>,
    pub username: Option<String>,
    pub lead_id: Option<i64>,
    pub lead_name: Option<String>,
    pub kind: ActivityKind,
    pub detail: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Interested,
    NotInterested,
    NoAnswer,
    Busy,
    WrongNumber,
    CallBack,
}
str_enum!(CallOutcome {
    Interested => "interested", NotInterested => "not_interested", NoAnswer => "no_answer",
    Busy => "busy", WrongNumber => "wrong_number", CallBack => "call_back",
});

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmailTemplate {
    pub id: i64,
    pub name: String,
    pub subject: String,
    pub body: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestStatus {
    Pending,
    Approved,
    Rejected,
}
str_enum!(RequestStatus { Pending => "pending", Approved => "approved", Rejected => "rejected" });

/// Someone asking the Admin for an account. Nobody can sign themselves up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccessRequest {
    pub id: i64,
    pub name: String,
    pub phone: String,
    pub email: String,
    pub message: String,
    pub status: RequestStatus,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    /// The account made when it was approved.
    pub user_id: Option<i64>,
}
