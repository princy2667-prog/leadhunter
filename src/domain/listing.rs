use serde::{Deserialize, Serialize};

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
}

impl BusinessListing {
    pub fn has_website(&self) -> bool {
        self.website.as_deref().is_some_and(|w| !w.trim().is_empty())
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
