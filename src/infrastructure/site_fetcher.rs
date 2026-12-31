//! Loads a business website in the browser: home page, then its contact page.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use async_trait::async_trait;

use super::browser::{current_url, goto, BrowserSession};
use crate::application::contact::find_contact_link;
use crate::application::ports::{PageCapture, SiteFetcher, SitePages};

const HOME_TIMEOUT: Duration = Duration::from_secs(25);
const CONTACT_TIMEOUT: Duration = Duration::from_secs(15);

pub struct BrowserSiteFetcher {
    browser: Arc<BrowserSession>,
}

impl BrowserSiteFetcher {
    pub fn new(browser: Arc<BrowserSession>) -> Self {
        Self { browser }
    }
}

#[async_trait]
impl SiteFetcher for BrowserSiteFetcher {
    async fn fetch(&self, url: &str) -> Result<SitePages> {
        let url = if url.contains("://") { url.to_string() } else { format!("http://{url}") };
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
            let contact = match find_contact_link(&home.html, &home.final_url) {
                Some(link) if goto(&page, &link, CONTACT_TIMEOUT).await.is_ok() => {
                    page.content().await.ok().map(|html| PageCapture { final_url: link, html, load_ms: 0 })
                }
                _ => None,
            };
            Ok(SitePages { home, contact })
        }
        .await;
        let _ = page.close().await;
        result
    }
}
