//! Lead analysis rules: website audit, why a website is needed, Meta marketing, priority.

use std::sync::LazyLock;

use chrono::Utc;
use regex::Regex;
use scraper::{Html, Selector};

use super::contact::{classify_phone, pick_best_email};
use super::ports::LeadRepository;
use crate::domain::lead::{Lead, LeadStatus, MetaAdvice, PhoneKind, Priority, WebsiteAudit};
use crate::domain::listing::{BusinessListing, BusinessStatus};
use crate::domain::site::{lists_branches, platform_name, SiteFailure, SiteKind};


/// Bump when the rules change: leads saved under an older version are re-scored on startup.
pub const SCORE_VERSION: u32 = 2;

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
        failure: None,
        issues,
        has_meta_pixel: raw.contains("connect.facebook.net") && raw.contains("fbq("),
        has_facebook: links.iter().any(|h| h.contains("facebook.com/") && !h.contains("facebook.com/tr") && !h.contains("sharer")),
        has_instagram: links.iter().any(|h| h.contains("instagram.com/")),
        has_analytics,
    }
}

/// Audit result for a site that failed to load.
/// The audit of a site that doesn't work: its one problem is that.
pub fn broken_audit(failure: SiteFailure) -> WebsiteAudit {
    WebsiteAudit { failure: Some(failure), issues: vec![failure.message().to_string()], ..Default::default() }
}

/// Why a business without a real website needs one. Empty when it has one.
pub fn website_needed_reasons(listing: &BusinessListing) -> Vec<String> {
    let site = listing.website.as_deref().unwrap_or("");
    let mut reasons = match listing.site_kind() {
        SiteKind::Own | SiteKind::FreeBuilder => return Vec::new(),
        SiteKind::None => vec![
            "No website: customers searching on Google can't see services, prices or photos".to_string(),
            "Relies only on the Google Maps listing — no owned online presence".to_string(),
        ],
        SiteKind::Social => vec![
            format!("Its only \"website\" is a {} page: it doesn't come up in Google searches like a real site", platform_name(site)),
            "No owned online presence: the platform controls the page and its reach".to_string(),
        ],
        SiteKind::Directory => vec![
            format!("Its only \"website\" is a {} listing: customers see competitors on the same page", platform_name(site)),
            "No owned online presence: the directory controls the page".to_string(),
        ],
    };
    reasons.push("Cannot take online bookings or enquiries 24×7".to_string());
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
    let listed = listing.website.as_deref().map(platform_name).unwrap_or_default();
    match site {
        None => reasons.push("No website — Facebook/Instagram ads are the fastest way to get enquiries".to_string()),
        Some(a) if !a.has_meta_pixel => reasons.push("No Meta Pixel installed — can't run retargeting ads".to_string()),
        Some(_) => {}
    }
    if !site.is_some_and(|a| a.has_facebook) && listed != "Facebook" {
        reasons.push("No Facebook page linked".to_string());
    }
    if !site.is_some_and(|a| a.has_instagram) && listed != "Instagram" {
        reasons.push("No Instagram profile linked".to_string());
    }
    if listing.reviews() < 50 {
        reasons.push(format!("Low online visibility ({} reviews)", listing.reviews()));
    }
    MetaAdvice { needed: !reasons.is_empty(), reasons }
}

/// Points for each website problem; the rest of an audit's issues count 1.
const ISSUE_POINTS: &[(&str, u32)] = &[
    ("Not mobile-friendly", 10), ("Not secure", 8), ("Slow loading", 6), ("Missing page title", 4), ("Outdated copyright", 4),
    ("No click-to-call", 3), ("No WhatsApp", 3), ("No contact form", 3), ("Missing meta description", 2), ("No H1", 2),
    ("No Google Analytics", 2),
];
pub const FREE_BUILDER_ISSUE: &str = "Free website builder address: no own domain, looks less trustworthy";

fn issue_points(issues: &[String]) -> u32 {
    issues
        .iter()
        .filter(|i| i.as_str() != FREE_BUILDER_ISSUE)
        .map(|i| ISSUE_POINTS.iter().find(|(k, _)| i.contains(k)).map_or(1, |(_, p)| *p))
        .sum()
}

/// 0-100 and the reason for every point. Need (no or bad website) counts most; fit (an active business
/// we can reach) next; very large businesses and chains lose points because they rarely buy from us.
pub fn lead_score(listing: &BusinessListing, audit: Option<&WebsiteAudit>, phone_kind: PhoneKind, has_email: bool) -> (u8, Vec<String>) {
    let mut points: i32 = 0;
    let mut reasons = Vec::new();
    let mut add = |p: i32, why: String| {
        points += p;
        reasons.push(if p < 0 { format!("{p} {why}") } else { format!("+{p} {why}") });
    };
    let site = listing.website.as_deref().unwrap_or("");
    let failure = audit.and_then(|a| a.failure);
    match listing.site_kind() {
        SiteKind::None => add(40, "No website".into()),
        SiteKind::Social => add(40, format!("Only a {} page, no website", platform_name(site))),
        SiteKind::Directory => add(35, format!("Only a {} listing, no website", platform_name(site))),
        _ if failure.is_some_and(|f| f.is_certain()) => add(35, failure.unwrap().message().into()),
        _ if failure.is_some() => add(20, failure.unwrap().message().into()),
        kind => {
            let issues = audit.map(|a| a.issues.as_slice()).unwrap_or_default();
            let cap = if kind == SiteKind::FreeBuilder {
                add(25, "Free builder site, no own domain".into());
                15
            } else {
                30
            };
            let found = issues.iter().filter(|i| i.as_str() != FREE_BUILDER_ISSUE).count();
            if found > 0 {
                add(issue_points(issues).min(cap) as i32, format!("Website problems ({found} found)"));
            }
            if audit.is_some_and(|a| !a.has_meta_pixel) {
                add(5, "No Meta Pixel: not running ads".into());
            }
        }
    }
    let reviews = listing.reviews();
    match reviews {
        100.. => add(15, format!("Established business ({reviews} reviews)")),
        30..=99 => add(10, format!("Active business ({reviews} reviews)")),
        10..=29 => add(5, format!("Some reviews ({reviews})")),
        _ => add(0, format!("Very few reviews ({reviews}): may be new or very small")),
    }
    match listing.rating {
        Some(r) if r >= 4.0 => add(5, format!("Well rated ({r:.1}★)")),
        Some(r) if r < 3.5 && reviews >= 5 => add(-5, format!("Poorly rated ({r:.1}★)")),
        _ => {}
    }
    match (listing.phone.is_some(), phone_kind) {
        (false, _) => add(-15, "No phone number listed".into()),
        (true, PhoneKind::Mobile) => add(10, "Mobile number: likely reaches the owner".into()),
        (true, PhoneKind::Landline | PhoneKind::TollFree) => add(5, "Company phone number".into()),
        (true, PhoneKind::Unknown) => {}
    }
    if has_email {
        add(5, "Email found".into());
    }
    if reviews >= 1000 {
        add(-20, format!("Very large business ({reviews} reviews): likely has an agency already"));
    }
    if lists_branches(site) {
        add(-15, "Website lists several branches: probably a chain".into());
    }
    if listing.has_hours == Some(false) {
        add(5, "No opening hours on Google: the listing is incomplete".into());
    }
    match listing.business_status {
        BusinessStatus::PermanentlyClosed => add(-100, "Permanently closed on Google Maps: do not call".into()),
        BusinessStatus::TemporarilyClosed => add(-25, "Temporarily closed on Google Maps".into()),
        BusinessStatus::Open => {}
    }
    (points.clamp(0, 100) as u8, reasons)
}

/// Runs every rule over one business and returns the lead to save.
pub fn build_lead(job_id: &str, listing: BusinessListing, audit: Option<&WebsiteAudit>, emails: &[String]) -> Lead {
    // A social page or directory listing is not a website: its "audit" means nothing.
    let audit = audit.filter(|_| listing.has_website());
    let meta = meta_advice(&listing, audit);
    let site_kind = listing.site_kind();
    let phone_kind = listing.phone.as_deref().map_or(PhoneKind::Unknown, classify_phone);
    let email = pick_best_email(emails, listing.website.as_deref());
    let mut website_improvements = audit.map(|a| a.issues.clone()).unwrap_or_default();
    if site_kind == SiteKind::FreeBuilder {
        website_improvements.insert(0, FREE_BUILDER_ISSUE.to_string());
    }
    let (score, score_reasons) = lead_score(&listing, audit, phone_kind, email.is_some());
    Lead {
        id: 0,
        job_id: job_id.to_string(),
        phone_kind,
        email,
        website_needed_reasons: website_needed_reasons(&listing),
        website_improvements,
        priority: Priority::from_score(score),
        site_kind,
        score,
        score_reasons,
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

/// Re-runs the rules over a saved lead, from what was stored when it was crawled.
/// Keeps everything the team did with it (status, notes, owner, follow-up).
pub fn rescore(lead: &Lead) -> Lead {
    let has_reason = |text: &str| lead.meta.reasons.iter().any(|r| r.starts_with(text));
    let failure = lead.website_improvements.iter().find_map(|i| SiteFailure::from_issue(i));
    let issues: Vec<String> = match failure {
        Some(f) => vec![f.message().to_string()],
        None => lead.website_improvements.iter().filter(|i| i.as_str() != FREE_BUILDER_ISSUE).cloned().collect(),
    };
    let audit = WebsiteAudit {
        failure,
        has_meta_pixel: !has_reason("No Meta Pixel"),
        has_facebook: !has_reason("No Facebook page"),
        has_instagram: !has_reason("No Instagram profile"),
        has_analytics: !issues.iter().any(|i| i.starts_with("No Google Analytics")),
        issues,
    };
    let emails: Vec<String> = lead.email.iter().map(|e| e.address.clone()).collect();
    let fresh = build_lead(&lead.job_id, lead.listing.clone(), Some(&audit), &emails);
    Lead {
        id: lead.id,
        status: lead.status,
        notes: lead.notes.clone(),
        created_at: lead.created_at,
        assigned_to: lead.assigned_to,
        assigned_name: lead.assigned_name.clone(),
        follow_up_on: lead.follow_up_on,
        ..fresh
    }
}

/// Re-scores every saved lead analysed under older rules. Returns how many changed.
pub fn rescore_saved(repo: &dyn LeadRepository) -> anyhow::Result<usize> {
    let old = repo.leads_to_rescore(SCORE_VERSION)?;
    for lead in &old {
        repo.save_analysis(&rescore(lead), SCORE_VERSION)?;
    }
    Ok(old.len())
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
        assert_eq!(build_lead("job", l, Some(&audit), &[]).priority, Priority::Cold, "a well-built site is not worth calling");
    }

    #[test]
    fn no_website_lead_needs_meta() {
        let lead = build_lead("job", listing(None, 4.0, 10), None, &[]);
        assert_eq!(lead.priority, Priority::Warm, "no website but only 10 reviews: {:?}", lead.score_reasons);
        assert!(lead.meta.needed);
        assert_eq!(lead.meta.reasons[0], "No website — Facebook/Instagram ads are the fastest way to get enquiries");
        assert_eq!(lead.phone_kind, PhoneKind::Mobile);
        assert!(lead.website_improvements.is_empty());
    }

    #[test]
    fn dead_site_is_hot_but_a_silent_one_counts_less() {
        let dead = build_lead("job", listing(Some("https://dead.in"), 4.0, 100), Some(&broken_audit(SiteFailure::DomainGone)), &[]);
        assert_eq!(dead.priority, Priority::Hot, "{:?}", dead.score_reasons);
        assert_eq!(dead.website_improvements, vec![SiteFailure::DomainGone.message()]);
        assert_eq!(dead.score_reasons[0], format!("+35 {}", SiteFailure::DomainGone.message()));
        let silent = build_lead("job", listing(Some("https://slow.in"), 4.0, 100), Some(&broken_audit(SiteFailure::NoAnswer)), &[]);
        assert_eq!(dead.score - silent.score, 15);
    }

    #[test]
    fn closed_businesses_and_missing_hours() {
        let mut l = listing(None, 4.8, 136);
        let open = build_lead("job", l.clone(), None, &[]).score;
        l.has_hours = Some(false);
        assert_eq!(build_lead("job", l.clone(), None, &[]).score, open + 5);
        l.business_status = BusinessStatus::TemporarilyClosed;
        assert_eq!(build_lead("job", l.clone(), None, &[]).score, open + 5 - 25);
        l.business_status = BusinessStatus::PermanentlyClosed;
        let closed = build_lead("job", l, None, &[]);
        assert_eq!((closed.score, closed.priority), (0, Priority::Cold));
        assert!(closed.score_reasons.last().unwrap().starts_with("-100 Permanently closed"));
    }

    #[test]
    fn rescore_reads_old_unreachable_sites_as_not_answering() {
        let mut old = build_lead("job", listing(Some("https://slow.in"), 4.0, 100), Some(&bare_audit()), &[]);
        old.website_improvements = vec!["Website not reachable / broken".into()];
        let fresh = rescore(&old);
        assert_eq!(fresh.website_improvements, vec![SiteFailure::NoAnswer.message()]);
        assert_eq!(fresh.score_reasons[0], format!("+20 {}", SiteFailure::NoAnswer.message()));
    }

    fn bare_audit() -> WebsiteAudit {
        audit_website("<html><body>hi</body></html>", None, "http://x.in/", 4000, 2026)
    }

    #[test]
    fn established_business_without_website_is_hot() {
        let lead = build_lead("job", listing(None, 4.8, 136), None, &[]);
        assert_eq!((lead.score, lead.priority), (70, Priority::Hot), "{:?}", lead.score_reasons);
        assert_eq!(lead.score_reasons[0], "+40 No website");
    }

    #[test]
    fn social_page_counts_as_no_website_and_is_not_audited() {
        let l = listing(Some("https://www.facebook.com/omtailors"), 4.7, 60);
        let lead = build_lead("job", l, Some(&bare_audit()), &[]);
        assert_eq!(lead.site_kind, SiteKind::Social);
        assert!(lead.website_improvements.is_empty(), "a Facebook page isn't audited");
        assert!(lead.website_needed_reasons[0].contains("Facebook page"), "{:?}", lead.website_needed_reasons);
        assert!(!lead.meta.reasons.iter().any(|r| r == "No Facebook page linked"));
        assert_eq!(lead.score_reasons[0], "+40 Only a Facebook page, no website");
        assert_eq!(lead.priority, Priority::Hot);
        assert!(!lead.listing.has_website());
    }

    #[test]
    fn free_builder_site_is_flagged() {
        let l = listing(Some("https://perfect-mens.grexa.site/"), 5.0, 76);
        let lead = build_lead("job", l, Some(&audit_website(GOOD_SITE, None, "https://perfect-mens.grexa.site/", 900, 2026)), &[]);
        assert_eq!(lead.site_kind, SiteKind::FreeBuilder);
        assert_eq!(lead.website_improvements[0], FREE_BUILDER_ISSUE);
        assert!(lead.score_reasons.contains(&"+25 Free builder site, no own domain".to_string()), "{:?}", lead.score_reasons);
        assert_eq!(lead.priority, Priority::Warm);
    }

    #[test]
    fn chains_and_giants_score_low_even_with_problems() {
        let l = listing(Some("https://www.khenidentalcare.com/locations/swastik-plaza/"), 4.9, 1839);
        let lead = build_lead("job", l, Some(&bare_audit()), &["smile@khenidentalcare.com".to_string()]);
        assert!(lead.score_reasons.iter().any(|r| r.starts_with("-20 Very large business")));
        assert!(lead.score_reasons.iter().any(|r| r.starts_with("-15 Website lists several branches")));
        assert_eq!(lead.priority, Priority::Cold, "{:?}", lead.score_reasons);
    }

    #[test]
    fn many_small_problems_dont_make_a_lead_hot() {
        // The old rule made any site with 5+ problems Hot; cosmetic ones now count little.
        let html = r#"<html><head><title>x</title><meta name="viewport" content="w"></head><body><h1>x</h1>
            <a href="tel:1">c</a><form></form><img><img><img></body></html>"#;
        let lead = build_lead("job", listing(Some("https://ok.in"), 4.5, 40), Some(&audit_website(html, None, "https://ok.in", 900, 2026)), &[]);
        assert!(lead.website_improvements.len() >= 5);
        assert_ne!(lead.priority, Priority::Hot, "{:?}", lead.score_reasons);
    }

    #[test]
    fn no_phone_costs_points_and_score_stays_in_range() {
        let mut l = listing(None, 1.0, 0);
        l.phone = None;
        let lead = build_lead("job", l, None, &[]);
        assert!(lead.score_reasons.contains(&"-15 No phone number listed".to_string()));
        assert!(lead.score <= 100);
        assert_eq!(lead.priority, Priority::Cold);
    }

    #[test]
    fn saved_leads_are_rescored_once() {
        use crate::application::ports::{LeadFilter, LeadRepository};
        use crate::domain::job::CrawlJob;
        use crate::infrastructure::sqlite_repo::SqliteLeadRepository;
        let repo = SqliteLeadRepository::in_memory().unwrap();
        let job = CrawlJob::new("tailor", "Surat", 5);
        repo.create_job(&job).unwrap();
        let mut lead = build_lead(&job.id, listing(Some("https://facebook.com/omtailors"), 4.8, 136), None, &[]);
        let id = repo.save_lead(&lead).unwrap().id;
        lead.id = id;
        lead.score = 0;
        repo.save_analysis(&lead, 0).unwrap(); // as if saved by the old rules
        assert_eq!(rescore_saved(&repo).unwrap(), 1);
        assert_eq!(rescore_saved(&repo).unwrap(), 0, "already current");
        let saved = repo.list_leads(&LeadFilter::default()).unwrap().remove(0);
        assert_eq!((saved.score, saved.site_kind), (70, SiteKind::Social));
    }

    #[test]
    fn rescore_rebuilds_from_saved_fields_and_keeps_the_teams_work() {
        // A lead saved by the old rules: a Facebook link that was "audited" as a website.
        let mut old = build_lead("job", listing(Some("https://example-dental.in"), 4.6, 120), Some(&bare_audit()), &[]);
        old.listing.website = Some("https://facebook.com/smile".into());
        old.status = LeadStatus::Interested;
        old.notes = "call after 5".into();
        old.id = 7;
        let fresh = rescore(&old);
        assert_eq!((fresh.id, fresh.status, fresh.notes.as_str()), (7, LeadStatus::Interested, "call after 5"));
        assert_eq!(fresh.site_kind, SiteKind::Social);
        assert!(fresh.website_improvements.is_empty());
        assert_eq!(fresh.priority, Priority::Hot);
        // Rescoring a lead the new rules made gives the same result.
        let again = rescore(&fresh);
        assert_eq!((again.score, &again.score_reasons, &again.website_improvements), (fresh.score, &fresh.score_reasons, &fresh.website_improvements));
    }
}
