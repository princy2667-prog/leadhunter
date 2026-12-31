//! Lead analysis rules: website audit, why a website is needed, Meta marketing, priority.

use std::sync::LazyLock;

use chrono::Utc;
use regex::Regex;
use scraper::{Html, Selector};

use super::contact::{classify_phone, pick_best_email};
use crate::domain::lead::{Lead, LeadStatus, MetaAdvice, PhoneKind, Priority, WebsiteAudit};
use crate::domain::listing::BusinessListing;

pub const UNREACHABLE: &str = "Website not reachable / broken";

static COPYRIGHT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:©|&copy;|&#169;|copyright)\s*(?:(?:19|20)\d{2}\s*(?:-|–|&ndash;)\s*)?((?:19|20)\d{2})").unwrap()
});

fn select<'a>(doc: &'a Html, css: &str) -> impl Iterator<Item = scraper::ElementRef<'a>> + 'a {
    let sel = Selector::parse(css).unwrap();
    doc.select(&sel).collect::<Vec<_>>().into_iter()
}

fn meta_content(doc: &Html, name: &str) -> Option<String> {
    select(doc, "meta[name]")
        .find(|m| m.value().attr("name").is_some_and(|n| n.eq_ignore_ascii_case(name)))
        .and_then(|m| m.value().attr("content").map(|c| c.trim().to_string()))
}

fn hrefs(doc: &Html) -> Vec<String> {
    select(doc, "a[href]")
        .filter_map(|a| a.value().attr("href"))
        .map(|h| h.trim().to_lowercase())
        .collect()
}

/// Audits a loaded website. `contact_html` is the contact page, if one was found.
pub fn audit_website(home_html: &str, contact_html: Option<&str>, final_url: &str, load_ms: u64, current_year: i32) -> WebsiteAudit {
    let home = Html::parse_document(home_html);
    let contact = contact_html.map(Html::parse_document);
    let raw = format!("{}\n{}", home_html, contact_html.unwrap_or("")).to_lowercase();
    let mut links = hrefs(&home);
    if let Some(c) = &contact {
        links.extend(hrefs(c));
    }
    let mut issues = Vec::new();

    if !final_url.trim().to_lowercase().starts_with("https://") {
        issues.push("Not secure: site does not use HTTPS".to_string());
    }
    if meta_content(&home, "viewport").is_none() {
        issues.push("Not mobile-friendly: missing viewport meta tag".to_string());
    }
    if load_ms > 3000 {
        issues.push(format!("Slow loading: took {:.1}s (target under 3s)", load_ms as f64 / 1000.0));
    }
    let title = select(&home, "title").next().map(|t| t.text().collect::<String>());
    if title.is_none_or(|t| t.trim().is_empty()) {
        issues.push("Missing page title".to_string());
    }
    if meta_content(&home, "description").is_none_or(|d| d.is_empty()) {
        issues.push("Missing meta description (hurts Google ranking)".to_string());
    }
    if select(&home, "h1").next().is_none() {
        issues.push("No H1 heading".to_string());
    }
    let missing_alt = select(&home, "img").filter(|i| i.value().attr("alt").is_none()).count();
    if missing_alt >= 3 {
        issues.push(format!("{missing_alt} images missing alt text"));
    }
    if !links.iter().any(|h| h.starts_with("tel:")) {
        issues.push("No click-to-call phone link".to_string());
    }
    let whatsapp = ["wa.me/", "api.whatsapp.com", "web.whatsapp.com", "whatsapp://"];
    if !whatsapp.iter().any(|w| raw.contains(w)) {
        issues.push("No WhatsApp chat button".to_string());
    }
    let has_form = select(&home, "form").next().is_some() || contact.as_ref().is_some_and(|c| select(c, "form").next().is_some());
    if !has_form {
        issues.push("No contact form".to_string());
    }
    let has_analytics = ["gtag(", "googletagmanager.com", "google-analytics.com"].iter().any(|s| raw.contains(s));
    if !has_analytics {
        issues.push("No Google Analytics / Tag Manager tracking".to_string());
    }
    let has_schema = raw.contains("application/ld+json")
        || raw.contains("itemtype=\"https://schema.org")
        || raw.contains("itemtype=\"http://schema.org");
    if !has_schema {
        issues.push("No structured data (schema.org) for local SEO".to_string());
    }
    let year = COPYRIGHT_RE
        .captures_iter(home_html)
        .filter_map(|c| c[1].parse::<i32>().ok())
        .max();
    if let Some(y) = year.filter(|y| *y < current_year - 1) {
        issues.push(format!("Outdated copyright year ({y})"));
    }

    WebsiteAudit {
        reachable: true,
        issues,
        has_meta_pixel: raw.contains("connect.facebook.net") && raw.contains("fbq("),
        has_facebook: links.iter().any(|h| h.contains("facebook.com/") && !h.contains("facebook.com/tr") && !h.contains("sharer")),
        has_instagram: links.iter().any(|h| h.contains("instagram.com/")),
        has_analytics,
    }
}

/// Audit result for a site that failed to load.
pub fn unreachable_audit() -> WebsiteAudit {
    WebsiteAudit { reachable: false, issues: vec![UNREACHABLE.to_string()], ..Default::default() }
}

/// Why a business without a website needs one. Empty when it has a website.
pub fn website_needed_reasons(listing: &BusinessListing) -> Vec<String> {
    if listing.has_website() {
        return Vec::new();
    }
    let mut reasons = vec![
        "No website: customers searching on Google can't see services, prices or photos".to_string(),
        "Relies only on the Google Maps listing — no owned online presence".to_string(),
        "Cannot take online bookings or enquiries 24×7".to_string(),
    ];
    let reviews = listing.reviews();
    let rating = listing.rating.unwrap_or(0.0);
    if reviews >= 50 && rating >= 4.0 {
        reasons.push(format!("Strong reputation ({rating:.1}★, {reviews} reviews) not turned into a website"));
    }
    if reviews < 20 {
        reasons.push(format!("Few reviews ({reviews}) — a website with testimonials builds trust"));
    }
    reasons
}

pub fn meta_advice(listing: &BusinessListing, audit: Option<&WebsiteAudit>) -> MetaAdvice {
    let mut reasons = Vec::new();
    let site = audit.filter(|_| listing.has_website());
    match site {
        None => reasons.push("No website — Facebook/Instagram ads are the fastest way to get enquiries".to_string()),
        Some(a) if !a.has_meta_pixel => reasons.push("No Meta Pixel installed — can't run retargeting ads".to_string()),
        Some(_) => {}
    }
    if !site.is_some_and(|a| a.has_facebook) {
        reasons.push("No Facebook page linked".to_string());
    }
    if !site.is_some_and(|a| a.has_instagram) {
        reasons.push("No Instagram profile linked".to_string());
    }
    if listing.reviews() < 50 {
        reasons.push(format!("Low online visibility ({} reviews)", listing.reviews()));
    }
    MetaAdvice { needed: !reasons.is_empty(), reasons }
}

pub fn priority(listing: &BusinessListing, audit: Option<&WebsiteAudit>, meta: &MetaAdvice) -> Priority {
    let issues = audit.map_or(0, |a| a.issues.len());
    let unreachable = audit.is_some_and(|a| !a.reachable);
    if !listing.has_website() || unreachable || issues >= 5 {
        Priority::Hot
    } else if issues >= 2 || meta.needed {
        Priority::Warm
    } else {
        Priority::Cold
    }
}

/// Runs every rule over one business and returns the lead to save.
pub fn build_lead(job_id: &str, listing: BusinessListing, audit: Option<&WebsiteAudit>, emails: &[String]) -> Lead {
    let meta = meta_advice(&listing, audit);
    Lead {
        id: 0,
        job_id: job_id.to_string(),
        phone_kind: listing.phone.as_deref().map_or(PhoneKind::Unknown, classify_phone),
        email: pick_best_email(emails, listing.website.as_deref()),
        website_needed_reasons: website_needed_reasons(&listing),
        website_improvements: if listing.has_website() { audit.map(|a| a.issues.clone()).unwrap_or_default() } else { Vec::new() },
        priority: priority(&listing, audit, &meta),
        meta,
        status: LeadStatus::New,
        notes: String::new(),
        created_at: Utc::now(),
        assigned_to: None,
        assigned_name: None,
        follow_up_on: None,
        listing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_SITE: &str = r#"<html><head><title>Smile Dental</title>
        <meta name="viewport" content="width=device-width"><meta name="Description" content="Best dentist in Surat">
        <script type="application/ld+json">{}</script><script>gtag('config','G-1');</script>
        <script src="https://connect.facebook.net/en_US/fbevents.js"></script><script>fbq('init','1');</script>
        </head><body><h1>Smile</h1><img src="a.jpg" alt="a"><a href="tel:+919876543210">Call</a>
        <a href="https://wa.me/919876543210">WhatsApp</a><form></form>
        <a href="https://facebook.com/smile">fb</a><a href="https://instagram.com/smile">ig</a>
        <footer>© 2019 - 2026 Smile Dental</footer></body></html>"#;

    fn listing(website: Option<&str>, rating: f64, reviews: u32) -> BusinessListing {
        BusinessListing {
            name: "Smile Dental".into(),
            website: website.map(String::from),
            rating: Some(rating),
            review_count: Some(reviews),
            phone: Some("+91 98765 43210".into()),
            maps_url: "https://www.google.com/maps/place/x".into(),
            ..Default::default()
        }
    }

    #[test]
    fn good_site_has_no_issues() {
        let audit = audit_website(GOOD_SITE, None, "https://smile.in/", 1200, 2026);
        assert_eq!(audit.issues, Vec::<String>::new());
        assert!(audit.has_meta_pixel && audit.has_facebook && audit.has_instagram && audit.has_analytics);
    }

    #[test]
    fn bare_site_lists_every_issue() {
        let html = "<html><body><img src=1><img src=2><img src=3><p>Copyright 2018</p></body></html>";
        let audit = audit_website(html, None, "http://old.in/", 5200, 2026);
        assert_eq!(audit.issues, vec![
            "Not secure: site does not use HTTPS",
            "Not mobile-friendly: missing viewport meta tag",
            "Slow loading: took 5.2s (target under 3s)",
            "Missing page title",
            "Missing meta description (hurts Google ranking)",
            "No H1 heading",
            "3 images missing alt text",
            "No click-to-call phone link",
            "No WhatsApp chat button",
            "No contact form",
            "No Google Analytics / Tag Manager tracking",
            "No structured data (schema.org) for local SEO",
            "Outdated copyright year (2018)",
        ]);
    }

    #[test]
    fn contact_page_form_counts() {
        let audit = audit_website("<html></html>", Some("<form></form>"), "https://a.in", 100, 2026);
        assert!(!audit.issues.iter().any(|i| i == "No contact form"));
    }

    #[test]
    fn no_website_reasons_include_reputation() {
        let reasons = website_needed_reasons(&listing(None, 4.6, 120));
        assert_eq!(reasons.len(), 4);
        assert_eq!(reasons[3], "Strong reputation (4.6★, 120 reviews) not turned into a website");
        let few = website_needed_reasons(&listing(None, 3.0, 5));
        assert_eq!(few.last().unwrap(), "Few reviews (5) — a website with testimonials builds trust");
        assert!(website_needed_reasons(&listing(Some("https://a.in"), 4.0, 5)).is_empty());
    }

    #[test]
    fn meta_not_needed_for_well_marketed_site() {
        let l = listing(Some("https://smile.in"), 4.5, 200);
        let audit = audit_website(GOOD_SITE, None, "https://smile.in/", 1200, 2026);
        let meta = meta_advice(&l, Some(&audit));
        assert!(!meta.needed, "{:?}", meta.reasons);
        assert_eq!(priority(&l, Some(&audit), &meta), Priority::Cold);
    }

    #[test]
    fn no_website_lead_is_hot_and_needs_meta() {
        let lead = build_lead("job", listing(None, 4.0, 10), None, &[]);
        assert_eq!(lead.priority, Priority::Hot);
        assert!(lead.meta.needed);
        assert_eq!(lead.meta.reasons[0], "No website — Facebook/Instagram ads are the fastest way to get enquiries");
        assert_eq!(lead.phone_kind, PhoneKind::Mobile);
        assert!(lead.website_improvements.is_empty());
    }

    #[test]
    fn unreachable_site_is_hot() {
        let audit = unreachable_audit();
        let lead = build_lead("job", listing(Some("https://dead.in"), 4.0, 100), Some(&audit), &[]);
        assert_eq!(lead.priority, Priority::Hot);
        assert_eq!(lead.website_improvements, vec![UNREACHABLE]);
    }
}
