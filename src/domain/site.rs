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
}
