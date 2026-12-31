//! Writes one workbook per crawl:
//! sheet 1 "All Leads - Analysis", sheet 2 "No Website - Call List" (no real website: none, a social page
//! or a directory listing). Rows come best score first.

use std::path::PathBuf;

use anyhow::Result;
use chrono::Local;
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Url, Workbook, Worksheet};

use crate::application::ports::{EmployeeSummary, ReportWriter};
use crate::application::contact::whatsapp_link;
use crate::domain::job::CrawlJob;
use crate::domain::lead::{Lead, Priority};
use crate::domain::listing::BusinessStatus;
use crate::domain::team::Activity;

pub const SHEET_ANALYSIS: &str = "All Leads - Analysis";
pub const SHEET_CALL_LIST: &str = "No Website - Call List";

const ANALYSIS_COLUMNS: &[(&str, f64)] = &[
    ("Business Name", 28.0), ("Category", 18.0), ("Website Type", 16.0), ("Website", 30.0),
    ("Why They Need a Website", 55.0), ("Website Improvements", 55.0), ("Email", 30.0), ("Email Type", 15.0),
    ("Needs Meta Marketing", 12.0), ("Meta Marketing Reasons", 48.0), ("Phone", 18.0), ("WhatsApp", 14.0), ("Rating", 8.0),
    ("Reviews", 9.0), ("Priority", 9.0), ("Score", 7.0), ("Why This Score", 48.0), ("On Google Maps", 18.0),
    ("Google Maps Link", 16.0),
];

const CALL_LIST_COLUMNS: &[(&str, f64)] = &[
    ("Business Name", 30.0), ("Phone", 18.0), ("Number Type", 20.0), ("WhatsApp", 14.0), ("Category", 20.0),
    ("Address", 45.0), ("Rating", 8.0), ("Reviews", 9.0), ("Score", 7.0), ("Listed Link", 28.0), ("Coordinates", 22.0),
    ("Google Maps Link", 16.0),
];

pub struct ExcelReportWriter {
    out_dir: PathBuf,
}

impl ExcelReportWriter {
    pub fn new(out_dir: PathBuf) -> Self {
        Self { out_dir }
    }
}

/// Keeps letters and digits; everything else becomes `_`. Safe on Windows.
pub fn sanitize(s: &str) -> String {
    let cleaned: String = s.trim().chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).collect();
    let collapsed = cleaned.split('_').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("_");
    let short: String = collapsed.chars().take(40).collect();
    if short.is_empty() { "leads".into() } else { short }
}

/// Each reason on its own bulleted line.
pub fn bullets(items: &[String]) -> String {
    items.iter().map(|i| format!("• {i}")).collect::<Vec<_>>().join("\n")
}

struct Styles {
    header: Format,
    cell: Format,
    hot: Format,
    warm: Format,
    cold: Format,
}

impl Styles {
    fn new() -> Self {
        let cell = Format::new().set_text_wrap().set_align(FormatAlign::Top);
        let fill = |rgb| cell.clone().set_bold().set_background_color(Color::RGB(rgb));
        Self {
            header: Format::new()
                .set_bold()
                .set_text_wrap()
                .set_font_color(Color::White)
                .set_background_color(Color::RGB(0x1F4E78))
                .set_align(FormatAlign::VerticalCenter)
                .set_border(FormatBorder::Thin),
            hot: fill(0xF8CBAD),
            warm: fill(0xFFE699),
            cold: fill(0xD9D9D9),
            cell,
        }
    }

    fn priority(&self, p: Priority) -> &Format {
        match p {
            Priority::Hot => &self.hot,
            Priority::Warm => &self.warm,
            Priority::Cold => &self.cold,
        }
    }
}

fn header(ws: &mut Worksheet, columns: &[(&str, f64)], style: &Format) -> Result<()> {
    for (col, (title, width)) in columns.iter().enumerate() {
        ws.write_string_with_format(0, col as u16, *title, style)?;
        ws.set_column_width(col as u16, *width)?;
    }
    ws.set_row_height(0, 30)?;
    ws.set_freeze_panes(1, 0)?;
    Ok(())
}

fn text(ws: &mut Worksheet, row: u32, col: u16, value: Option<&str>, fmt: &Format) -> Result<()> {
    ws.write_string_with_format(row, col, value.unwrap_or(""), fmt)?;
    Ok(())
}

fn link(ws: &mut Worksheet, row: u32, col: u16, url: Option<&str>, label: Option<&str>, fmt: &Format) -> Result<()> {
    let Some(url) = url.filter(|u| !u.is_empty()) else { return text(ws, row, col, None, fmt) };
    let written = match label {
        Some(l) => ws.write_url_with_text(row, col, Url::new(url), l).map(|_| ()),
        None => ws.write_url(row, col, Url::new(url)).map(|_| ()),
    };
    if written.is_err() {
        // Too long or invalid for an Excel hyperlink: keep it as plain text.
        text(ws, row, col, Some(url), fmt)?;
    }
    Ok(())
}

fn number(ws: &mut Worksheet, row: u32, col: u16, value: Option<f64>, fmt: &Format) -> Result<()> {
    match value {
        Some(v) => ws.write_number_with_format(row, col, v, fmt).map(|_| ())?,
        None => text(ws, row, col, None, fmt)?,
    }
    Ok(())
}

fn write_analysis(ws: &mut Worksheet, leads: &[Lead], s: &Styles) -> Result<()> {
    ws.set_name(SHEET_ANALYSIS)?;
    header(ws, ANALYSIS_COLUMNS, &s.header)?;
    for (i, lead) in leads.iter().enumerate() {
        let r = i as u32 + 1;
        let l = &lead.listing;
        let c = &s.cell;
        text(ws, r, 0, Some(&l.name), c)?;
        text(ws, r, 1, l.category.as_deref(), c)?;
        text(ws, r, 2, Some(lead.site_kind.label()), c)?;
        link(ws, r, 3, l.website.as_deref(), None, c)?;
        text(ws, r, 4, Some(&bullets(&lead.website_needed_reasons)), c)?;
        text(ws, r, 5, Some(&bullets(&lead.website_improvements)), c)?;
        text(ws, r, 6, lead.email.as_ref().map(|e| e.address.as_str()), c)?;
        text(ws, r, 7, lead.email.as_ref().map(|e| e.kind.label()), c)?;
        text(ws, r, 8, Some(if lead.meta.needed { "Yes" } else { "No" }), c)?;
        text(ws, r, 9, Some(&bullets(&lead.meta.reasons)), c)?;
        text(ws, r, 10, l.phone.as_deref(), c)?;
        link(ws, r, 11, l.phone.as_deref().and_then(whatsapp_link).as_deref(), Some("Chat"), c)?;
        number(ws, r, 12, l.rating, c)?;
        number(ws, r, 13, l.review_count.map(f64::from), c)?;
        text(ws, r, 14, Some(lead.priority.label()), s.priority(lead.priority))?;
        number(ws, r, 15, Some(f64::from(lead.score)), s.priority(lead.priority))?;
        text(ws, r, 16, Some(&bullets(&lead.score_reasons)), c)?;
        let maps_status = match (l.business_status, l.has_hours) {
            (BusinessStatus::Open, Some(false)) => "Open, no hours listed",
            (status, _) => status.label(),
        };
        text(ws, r, 17, Some(maps_status), c)?;
        link(ws, r, 18, Some(&l.maps_url), Some("Open in Maps"), c)?;
    }
    ws.autofilter(0, 0, leads.len() as u32, ANALYSIS_COLUMNS.len() as u16 - 1)?;
    Ok(())
}

fn write_call_list(ws: &mut Worksheet, leads: &[&Lead], s: &Styles) -> Result<()> {
    ws.set_name(SHEET_CALL_LIST)?;
    header(ws, CALL_LIST_COLUMNS, &s.header)?;
    for (i, lead) in leads.iter().enumerate() {
        let r = i as u32 + 1;
        let l = &lead.listing;
        let c = &s.cell;
        text(ws, r, 0, Some(&l.name), c)?;
        text(ws, r, 1, Some(l.phone.as_deref().unwrap_or("Not listed")), c)?;
        text(ws, r, 2, Some(if l.phone.is_some() { lead.phone_kind.label() } else { "" }), c)?;
        link(ws, r, 3, l.phone.as_deref().and_then(whatsapp_link).as_deref(), Some("Chat"), c)?;
        text(ws, r, 4, l.category.as_deref(), c)?;
        text(ws, r, 5, l.address.as_deref(), c)?;
        number(ws, r, 6, l.rating, c)?;
        number(ws, r, 7, l.review_count.map(f64::from), c)?;
        number(ws, r, 8, Some(f64::from(lead.score)), s.priority(lead.priority))?;
        link(ws, r, 9, l.website.as_deref(), None, c)?;
        text(ws, r, 10, l.coordinates().map(|(lat, lng)| format!("{lat:.6}, {lng:.6}")).as_deref(), c)?;
        link(ws, r, 11, Some(&l.maps_url), Some("Open in Maps"), c)?;
    }
    ws.autofilter(0, 0, leads.len() as u32, CALL_LIST_COLUMNS.len() as u16 - 1)?;
    Ok(())
}

impl ReportWriter for ExcelReportWriter {
    fn write(&self, job: &CrawlJob, leads: &[Lead]) -> Result<PathBuf> {
        std::fs::create_dir_all(&self.out_dir)?;
        let file = format!("{}_{}_{}.xlsx", sanitize(&job.niche), sanitize(&job.city), Local::now().format("%Y%m%d_%H%M%S"));
        let path = self.out_dir.join(file);
        let styles = Styles::new();
        let mut workbook = Workbook::new();
        write_analysis(workbook.add_worksheet(), leads, &styles)?;
        // Who to call: no real website, still in business.
        let no_website: Vec<&Lead> = leads
            .iter()
            .filter(|l| !l.listing.has_website() && l.listing.business_status != BusinessStatus::PermanentlyClosed)
            .collect();
        write_call_list(workbook.add_worksheet(), &no_website, &styles)?;
        workbook.save(&path)?;
        Ok(path)
    }
}

/// The Admin's export: "Team Summary" (one row per person) and "Activity" (the feed, newest first).
pub fn activity_report_bytes(summary: &[EmployeeSummary], feed: &[Activity]) -> Result<Vec<u8>> {
    let mut wb = Workbook::new();
    let header = Format::new().set_bold().set_background_color(Color::RGB(0x1F4E78)).set_font_color(Color::White).set_border(FormatBorder::Thin);
    let cell = Format::new().set_border(FormatBorder::Thin).set_align(FormatAlign::Top).set_text_wrap();
    let local = |t: chrono::DateTime<chrono::Utc>| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string();

    let ws = wb.add_worksheet().set_name("Team Summary")?;
    let columns: &[(&str, f64)] = &[
        ("Employee", 22.0), ("Username", 16.0), ("Role", 10.0), ("Calls", 8.0), ("Call outcomes", 40.0), ("Emails sent", 11.0),
        ("Emails failed", 12.0), ("Leads claimed", 13.0), ("Became interested", 16.0), ("Won", 8.0), ("Last active", 18.0),
    ];
    for (col, (name, width)) in columns.iter().enumerate() {
        ws.write_with_format(0, col as u16, *name, &header)?;
        ws.set_column_width(col as u16, *width)?;
    }
    for (i, r) in summary.iter().enumerate() {
        let row = i as u32 + 1;
        let outcomes = r.calls_by_outcome.iter().map(|(k, v)| format!("{}: {v}", k.replace('_', " "))).collect::<Vec<_>>().join(", ");
        ws.write_with_format(row, 0, &r.user.display_name, &cell)?;
        ws.write_with_format(row, 1, &r.user.username, &cell)?;
        ws.write_with_format(row, 2, r.user.role.as_str(), &cell)?;
        ws.write_with_format(row, 3, r.calls, &cell)?;
        ws.write_with_format(row, 4, outcomes, &cell)?;
        ws.write_with_format(row, 5, r.emails_sent, &cell)?;
        ws.write_with_format(row, 6, r.emails_failed, &cell)?;
        ws.write_with_format(row, 7, r.claimed, &cell)?;
        ws.write_with_format(row, 8, r.interested, &cell)?;
        ws.write_with_format(row, 9, r.won, &cell)?;
        ws.write_with_format(row, 10, r.last_active.map(local).unwrap_or_default(), &cell)?;
    }
    ws.set_freeze_panes(1, 0)?;

    let ws = wb.add_worksheet().set_name("Activity")?;
    for (col, (name, width)) in [("Time", 18.0), ("Employee", 18.0), ("Action", 18.0), ("Lead", 30.0), ("Detail", 60.0)].iter().enumerate() {
        ws.write_with_format(0, col as u16, *name, &header)?;
        ws.set_column_width(col as u16, *width)?;
    }
    for (i, a) in feed.iter().enumerate() {
        let row = i as u32 + 1;
        ws.write_with_format(row, 0, local(a.created_at), &cell)?;
        ws.write_with_format(row, 1, a.username.as_deref().unwrap_or("-"), &cell)?;
        ws.write_with_format(row, 2, a.kind.as_str().replace('_', " "), &cell)?;
        ws.write_with_format(row, 3, a.lead_name.as_deref().unwrap_or(""), &cell)?;
        ws.write_with_format(row, 4, &a.detail, &cell)?;
    }
    ws.set_freeze_panes(1, 0)?;
    ws.autofilter(0, 0, feed.len() as u32, 4)?;
    Ok(wb.save_to_buffer()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::analyzer::build_lead;
    use crate::domain::listing::BusinessListing;

    #[test]
    fn sanitizes_file_names() {
        assert_eq!(sanitize(" Café & Bakery / Surat "), "Café_Bakery_Surat");
        assert_eq!(sanitize("???"), "leads");
    }

    #[test]
    fn bullets_reasons() {
        assert_eq!(bullets(&["a".into(), "b".into()]), "• a\n• b");
        assert_eq!(bullets(&[]), "");
    }

    #[test]
    fn writes_workbook_with_both_sheets() {
        let dir = tempfile::tempdir().unwrap();
        let job = CrawlJob::new("dentist", "Surat", 5);
        let with_site = BusinessListing { name: "A".into(), website: Some("https://a.in".into()), maps_url: "https://maps/a".into(), ..Default::default() };
        let no_site = BusinessListing { name: "B".into(), phone: Some("98765 43210".into()), maps_url: "https://maps/b".into(), ..Default::default() };
        let leads = vec![build_lead(&job.id, with_site, None, &[]), build_lead(&job.id, no_site, None, &[])];
        let path = ExcelReportWriter::new(dir.path().to_path_buf()).write(&job, &leads).unwrap();
        assert!(path.file_name().unwrap().to_string_lossy().starts_with("dentist_Surat_"));
        assert!(std::fs::metadata(&path).unwrap().len() > 1000);
    }
}
