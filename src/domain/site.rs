//! What the "website" on a Maps listing really is. Many small businesses link a Facebook page,
//! a JustDial listing or a free builder subdomain there: those are sales openings, not websites.

use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteKind {
    /// Nothing listed.
    None,
    /// A social profile or chat link (Facebook, Instagram, WhatsApp, Linktree...).
    Social,
    /// A listing on someone else's directory (JustDial, Practo, IndiaMART...).
    Directory,
    /// A site on a free builder's subdomain (business.site, wixsite.com, blogspot.com...).
    FreeBuilder,
    /// A site on the business's own domain.
    Own,
}
str_enum!(SiteKind { None => "none", Social => "social", Directory => "directory", FreeBuilder => "free_builder", Own => "own" });

impl SiteKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::None => "No website",
            Self::Social => "Social page only",
            Self::Directory => "Directory listing only",
            Self::FreeBuilder => "Free builder site",
            Self::Own => "Own website",
        }
    }

    /// A page the business controls and that we can audit.
    pub fn is_real_site(&self) -> bool {
        matches!(self, Self::FreeBuilder | Self::Own)
    }
}

const SOCIAL: &[&str] = &[
    "facebook.com", "fb.com", "fb.me", "instagram.com", "instagr.am", "linkedin.com", "twitter.com", "x.com",
    "youtube.com", "youtu.be", "pinterest.com", "wa.me", "whatsapp.com", "t.me", "telegram.me", "linktr.ee",
    "linkin.bio", "bio.link", "beacons.ai", "taplink.cc",
];
const DIRECTORY: &[&str] = &[
    "justdial.com", "jsdl.in", "practo.com", "lybrate.com", "indiamart.com", "tradeindia.com", "sulekha.com",
    "zomato.com", "swiggy.com", "magicpin.in", "dineout.co.in", "urbancompany.com", "nobroker.in", "housing.com",
    "99acres.com", "magicbricks.com", "yelp.com", "tripadvisor.com", "tripadvisor.in", "booking.com",
    "makemytrip.com", "goibibo.com", "g.page", "maps.app.goo.gl", "goo.gl", "g.co", "business.google.com",
    "maps.google.com", "bit.ly",
];
const FREE_BUILDERS: &[&str] = &[
    "business.site", "sites.google.com", "wixsite.com", "wix.com", "blogspot.com", "blogspot.in", "wordpress.com",
    "weebly.com", "godaddysites.com", "grexa.site", "webflow.io", "netlify.app", "vercel.app", "github.io",
    "square.site", "mystrikingly.com", "strikingly.com", "jimdosite.com", "jimdofree.com", "carrd.co", "site123.me",
    "mydukaan.io", "dukaan.app", "myshopify.com", "zohosites.com", "zohosites.in", "web.app", "firebaseapp.com",
    "000webhostapp.com", "ueniweb.com", "yolasite.com", "webnode.page", "webnode.com", "tilda.ws", "framer.website",
    "framer.ai", "my.canva.site", "canva.site", "hpage.com", "bizhat.com", "quicksite.in", "ueni.com",
];

/// The host without `www.` / `m.`, lower-cased.
pub fn site_host(website: &str) -> Option<String> {
    let website = website.trim();
    let with_scheme = if website.contains("://") { website.to_string() } else { format!("http://{website}") };
    let host = Url::parse(&with_scheme).ok()?.host_str()?.to_lowercase();
    let host = host.strip_prefix("www.").or_else(|| host.strip_prefix("m.")).unwrap_or(&host).to_string();
    Some(host)
}

fn on(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

pub fn classify_site(website: Option<&str>) -> SiteKind {
    let Some(website) = website.map(str::trim).filter(|w| !w.is_empty()) else { return SiteKind::None };
    let Some(host) = site_host(website) else { return SiteKind::Own };
    if on(&host, SOCIAL) {
        SiteKind::Social
    } else if on(&host, DIRECTORY) {
        SiteKind::Directory
    } else if on(&host, FREE_BUILDERS) {
        SiteKind::FreeBuilder
    } else {
        SiteKind::Own
    }
}

/// A readable platform name for a social or directory host ("Facebook", "JustDial", ...).
pub fn platform_name(website: &str) -> String {
    let host = site_host(website).unwrap_or_default();
    let known = [
        ("facebook.com", "Facebook"), ("fb.com", "Facebook"), ("fb.me", "Facebook"), ("instagram.com", "Instagram"),
        ("instagr.am", "Instagram"), ("wa.me", "WhatsApp"), ("whatsapp.com", "WhatsApp"), ("linktr.ee", "Linktree"),
        ("linkedin.com", "LinkedIn"), ("youtube.com", "YouTube"), ("x.com", "X"), ("twitter.com", "X"),
        ("justdial.com", "JustDial"), ("jsdl.in", "JustDial"), ("practo.com", "Practo"), ("indiamart.com", "IndiaMART"),
        ("sulekha.com", "Sulekha"), ("zomato.com", "Zomato"), ("swiggy.com", "Swiggy"),
    ];
    if let Some((_, name)) = known.iter().find(|(d, _)| on(&host, &[d])) {
        return name.to_string();
    }
    host
}

/// Path words that mean the site belongs to a business with several branches.
pub fn lists_branches(website: &str) -> bool {
    let lower = website.to_lowercase();
    ["/locations/", "/location/", "/branches/", "/branch/", "/our-clinics/", "/centres/", "/centers/", "/stores/"]
        .iter()
        .any(|p| lower.contains(p))
}

/// Why a listed website doesn't work. Found by a second, plain request after the browser fails,
/// or by reading a page that loads but is a parking, suspension or placeholder page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiteFailure {
    /// The domain doesn't resolve: never registered, expired or deleted.
    DomainGone,
    /// The domain resolves but nothing answers on it.
    NoServer,
    /// HTTPS certificate invalid or expired: browsers show a security warning.
    BadCertificate,
    /// The server answers with an error (5xx).
    ServerError,
    /// The home page itself is missing (404 / 410).
    NotFound,
    /// A domain parking or "for sale" page.
    Parked,
    /// The hosting account is suspended or expired.
    Suspended,
    /// A default server page, "coming soon" or "under construction".
    Placeholder,
    /// Nothing came back in time, both in the browser and on a plain request. May be temporary.
    NoAnswer,
}

impl SiteFailure {
    pub const ALL: [Self; 9] = [
        Self::DomainGone, Self::NoServer, Self::BadCertificate, Self::ServerError, Self::NotFound,
        Self::Parked, Self::Suspended, Self::Placeholder, Self::NoAnswer,
    ];

    /// The line shown to the salesperson (stored with the lead's website improvements).
    pub fn message(&self) -> &'static str {
        match self {
            Self::DomainGone => "Website is down: the domain does not exist or has expired",
            Self::NoServer => "Website is down: no server answers at this address",
            Self::BadCertificate => "Website shows a security warning: its HTTPS certificate is invalid",
            Self::ServerError => "Website is down: the server returns an error",
            Self::NotFound => "Website is broken: the home page is missing (404)",
            Self::Parked => "Website is gone: the domain is parked or for sale",
            Self::Suspended => "Website is down: the hosting account is suspended or expired",
            Self::Placeholder => "Website is only a placeholder (coming soon / default server page)",
            Self::NoAnswer => "Website did not respond when checked (may be temporary)",
        }
    }

    /// True when we are sure the site is broken; `NoAnswer` may just be a slow day.
    pub fn is_certain(&self) -> bool {
        *self != Self::NoAnswer
    }

    /// Reads a stored message back. Leads saved before these checks say only "not reachable".
    pub fn from_issue(issue: &str) -> Option<Self> {
        if issue == "Website not reachable / broken" {
            return Some(Self::NoAnswer);
        }
        Self::ALL.into_iter().find(|f| f.message() == issue)
    }
}

/// Spots a page that loads but is not the business's site: parking, suspension, placeholder.
/// Only short pages are judged, so a real site that mentions "coming soon" is not caught.
pub fn dead_page(html: &str) -> Option<SiteFailure> {
    let lower = html.to_lowercase();
    if lower.contains("cgi-sys/suspendedpage") {
        return Some(SiteFailure::Suspended);
    }
    let text = visible_text(&lower);
    if text.len() > 2500 {
        return None;
    }
    const SUSPENDED: &[&str] = &[
        "account suspended", "account has been suspended", "website is suspended", "site has been suspended",
        "hosting has expired", "hosting account has expired", "this site is currently unavailable",
    ];
    const PARKED: &[&str] = &[
        "domain is for sale", "domain may be for sale", "buy this domain", "domain is parked", "parked free",
        "domain has expired", "domain name has expired", "this domain is available", "hugedomains", "sedoparking",
        "parkingcrew", "afternic", "bodis.com", "is for sale!",
    ];
    const PLACEHOLDER: &[&str] = &[
        "coming soon", "under construction", "launching soon", "website is under maintenance", "welcome to nginx",
        "apache2 ubuntu default page", "apache2 debian default page", "it works!", "index of /", "default web page",
        "future home of something quite cool", "web server's default page", "hostinger: your website is",
    ];
    let has = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if has(SUSPENDED) {
        Some(SiteFailure::Suspended)
    } else if has(PARKED) {
        Some(SiteFailure::Parked)
    } else if has(PLACEHOLDER) {
        Some(SiteFailure::Placeholder)
    } else {
        None
    }
}

/// Page text without scripts, styles and tags, spaces collapsed. Good enough for phrase checks.
fn visible_text(lower_html: &str) -> String {
    static BLOCKS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<(script|style|noscript)\b.*?</(script|style|noscript)>").unwrap());
    static TAGS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<[^>]*>").unwrap());
    let no_blocks = BLOCKS.replace_all(lower_html, " ");
    let text = TAGS.replace_all(&no_blocks, " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_what_maps_calls_a_website() {
        let kind = |w: &str| classify_site(Some(w));
        assert_eq!(classify_site(None), SiteKind::None);
        assert_eq!(classify_site(Some("  ")), SiteKind::None);
        assert_eq!(kind("https://www.facebook.com/omtailors"), SiteKind::Social);
        assert_eq!(kind("https://m.facebook.com/omtailors"), SiteKind::Social);
        assert_eq!(kind("instagram.com/kanttailors"), SiteKind::Social);
        assert_eq!(kind("https://wa.me/919876543210"), SiteKind::Social);
        assert_eq!(kind("https://linktr.ee/smile"), SiteKind::Social);
        assert_eq!(kind("https://www.justdial.com/Surat/Om-Tailors/123"), SiteKind::Directory);
        assert_eq!(kind("https://www.practo.com/surat/clinic/x"), SiteKind::Directory);
        assert_eq!(kind("https://perfect-mens.grexa.site/"), SiteKind::FreeBuilder);
        assert_eq!(kind("https://smile-dental.business.site/"), SiteKind::FreeBuilder);
        assert_eq!(kind("https://rahul.wixsite.com/tailor"), SiteKind::FreeBuilder);
        assert_eq!(kind("https://sites.google.com/view/rahul"), SiteKind::FreeBuilder);
        assert_eq!(kind("https://www.khenidentalcare.com/locations/swastik-plaza/"), SiteKind::Own);
        assert_eq!(kind("http://www.vaghaniorthodontics.com/"), SiteKind::Own);
        // A name that merely contains a platform word is still the business's own domain.
        assert_eq!(kind("https://facebookfriendlydental.in"), SiteKind::Own);
        assert_eq!(kind("https://notwix.com"), SiteKind::Own);
    }

    #[test]
    fn names_platforms_and_spots_branch_sites() {
        assert_eq!(platform_name("https://m.facebook.com/omtailors"), "Facebook");
        assert_eq!(platform_name("https://www.justdial.com/Surat/x"), "JustDial");
        assert_eq!(platform_name("https://linktr.ee/a"), "Linktree");
        assert!(lists_branches("https://www.khenidentalcare.com/locations/swastik-plaza/"));
        assert!(!lists_branches("https://smile.in/contact"));
    }

    #[test]
    fn reads_failure_messages_back_including_old_ones() {
        for f in SiteFailure::ALL {
            assert_eq!(SiteFailure::from_issue(f.message()), Some(f));
        }
        assert_eq!(SiteFailure::from_issue("Website not reachable / broken"), Some(SiteFailure::NoAnswer));
        assert_eq!(SiteFailure::from_issue("Not mobile friendly"), None);
    }

    #[test]
    fn spots_parked_suspended_and_placeholder_pages() {
        assert_eq!(dead_page("<html><body><h1>Account Suspended</h1></body></html>"), Some(SiteFailure::Suspended));
        assert_eq!(dead_page("<iframe src='/cgi-sys/suspendedpage.cgi'></iframe>"), Some(SiteFailure::Suspended));
        assert_eq!(dead_page("<title>smile.in</title><p>This domain is for sale! Contact HugeDomains</p>"), Some(SiteFailure::Parked));
        assert_eq!(dead_page("<h1>Welcome to nginx!</h1>"), Some(SiteFailure::Placeholder));
        assert_eq!(dead_page("<h1>Coming Soon</h1><script>var x='lots of code';</script>"), Some(SiteFailure::Placeholder));
        // An app that draws itself with JavaScript looks empty to a plain request: not judged dead.
        assert_eq!(dead_page("<html><body><div id=root></div><script>render()</script></body></html>"), None);
        let real = format!("<h1>Smile Dental</h1><p>New branch coming soon!</p><p>{}</p>", "Root canal, implants and braces. ".repeat(100));
        assert_eq!(dead_page(&real), None);
    }
}
