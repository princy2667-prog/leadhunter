//! Google Maps adapter. Every Maps-specific selector lives in this file,
//! so a Google layout change is a one-file fix. Each field is read by Google's
//! current class names first, then by page structure that doesn't depend on them.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use async_trait::async_trait;
use chromiumoxide::Page;
use serde::Deserialize;
use url::Url;

use super::browser::{current_url, eval_json, goto, BrowserSession};
use crate::application::ports::{Blocked, LeadSource};
use crate::domain::listing::{BusinessListing, BusinessStatus};

const NAV_TIMEOUT: Duration = Duration::from_secs(30);
const CAPTCHA_MSG: &str =
    "Google showed a CAPTCHA / unusual-traffic page. Wait a while before retrying, or run with --headful to see it.";

/// Finds the element that actually scrolls the results list: the feed, or its nearest scrolling parent.
const SCROLLER_JS: &str = r#"const scroller = feed => {
  if (feed.scrollHeight > feed.clientHeight) return feed;
  for (let p = feed.parentElement; p; p = p.parentElement) {
    const o = getComputedStyle(p).overflowY;
    if (o === 'auto' || o === 'scroll') return p;
  }
  return feed;
};"#;

/// Scrolls the results list to the bottom and reports what is on screen.
const FEED_JS: &str = r#"(() => {
  const captcha = location.href.includes('/sorry/') || !!document.querySelector('form#captcha-form, iframe[src*="recaptcha"]');
  const place = !!document.querySelector('h1.DUwDvf');
  const feed = document.querySelector('div[role="feed"]');
  if (!feed) return JSON.stringify({ feed: false, links: [], end: false, place, captcha });
  const box = scroller(feed);
  box.scrollTop = box.scrollHeight;
  const links = [...new Set([...feed.querySelectorAll('a[href*="/maps/place/"]')].map(a => a.href))];
  const end = /reached the end of the list/i.test(feed.innerText);
  return JSON.stringify({ feed: true, links, end, place, captcha });
})()"#;

/// Scrolls 200px up from the bottom. Followed by a scroll back down, it re-triggers
/// Maps' lazy loading when the list seems stuck.
const NUDGE_JS: &str = r#"(() => {
  const feed = document.querySelector('div[role="feed"]');
  if (feed) { const box = scroller(feed); box.scrollTop = Math.max(0, box.scrollHeight - box.clientHeight - 200); }
  return true;
})()"#;

/// Reads the open place panel.
const PLACE_JS: &str = r#"(() => {
  const q = s => document.querySelector(s);
  // Maps puts icon glyphs (private-use characters) and zero-width marks inside its text.
  const clean = s => s ? s.replace(/[\uE000-\uF8FF\u200B-\u200F\u2060\uFEFF]/g, '').trim() : null;
  const txt = e => (e && e.innerText) ? clean(e.innerText) : null;
  const label = (e, prefix) => e ? (clean((e.getAttribute('aria-label') || '').replace(prefix, ''))
    || txt(e.querySelector('div:last-of-type')) || txt(e)) : null;
  // The place heading is the first non-empty h1 outside the results list.
  const heading = [...document.querySelectorAll('h1')].find(h => !h.closest('[role="feed"]') && txt(h) && txt(h) !== 'Results');
  const name = txt(q('h1.DUwDvf')) || txt(q('div[role="main"] h1')) || txt(heading);
  const category = txt(q('button.DkEaL')) || txt(q('button[jsaction*="category"]'));
  const address = label(q('button[data-item-id="address"]'), /^Address:\s*/i);
  const web = q('a[data-item-id="authority"]');
  const phoneEl = q('button[data-item-id^="phone:tel:"]');
  let phone = label(phoneEl, /^Phone:\s*/i);
  if (!phone && phoneEl) phone = phoneEl.getAttribute('data-item-id').replace('phone:tel:', '');
  const ratingEl = q('div.F7nice span[aria-hidden="true"]');
  let rating = ratingEl ? parseFloat(ratingEl.innerText.replace(',', '.')) : null;
  let reviews = null;
  const rv = q('div.F7nice span[aria-label*="review"]');
  if (rv) { const m = (rv.getAttribute('aria-label') || '').replace(/[,.\s]/g, '').match(/\d+/); if (m) reviews = parseInt(m[0], 10); }
  if (reviews === null) { const t = txt(q('div.F7nice')); const m = t && t.match(/\(([\d,.]+)\)/); if (m) reviews = parseInt(m[1].replace(/[,.]/g, ''), 10); }
  // Without the class names: walk up from the heading (never into the results list)
  // to a "4.7"-shaped span, then up from it to a "(1,234)"-shaped review count.
  if (!Number.isFinite(rating) && heading) {
    let box = heading.parentElement;
    for (let d = 0; d < 10 && box && !box.querySelector('[role="feed"]') && !Number.isFinite(rating); d++, box = box.parentElement) {
      const r = [...box.querySelectorAll('span[aria-hidden="true"]')].find(s => /^\d[.,]\d$/.test(s.innerText.trim()));
      if (!r) continue;
      rating = parseFloat(r.innerText.trim().replace(',', '.'));
      for (let up = r.parentElement, i = 0; i < 5 && up && reviews === null; i++, up = up.parentElement) {
        const c = [...up.querySelectorAll('span')].find(s => /^\([\d.,\s]+\)$/.test(s.innerText.trim()));
        if (c) reviews = parseInt(c.innerText.replace(/[^\d]/g, ''), 10);
      }
    }
  }
  // Open or closed: Maps shows "Permanently closed" / "Temporarily closed" as a line of its own.
  const panel = [...document.querySelectorAll('div[role="main"]')].pop() || document.body;
  const line = re => [...panel.querySelectorAll('span, div')].some(e => e.children.length === 0 && re.test((e.innerText || '').trim()));
  const status = line(/^permanently closed$/i) ? 'permanently_closed' : line(/^temporarily closed$/i) ? 'temporarily_closed' : 'open';
  // Hours: one "Monday, 9 AM to 8 PM" button per day; "Add hours" when there are none.
  const days = [...panel.querySelectorAll('[aria-label]')]
    .some(e => /^(monday|tuesday|wednesday|thursday|friday|saturday|sunday),|open hours for the week/i.test(e.getAttribute('aria-label')));
  const hours = days ? true : /\bAdd hours\b/.test(panel.innerText || '') ? false : null;
  const captcha = location.href.includes('/sorry/');
  return JSON.stringify({ name, category, address, website: web ? web.href : null, phone,
    rating: Number.isFinite(rating) ? rating : null, reviews, status, hours, captcha });
})()"#;

/// Clicks "Reject all" on Google's cookie consent page, if shown.
const CONSENT_JS: &str = r#"(() => {
  const b = [...document.querySelectorAll('button, input[type="submit"]')]
    .find(x => /reject all/i.test(x.innerText || x.value || ''));
  if (b) { b.click(); return true; }
  return false;
})()"#;

#[derive(Deserialize)]
struct FeedState {
    feed: bool,
    links: Vec<String>,
    end: bool,
    place: bool,
    captcha: bool,
}

#[derive(Deserialize)]
struct RawPlace {
    name: Option<String>,
    category: Option<String>,
    address: Option<String>,
    website: Option<String>,
    phone: Option<String>,
    rating: Option<f64>,
    reviews: Option<u32>,
    status: Option<String>,
    hours: Option<bool>,
    captcha: bool,
}

pub struct GoogleMapsSource {
    browser: Arc<BrowserSession>,
}

impl GoogleMapsSource {
    pub fn new(browser: Arc<BrowserSession>) -> Self {
        Self { browser }
    }
}

#[async_trait]
impl LeadSource for GoogleMapsSource {
    async fn search(&self, niche: &str, city: &str, limit: usize) -> Result<Vec<String>> {
        let page = self.browser.new_page().await?;
        let result = collect_place_urls(&page, niche, city, limit).await;
        let _ = page.close().await;
        result
    }

    async fn details(&self, place_url: &str) -> Result<BusinessListing> {
        let page = self.browser.new_page().await?;
        let result = read_place(&page, place_url).await;
        let _ = page.close().await;
        result
    }
}

async fn collect_place_urls(page: &Page, niche: &str, city: &str, limit: usize) -> Result<Vec<String>> {
    let query = format!("{niche} in {city}");
    let url = format!("https://www.google.com/maps/search/{}?hl=en", urlencoding::encode(&query));
    // Wrapped so the helper is local to each run; a top-level `const` can't be declared twice.
    let feed_js = format!("(() => {{ {SCROLLER_JS}\nreturn {FEED_JS}; }})()");
    let nudge_js = format!("(() => {{ {SCROLLER_JS}\nreturn {NUDGE_JS}; }})()");
    goto(page, &url, NAV_TIMEOUT).await?;
    handle_consent(page).await?;

    let started = Instant::now();
    let mut seen = HashSet::new();
    let mut urls = Vec::new();
    let mut stale_rounds = 0;
    loop {
        let state: FeedState = eval_json(page, &feed_js).await?;
        if state.captcha {
            return Err(Blocked(CAPTCHA_MSG.into()).into());
        }
        if !state.feed {
            if state.place {
                // Google jumped straight to the only matching place.
                return Ok(vec![normalize_place_url(&current_url(page).await)]);
            }
            if started.elapsed() > Duration::from_secs(25) {
                bail!("Google Maps results did not load. Google may have changed its page layout; try --headful to see the page.");
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let before = urls.len();
        for link in state.links {
            let url = normalize_place_url(&link);
            if seen.insert(place_key(&url)) {
                urls.push(url);
            }
        }
        tracing::info!(found = urls.len(), "scrolling results");
        if urls.len() >= limit || state.end || started.elapsed() > Duration::from_secs(240) {
            break;
        }
        stale_rounds = if urls.len() == before { stale_rounds + 1 } else { 0 };
        if stale_rounds >= 6 {
            break;
        }
        if stale_rounds > 0 {
            // Stuck: nudge up, then the next round scrolls back to the bottom.
            let _ = page.evaluate(nudge_js.as_str()).await;
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
    }
    urls.truncate(limit);
    Ok(urls)
}

async fn read_place(page: &Page, place_url: &str) -> Result<BusinessListing> {
    let sep = if place_url.contains('?') { '&' } else { '?' };
    goto(page, &format!("{place_url}{sep}hl=en"), NAV_TIMEOUT).await?;
    handle_consent(page).await?;
    let started = Instant::now();
    loop {
        let raw: RawPlace = eval_json(page, PLACE_JS).await?;
        if raw.captcha {
            return Err(Blocked(CAPTCHA_MSG.into()).into());
        }
        if raw.name.as_deref().is_some_and(|n| !n.is_empty() && n != "Results") {
            // Phone and website can render a moment after the name.
            tokio::time::sleep(Duration::from_millis(800)).await;
            let raw: RawPlace = eval_json(page, PLACE_JS).await?;
            return Ok(to_listing(raw, place_url));
        }
        if started.elapsed() > Duration::from_secs(15) {
            bail!("place page did not load: {place_url}");
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

fn to_listing(raw: RawPlace, place_url: &str) -> BusinessListing {
    let clean = |s: Option<String>| s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    BusinessListing {
        name: clean(raw.name).unwrap_or_default(),
        category: clean(raw.category),
        address: clean(raw.address),
        phone: clean(raw.phone),
        website: clean(raw.website).map(|w| unwrap_google_redirect(&w)),
        rating: raw.rating,
        review_count: raw.reviews,
        maps_url: place_url.to_string(),
        business_status: raw.status.as_deref().and_then(BusinessStatus::parse).unwrap_or_default(),
        has_hours: raw.hours,
    }
}

async fn handle_consent(page: &Page) -> Result<()> {
    if current_url(page).await.contains("consent.google") {
        let clicked: bool = page.evaluate(CONSENT_JS).await?.into_value()?;
        if clicked {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    }
    Ok(())
}

/// Drops the query string so the same place always has the same URL.
pub fn normalize_place_url(url: &str) -> String {
    url.split('?').next().unwrap_or(url).to_string()
}

pub use crate::domain::listing::place_key;

/// Maps sometimes links websites through `google.com/url?q=<real url>`.
pub fn unwrap_google_redirect(href: &str) -> String {
    if let Ok(url) = Url::parse(href) {
        if url.host_str().is_some_and(|h| h.contains("google.")) && url.path() == "/url" {
            if let Some((_, target)) = url.query_pairs().find(|(k, _)| k == "q" || k == "url") {
                return target.into_owned();
            }
        }
    }
    href.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_place_urls() {
        assert_eq!(
            normalize_place_url("https://www.google.com/maps/place/Smile/data=!4m7!3m6!1s0x1:0x2?authuser=0&hl=en"),
            "https://www.google.com/maps/place/Smile/data=!4m7!3m6!1s0x1:0x2"
        );
    }

    #[test]
    fn same_place_with_different_coordinates_has_same_key() {
        let ad = "https://www.google.com/maps/place/Mavani/data=!4m7!3m6!1s0x3be04fecce62c0e7:0xe8f8ec6fe60eedcb!8m2!3d21.2141435!4d72.8866544";
        let organic = "https://www.google.com/maps/place/Mavani/data=!4m7!3m6!1s0x3be04fecce62c0e7:0xe8f8ec6fe60eedcb!8m2!3d21.214144!4d72.886654";
        assert_eq!(place_key(ad), "0x3be04fecce62c0e7:0xe8f8ec6fe60eedcb");
        assert_eq!(place_key(ad), place_key(organic));
        assert_eq!(place_key("https://maps/x"), "https://maps/x");
    }

    #[test]
    fn unwraps_google_redirects() {
        assert_eq!(unwrap_google_redirect("https://www.google.com/url?q=https://smile.in/&sa=U"), "https://smile.in/");
        assert_eq!(unwrap_google_redirect("https://smile.in/"), "https://smile.in/");
    }
}
