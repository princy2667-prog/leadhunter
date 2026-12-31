//! Composition root: builds the real adapters and runs crawls / the dashboard.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use tokio::sync::mpsc;

use crate::application::crawl_service::CrawlService;
use crate::application::auth::{hash_password, validate_password};
use crate::application::ports::{LeadFilter, LeadRepository, Mailer, TeamRepository};
use crate::domain::job::{CrawlJob, JobStatus};
use crate::domain::team::Role;
use crate::infrastructure::browser::{BrowserOptions, BrowserSession};
use crate::infrastructure::excel_report::ExcelReportWriter;
use crate::infrastructure::google_maps::GoogleMapsSource;
use crate::infrastructure::site_fetcher::BrowserSiteFetcher;
use crate::infrastructure::sqlite_repo::SqliteLeadRepository;
use crate::interfaces::http;

#[derive(Debug, Clone)]
pub struct Settings {
    pub headless: bool,
    pub concurrency: usize,
    pub chrome_path: Option<PathBuf>,
    pub browser_url: Option<String>,
    pub data_dir: PathBuf,
    pub output_dir: PathBuf,
}

fn open_db(data_dir: &std::path::Path) -> Result<Arc<SqliteLeadRepository>> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("leads.db");
    let repo = SqliteLeadRepository::open(&path).with_context(|| format!("opening {}", path.display()))?;
    Ok(Arc::new(repo))
}

fn open_repo(settings: &Settings) -> Result<Arc<SqliteLeadRepository>> {
    let repo = open_db(&settings.data_dir)?;
    let rescored = crate::application::analyzer::rescore_saved(&*repo)?;
    if rescored > 0 {
        tracing::info!(rescored, "re-scored saved leads with the current rules");
    }
    Ok(repo)
}

/// At a terminal: asks twice without echoing. Piped (scripts, setup tools): reads one line from stdin.
fn read_new_password(username: &str) -> Result<String> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        return Ok(line.trim_end_matches(['\r', '\n']).to_string());
    }
    let password = rpassword::prompt_password(format!("Password for {username}: "))?;
    if rpassword::prompt_password("Type it again: ")? != password {
        bail!("The passwords don't match");
    }
    Ok(password)
}

/// Creates an Admin account. The password is typed at a prompt, never passed on the command line.
pub fn create_admin(data_dir: &std::path::Path, username: &str, display_name: Option<&str>) -> Result<()> {
    let username = username.trim();
    if !crate::application::team_rules::valid_username(username) {
        bail!("Username must be 3-32 letters, digits, dots, dashes or underscores");
    }
    let password = read_new_password(username)?;
    validate_password(&password).map_err(anyhow::Error::msg)?;
    let repo = open_db(data_dir)?;
    let user = repo.create_user(username, display_name.unwrap_or(username), Role::Admin, &hash_password(&password)?, None)?;
    println!("Admin \"{}\" created. Start the dashboard with: leadhunter serve", user.username);
    Ok(())
}

/// Starts a browser, runs one crawl job, closes the browser.
pub async fn run_job(settings: &Settings, repo: Arc<dyn LeadRepository>, job: &CrawlJob) -> Result<PathBuf> {
    let options = BrowserOptions {
        headless: settings.headless,
        chrome_path: settings.chrome_path.clone(),
        connect_url: settings.browser_url.clone(),
    };
    let browser = match BrowserSession::launch(options).await {
        Ok(b) => Arc::new(b),
        Err(e) => {
            repo.set_job_status(&job.id, JobStatus::Failed, Some(&format!("{e:#}")))?;
            return Err(e);
        }
    };
    let service = CrawlService::new(
        Arc::new(GoogleMapsSource::new(browser.clone())),
        Arc::new(BrowserSiteFetcher::new(browser.clone())),
        repo,
        Arc::new(ExcelReportWriter::new(settings.output_dir.clone())),
        settings.concurrency,
    );
    let result = service.run(job).await;
    drop(service);
    browser.shutdown().await;
    result
}

pub async fn crawl_once(settings: Settings, niche: &str, city: &str, limit: u32) -> Result<()> {
    let repo = open_repo(&settings)?;
    let job = CrawlJob::new(niche, city, limit);
    repo.create_job(&job)?;
    let path = run_job(&settings, repo.clone(), &job).await?;
    let leads = repo.list_leads(&LeadFilter { job_id: Some(job.id.clone()), ..Default::default() })?;
    let no_site = leads.iter().filter(|l| !l.listing.has_website()).count();
    let emails = leads.iter().filter(|l| l.email.is_some()).count();
    println!("\nDone: {} leads ({no_site} without a website, {emails} with an email)", leads.len());
    println!("Excel report: {}", path.display());
    Ok(())
}

pub async fn serve(settings: Settings, host: &str, port: u16) -> Result<()> {
    let repo = open_repo(&settings)?;
    if repo.list_users()?.iter().all(|u| !u.is_admin()) {
        bail!("No Admin account yet. Create one first:  leadhunter create-admin --username <name>");
    }
    let mailer: Option<Arc<dyn Mailer>> = crate::infrastructure::smtp_mailer::SmtpMailer::from_env()?.map(|m| Arc::new(m) as Arc<dyn Mailer>);
    match &mailer {
        Some(m) => println!("Email: sending as {}", m.from_address()),
        None => println!("Email is off. To turn it on, set SMTP_HOST, SMTP_PORT, SMTP_USER, SMTP_PASSWORD and SMTP_FROM."),
    }
    let interrupted = repo.fail_unfinished_jobs()?;
    if interrupted > 0 {
        tracing::warn!(interrupted, "marked crawls left over from the last run as failed");
    }

    // One worker runs crawls one at a time, in the order they were started.
    let (queue, mut jobs) = mpsc::unbounded_channel::<String>();
    let worker_repo = repo.clone();
    let worker_settings = settings.clone();
    tokio::spawn(async move {
        while let Some(id) = jobs.recv().await {
            match worker_repo.get_job(&id) {
                Ok(Some(job)) => {
                    if let Err(e) = run_job(&worker_settings, worker_repo.clone(), &job).await {
                        tracing::error!(job = %id, "crawl failed: {e:#}");
                    }
                }
                Ok(None) => tracing::warn!(job = %id, "queued job no longer exists"),
                Err(e) => tracing::error!(job = %id, "could not load job: {e:#}"),
            }
        }
    });

    let listener = tokio::net::TcpListener::bind((host, port))
        .await
        .with_context(|| format!("could not listen on {host}:{port}; the port may be busy, try --port {}", port + 1))?;
    println!("LeadHunter dashboard: http://{}:{port}", if host == "0.0.0.0" { "<this-computer's-IP>" } else { host });
    if host != "127.0.0.1" && host != "localhost" {
        println!("Other computers can reach the login page. Over the internet, put it behind HTTPS.");
    }
    let state = http::AppState { repo: repo.clone(), team: repo, queue, mailer };
    axum::serve(listener, http::router(state)).await?;
    Ok(())
}
