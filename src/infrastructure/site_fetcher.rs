//! Loads a business website in the browser (home, contact, about pages), and checks with a
//! plain request why a site the browser couldn't load is failing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use async_trait::async_trait;
use url::Url;

use super::browser::{current_url, goto, BrowserSession};
use crate::application::contact::{extract_emails, find_about_link, find_contact_link};
use crate::application::ports::{PageCapture, SiteCheck, SiteFetcher, SitePages};
use crate::domain::site::SiteFailure;

const HOME_TIMEOUT: Duration = Duration::from_secs(25);
const PAGE_TIMEOUT: Duration = Duration::from_secs(15);
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);
const DNS_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

pub struct BrowserSiteFetcher {
    browser: Arc<BrowserSession>,
    http: reqwest::Client,
}

impl BrowserSiteFetcher {
    pub fn new(browser: Arc<BrowserSession>) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(CHECK_TIMEOUT)
            .redirect(reqwest::redirect::Policy::limited(8))
            .build()
            .expect("HTTP client");
        Self { browser, http }
    }
}

fn with_scheme(url: &str) -> String {
    if url.contains("://") { url.to_string() } else { format!("http://{url}") }
}

#[async_trait]
impl SiteFetcher for BrowserSiteFetcher {
    async fn fetch(&self, url: &str) -> Result<SitePages> {
        let url = with_scheme(url);
        let page = self.browser.new_page().await?;
        let result: Result<SitePages> = async {
            let started = Instant::now();
            goto(&page, &url, HOME_TIMEOUT).await?;
            let load_ms = started.elapsed().as_millis() as u64;
            tokio::time::sleep(Duration::from_millis(500)).await;
            let final_url = current_url(&page).await;
            if final_url.starts_with("chrome-error://") {
                bail!("browser error page for {url}");
            }
            let home = PageCapture {
                final_url: if final_url.is_empty() { url.clone() } else { final_url },
                html: page.content().await?,
                load_ms,
            };
            let open = |link: Option<String>| {
                let page = &page;
                async move {
                    let link = link?;
                    goto(page, &link, PAGE_TIMEOUT).await.ok()?;
                    let html = page.content().await.ok()?;
                    Some(PageCapture { final_url: link, html, load_ms: 0 })
                }
            };
            let contact = open(find_contact_link(&home.html, &home.final_url)).await;
            let no_email = extract_emails(&home.html).is_empty()
                && contact.as_ref().is_none_or(|c| extract_emails(&c.html).is_empty());
            let about = if no_email { open(find_about_link(&home.html, &home.final_url)).await } else { None };
            Ok(SitePages { home, contact, about })
        }
        .await;
        let _ = page.close().await;
        result
    }

    async fn diagnose(&self, url: &str) -> SiteCheck {
        let url = with_scheme(url);
        let Some((host, port)) = Url::parse(&url).ok().and_then(|u| Some((u.host_str()?.to_string(), u.port_or_known_default()?)))
        else {
            return SiteCheck::Broken(SiteFailure::DomainGone);
        };
        if !resolves(&host, port).await {
            // Only blame the domain if our own internet works.
            let ours = resolves("www.google.com", 443).await;
            return SiteCheck::Broken(if ours { SiteFailure::DomainGone } else { SiteFailure::NoAnswer });
        }
        let started = Instant::now();
        let response = match self.http.get(&url).send().await {
            Ok(r) => r,
            Err(e) => return SiteCheck::Broken(failure_for_error(&e)),
        };
        let final_url = response.url().to_string();
        if let Some(failure) = failure_for_status(response.status().as_u16()) {
            return SiteCheck::Broken(failure);
        }
        match response.text().await {
            Ok(html) => SiteCheck::Works(PageCapture { final_url, html, load_ms: started.elapsed().as_millis() as u64 }),
            Err(e) => SiteCheck::Broken(failure_for_error(&e)),
        }
    }
}

async fn resolves(host: &str, port: u16) -> bool {
    match tokio::time::timeout(DNS_TIMEOUT, tokio::net::lookup_host((host, port))).await {
        Ok(Ok(mut addrs)) => addrs.next().is_some(),
        _ => false,
    }
}

/// HTTP status → broken site. 401/403/429 mean "not for robots", not broken: we can't tell.
fn failure_for_status(status: u16) -> Option<SiteFailure> {
    match status {
        404 | 410 => Some(SiteFailure::NotFound),
        500..=599 => Some(SiteFailure::ServerError),
        400..=499 => Some(SiteFailure::NoAnswer),
        _ => None,
    }
}

fn failure_for_error(e: &reqwest::Error) -> SiteFailure {
    let detail = format!("{e:?}").to_lowercase();
    if e.is_timeout() {
        SiteFailure::NoAnswer
    } else if ["certificate", "cert_", "ssl", "tls", "handshake"].iter().any(|w| detail.contains(w)) {
        SiteFailure::BadCertificate
    } else if e.is_connect() {
        SiteFailure::NoServer
    } else {
        SiteFailure::NoAnswer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_http_status_to_failures() {
        assert_eq!(failure_for_status(200), None);
        assert_eq!(failure_for_status(301), None);
        assert_eq!(failure_for_status(404), Some(SiteFailure::NotFound));
        assert_eq!(failure_for_status(503), Some(SiteFailure::ServerError));
        assert_eq!(failure_for_status(403), Some(SiteFailure::NoAnswer));
    }
}
