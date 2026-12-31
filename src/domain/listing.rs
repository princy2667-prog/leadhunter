use serde::{Deserialize, Serialize};

use super::site::{classify_site, SiteKind};

/// Stable id of a Google Maps place: the `0x…:0x…` feature id inside its URL. Ads and organic
/// results link the same place with slightly different coordinates, so compare this.
pub fn place_key(url: &str) -> String {
    static ID_RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"!1s(0x[0-9a-f]+:0x[0-9a-f]+)").unwrap());
    ID_RE.captures(url).map_or_else(|| url.to_string(), |c| c[1].to_string())
}

/// Whether Google Maps says the business is open. Unknown reads as open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BusinessStatus {
    #[default]
    Open,
    TemporarilyClosed,
    PermanentlyClosed,
}
str_enum!(BusinessStatus { Open => "open", TemporarilyClosed => "temporarily_closed", PermanentlyClosed => "permanently_closed" });

impl BusinessStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::TemporarilyClosed => "Temporarily closed",
            Self::PermanentlyClosed => "Permanently closed",
        }
    }
}

/// A business as read from its Google Maps listing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BusinessListing {
    pub name: String,
    pub category: Option<String>,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub website: Option<String>,
    pub rating: Option<f64>,
    pub review_count: Option<u32>,
    pub maps_url: String,
    #[serde(default)]
    pub business_status: BusinessStatus,
    /// Whether opening hours are listed; `None` when the page didn't say.
    #[serde(default)]
    pub has_hours: Option<bool>,
}

impl BusinessListing {
    /// What the listed website really is (own site, free builder, social page, directory...).
    pub fn site_kind(&self) -> SiteKind {
        classify_site(self.website.as_deref())
    }

    /// True only for a real website: a Facebook page or a JustDial listing does not count.
    pub fn has_website(&self) -> bool {
        self.site_kind().is_real_site()
    }

    pub fn place_key(&self) -> String {
        place_key(&self.maps_url)
    }

    pub fn reviews(&self) -> u32 {
        self.review_count.unwrap_or(0)
    }

    /// Latitude and longitude, read from the Maps link (`!3d<lat>!4d<lng>`, or `@<lat>,<lng>`).
    pub fn coordinates(&self) -> Option<(f64, f64)> {
        static PLACE: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"!3d(-?\d+\.\d+)!4d(-?\d+\.\d+)").unwrap());
        static AT: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"@(-?\d+\.\d+),(-?\d+\.\d+)").unwrap());
        let c = PLACE.captures(&self.maps_url).or_else(|| AT.captures(&self.maps_url))?;
        Some((c[1].parse().ok()?, c[2].parse().ok()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str) -> Option<(f64, f64)> {
        BusinessListing { maps_url: url.into(), ..Default::default() }.coordinates()
    }

    #[test]
    fn reads_coordinates_from_maps_links() {
        assert_eq!(
            at("https://www.google.com/maps/place/Mavani/data=!4m7!3m6!1s0x3be:0xe8f!8m2!3d21.2141435!4d72.8866544"),
            Some((21.2141435, 72.8866544))
        );
        assert_eq!(at("https://www.google.com/maps/place/X/@-6.2,106.8,17z"), Some((-6.2, 106.8)));
        assert_eq!(at("https://www.google.com/maps/place/X"), None);
    }
}
