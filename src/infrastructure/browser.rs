//! One browser driven over the DevTools protocol: a Chrome/Edge we start, or an
//! already-running one we connect to (e.g. Blood Browser's `serve --cdp`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chromiumoxide::browser::{Browser, BrowserConfig};
use chromiumoxide::Page;
use futures::StreamExt;
use serde::de::DeserializeOwned;
use tokio::task::JoinHandle;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone)]
pub struct BrowserOptions {
    pub headless: bool,
    pub chrome_path: Option<PathBuf>,
    /// DevTools address of a running browser to use instead of starting Chrome.
    pub connect_url: Option<String>,
}

pub struct BrowserSession {
    browser: Browser,
    handler: JoinHandle<()>,
    /// Temp profile of a browser we started; `None` when connected to someone else's.
    profile_dir: Option<PathBuf>,
}

impl BrowserSession {
    pub async fn launch(opts: BrowserOptions) -> Result<Self> {
        if let Some(url) = opts.connect_url {
            return Self::connect(&url).await;
        }
        let profile_dir = std::env::temp_dir().join(format!("leadhunter-{}", uuid::Uuid::new_v4()));
        let mut builder = BrowserConfig::builder()
            .with_head()
            .user_data_dir(&profile_dir)
            .window_size(1366, 900)
            .arg("--lang=en-US")
            .arg(format!("--user-agent={USER_AGENT}"))
            .arg("--disable-blink-features=AutomationControlled")
            .arg("--no-first-run")
            .arg("--no-default-browser-check");
        if opts.headless {
            builder = builder.arg("--headless=new");
        }
        if let Some(path) = opts.chrome_path.or_else(detect_browser) {
            tracing::info!(browser = %path.display(), "using browser");
            builder = builder.chrome_executable(path);
        }
        let config = builder.build().map_err(|e| anyhow!(e))?;
        let (browser, mut events) = Browser::launch(config)
            .await
            .context("could not start Chrome/Edge (install Chrome or pass --chrome-path)")?;
        let handler = tokio::spawn(async move { while events.next().await.is_some() {} });
        Ok(Self { browser, handler, profile_dir: Some(profile_dir) })
    }

    /// Attaches to a running browser at an `http://` or `ws://` DevTools address.
    async fn connect(url: &str) -> Result<Self> {
        tracing::info!(%url, "connecting to running browser");
        let (browser, mut events) = Browser::connect(url).await.with_context(|| {
            format!("could not connect to the browser at {url} (is `blood-browser serve --cdp` running?)")
        })?;
        let handler = tokio::spawn(async move { while events.next().await.is_some() {} });
        Ok(Self { browser, handler, profile_dir: None })
    }

    pub async fn new_page(&self) -> Result<Page> {
        Ok(self.browser.new_page("about:blank").await?)
    }

    /// Closes the browser once nothing else holds the session.
    /// A browser we only connected to is left running.
    pub async fn shutdown(self: Arc<Self>) {
        match Arc::try_unwrap(self) {
            Ok(mut session) => {
                if let Some(dir) = session.profile_dir.take() {
                    let _ = tokio::time::timeout(Duration::from_secs(5), session.browser.close()).await;
                    let _ = tokio::time::timeout(Duration::from_secs(5), session.browser.wait()).await;
                    let _ = std::fs::remove_dir_all(dir);
                }
                session.handler.abort();
            }
            Err(_) => tracing::warn!("browser still in use; it will close when dropped"),
        }
    }
}

/// Finds Chrome or Edge in the usual Windows places; elsewhere chromiumoxide finds it.
fn detect_browser() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for var in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            candidates.push(PathBuf::from(&base).join(r"Google\Chrome\Application\chrome.exe"));
        }
    }
    for var in ["PROGRAMFILES(X86)", "PROGRAMFILES"] {
        if let Ok(base) = std::env::var(var) {
            candidates.push(PathBuf::from(&base).join(r"Microsoft\Edge\Application\msedge.exe"));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Navigates and waits for the page to load, giving up after `timeout`.
pub async fn goto(page: &Page, url: &str, timeout: Duration) -> Result<()> {
    tokio::time::timeout(timeout, page.goto(url))
        .await
        .map_err(|_| anyhow!("timed out after {}s loading {url}", timeout.as_secs()))?
        .with_context(|| format!("could not load {url}"))?;
    Ok(())
}

/// Runs a script that returns `JSON.stringify(...)` and parses the result.
pub async fn eval_json<T: DeserializeOwned>(page: &Page, script: &str) -> Result<T> {
    let json: String = page.evaluate(script).await?.into_value()?;
    Ok(serde_json::from_str(&json)?)
}

pub async fn current_url(page: &Page) -> String {
    page.url().await.ok().flatten().unwrap_or_default()
}
