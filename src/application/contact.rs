//! Email / phone extraction and classification. Pure functions.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use scraper::{Html, Selector};
use url::Url;

use crate::domain::lead::{Email, EmailKind, PhoneKind};

static EMAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[a-z0-9][a-z0-9._%+-]*@[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,24}").unwrap()
});

const IGNORED_EXTENSIONS: &[&str] = &[".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg", ".ico", ".bmp"];
const IGNORED_DOMAINS: &[&str] = &[
    "example.com", "domain.com", "email.com", "sentry.io", "wixpress.com", "sentry-next.wixpress.com",
];
const PERSONAL_DOMAINS: &[&str] = &[
    "gmail.com", "googlemail.com", "yahoo.com", "yahoo.co.in", "ymail.com", "hotmail.com",
    "outlook.com", "live.com", "rediffmail.com", "icloud.com", "aol.com", "protonmail.com", "proton.me",
];

/// All email addresses in a page (mailto links and text), lower-cased, junk removed, first-seen order.
pub fn extract_emails(html: &str) -> Vec<String> {
    let text = html.replace("%40", "@").replace("&#64;", "@").replace("&#x40;", "@");
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in EMAIL_RE.find_iter(&text) {
        let email = m.as_str().trim_end_matches('.').to_lowercase();
        if IGNORED_EXTENSIONS.iter().any(|ext| email.ends_with(ext)) {
            continue;
        }
        let domain = email_domain(&email);
        if IGNORED_DOMAINS.iter().any(|d| domain == *d || domain.ends_with(&format!(".{d}"))) {
            continue;
        }
        if seen.insert(email.clone()) {
            out.push(email);
        }
    }
    out
}

pub fn email_domain(email: &str) -> &str {
    email.rsplit_once('@').map(|(_, d)| d).unwrap_or("")
}

pub fn classify_email(email: &str) -> EmailKind {
    if PERSONAL_DOMAINS.contains(&email_domain(email)) {
        EmailKind::Personal
    } else {
        EmailKind::Work
    }
}

/// The website's host without `www.`.
pub fn site_domain(website: &str) -> Option<String> {
    let with_scheme = if website.contains("://") { website.to_string() } else { format!("http://{website}") };
    let url = Url::parse(&with_scheme).ok()?;
    Some(url.host_str()?.trim_start_matches("www.").to_lowercase())
}

/// Best single email: work email on the site's own domain, then any work email, then a personal one.
pub fn pick_best_email(emails: &[String], website: Option<&str>) -> Option<Email> {
    let work: Vec<&String> = emails.iter().filter(|e| classify_email(e) == EmailKind::Work).collect();
    if let Some(site) = website.and_then(site_domain) {
        let own = work.iter().find(|e| {
            let d = email_domain(e);
            d == site || d.ends_with(&format!(".{site}")) || site.ends_with(&format!(".{d}"))
        });
        if let Some(e) = own {
            return Some(Email { address: (*e).clone(), kind: EmailKind::Work });
        }
    }
    if let Some(e) = work.first() {
        return Some(Email { address: (*e).clone(), kind: EmailKind::Work });
    }
    emails
        .iter()
        .find(|e| classify_email(e) == EmailKind::Personal)
        .map(|e| Email { address: e.clone(), kind: EmailKind::Personal })
}

/// Guesses the number type from its format (tuned for Indian numbers).
/// Google Maps writes landlines with the STD code as its own group ("079 2656 1234")
/// and mobiles as 5+5 digits ("098250 12345"), which tells them apart.
pub fn classify_phone(phone: &str) -> PhoneKind {
    let mut digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    if digits.len() == 12 && digits.starts_with("91") {
        digits.drain(..2);
    } else if digits.len() == 11 && digits.starts_with('0') {
        digits.drain(..1);
    }
    if digits.starts_with("1800") {
        return PhoneKind::TollFree;
    }
    if digits.len() == 10 {
        let groups = national_groups(phone);
        if groups.len() >= 2 && (2..=4).contains(&groups[0].len()) {
            return PhoneKind::Landline;
        }
        return match digits.as_bytes()[0] {
            b'6'..=b'9' => PhoneKind::Mobile,
            _ => PhoneKind::Landline,
        };
    }
    if digits.len() >= 6 {
        PhoneKind::Landline
    } else {
        PhoneKind::Unknown
    }
}

/// `https://wa.me/<number>` for a mobile number, so the lead can be messaged in one click.
/// Numbers without a `+country` prefix are taken as Indian (+91).
pub fn whatsapp_link(phone: &str) -> Option<String> {
    if classify_phone(phone) != PhoneKind::Mobile {
        return None;
    }
    let digits: String = phone.chars().filter(char::is_ascii_digit).collect();
    let international = if phone.trim_start().starts_with('+') {
        digits
    } else {
        let national = digits.trim_start_matches('0');
        match national.len() {
            10 => format!("91{national}"),
            12 if national.starts_with("91") => national.to_string(),
            _ => return None,
        }
    };
    Some(format!("https://wa.me/{international}"))
}

/// Digit groups of the number without the country code and trunk `0`.
fn national_groups(phone: &str) -> Vec<String> {
    let mut groups: Vec<String> = phone
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '(' | ')' | '.'))
        .map(|g| g.chars().filter(char::is_ascii_digit).collect::<String>())
        .filter(|g| !g.is_empty())
        .collect();
    if phone.trim_start().starts_with('+') && groups.len() > 1 {
        groups.remove(0);
    }
    if let Some(first) = groups.first_mut() {
        if first.starts_with('0') {
            first.remove(0);
        }
    }
    groups
}

/// First same-site link whose URL or text mentions "contact".
pub fn find_contact_link(html: &str, base_url: &str) -> Option<String> {
    let base = Url::parse(base_url).ok()?;
    let host = base.host_str()?.trim_start_matches("www.").to_string();
    let doc = Html::parse_document(html);
    let sel = Selector::parse("a[href]").unwrap();
    for a in doc.select(&sel) {
        let Some(href) = a.value().attr("href").map(str::trim) else { continue };
        let lower = href.to_lowercase();
        if lower.starts_with("mailto:") || lower.starts_with("tel:") || lower.starts_with("javascript:") || lower.starts_with('#') {
            continue;
        }
        let text = a.text().collect::<String>().to_lowercase();
        if !lower.contains("contact") && !text.contains("contact") {
            continue;
        }
        let Ok(url) = base.join(href) else { continue };
        if url.host_str().map(|h| h.trim_start_matches("www.")) != Some(host.as_str()) {
            continue;
        }
        if url.as_str().trim_end_matches('/') == base.as_str().trim_end_matches('/') {
            continue;
        }
        return Some(url.to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn whatsapp_links_for_mobiles_only() {
        assert_eq!(whatsapp_link("098250 12345").as_deref(), Some("https://wa.me/919825012345"));
        assert_eq!(whatsapp_link("+91 98765 43210").as_deref(), Some("https://wa.me/919876543210"));
        assert_eq!(whatsapp_link("079 2656 1234"), None);
        assert_eq!(whatsapp_link("1800 123 4567"), None);
    }

    use super::*;

    #[test]
    fn extracts_mailto_and_text_emails_without_junk() {
        let html = r#"<a href="mailto:Info@SmileDental.in">Mail</a> write to owner.smile@gmail.com.
            <img src="logo@2x.png"> test@example.com 7f3a@sentry.wixpress.com info%40smiledental.in"#;
        assert_eq!(extract_emails(html), vec!["info@smiledental.in", "owner.smile@gmail.com"]);
    }

    #[test]
    fn classifies_email_kind() {
        assert_eq!(classify_email("abc@gmail.com"), EmailKind::Personal);
        assert_eq!(classify_email("abc@rediffmail.com"), EmailKind::Personal);
        assert_eq!(classify_email("info@smiledental.in"), EmailKind::Work);
    }

    #[test]
    fn prefers_work_email_on_own_domain() {
        let emails = vec!["me@gmail.com".to_string(), "x@agency.com".to_string(), "hi@smile.in".to_string()];
        let best = pick_best_email(&emails, Some("https://www.smile.in/about")).unwrap();
        assert_eq!(best, Email { address: "hi@smile.in".into(), kind: EmailKind::Work });
        let only_personal = vec!["me@gmail.com".to_string()];
        assert_eq!(pick_best_email(&only_personal, None).unwrap().kind, EmailKind::Personal);
        assert_eq!(pick_best_email(&[], None), None);
    }

    #[test]
    fn classifies_indian_phone_formats() {
        assert_eq!(classify_phone("+91 98765 43210"), PhoneKind::Mobile);
        assert_eq!(classify_phone("098250 12345"), PhoneKind::Mobile);
        assert_eq!(classify_phone("9876543210"), PhoneKind::Mobile);
        assert_eq!(classify_phone("079 2656 1234"), PhoneKind::Landline);
        assert_eq!(classify_phone("0261 234 5678"), PhoneKind::Landline);
        assert_eq!(classify_phone("+91 22 1234 5678"), PhoneKind::Landline);
        assert_eq!(classify_phone("1800-123-4567"), PhoneKind::TollFree);
        assert_eq!(classify_phone("123"), PhoneKind::Unknown);
    }

    #[test]
    fn finds_same_site_contact_link() {
        let html = r#"<a href="https://facebook.com/contact">fb</a><a href="mailto:a@b.com">Contact</a>
            <a href="/contact-us/">Reach us</a>"#;
        assert_eq!(
            find_contact_link(html, "https://www.smile.in/").as_deref(),
            Some("https://www.smile.in/contact-us/")
        );
        assert_eq!(find_contact_link("<a href='/about'>About</a>", "https://smile.in/"), None);
    }
}
