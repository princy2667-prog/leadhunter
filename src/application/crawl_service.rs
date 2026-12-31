//! The crawl pipeline: search → read each listing → audit its website → save → Excel.
//!
//! Politeness follows Scrapy: a shared AutoThrottle spaces Google Maps requests, failed
//! pages are retried with backoff, and the crawl closes early on a CAPTCHA or after
//! several failures in a row, keeping what it already found.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Result};
use chrono::{Datelike, Utc};
use futures::StreamExt;
use tokio::time::Instant;

use super::analyzer::{audit_website, build_lead, unreachable_audit};
use super::contact::extract_emails;
use super::politeness::{is_transient, with_retries, Throttle};
use super::ports::{Blocked, LeadFilter, LeadRepository, LeadSource, ReportWriter, SiteFetcher};
use crate::domain::job::{CrawlJob, JobStatus};
use crate::domain::listing::place_key;

/// Extra attempts for a place page and for a business website.
const LISTING_RETRIES: u32 = 2;
const SITE_RETRIES: u32 = 1;
const RETRY_BACKOFF: Duration = Duration::from_secs(2);
/// Stop when this many businesses in a row fail (Scrapy's CLOSESPIDER_ERRORCOUNT idea).
const MAX_FAILURES_IN_A_ROW: u32 = 5;

/// Counters printed when a crawl ends (Scrapy's stats collector idea).
#[derive(Debug, Default)]
struct CrawlStats {
    listings_read: u32,
    listing_failures: u32,
    skipped: u32,
    retries: u32,
    no_website: u32,
    sites_reached: u32,
    sites_unreachable: u32,
    emails_found: u32,
}

pub struct CrawlService {
    source: Arc<dyn LeadSource>,
    sites: Arc<dyn SiteFetcher>,
    repo: Arc<dyn LeadRepository>,
    report: Arc<dyn ReportWriter>,
    concurrency: usize,
    /// Spaces Google Maps requests: starts at 2s, adapts between 1s and 20s.
    maps_throttle: Throttle,
}

impl CrawlService {
    pub fn new(
        source: Arc<dyn LeadSource>,
        sites: Arc<dyn SiteFetcher>,
        repo: Arc<dyn LeadRepository>,
        report: Arc<dyn ReportWriter>,
        concurrency: usize,
    ) -> Self {
        let concurrency = concurrency.max(1);
        let maps_throttle = Throttle::new(2.0, 1.0, 20.0, concurrency as f64);
        Self { source, sites, repo, report, concurrency, maps_throttle }
    }

    /// Runs the job and records its outcome (done + Excel path, or failed + reason).
    pub async fn run(&self, job: &CrawlJob) -> Result<PathBuf> {
        self.repo.set_job_status(&job.id, JobStatus::Running, None)?;
        match self.execute(job).await {
            Ok(path) => {
                self.repo.finish_job(&job.id, &path.to_string_lossy())?;
                Ok(path)
            }
            Err(e) => {
                self.repo.set_job_status(&job.id, JobStatus::Failed, Some(&format!("{e:#}")))?;
                Err(e)
            }
        }
    }

    async fn execute(&self, job: &CrawlJob) -> Result<PathBuf> {
        let started = Instant::now();
        tracing::info!(niche = %job.niche, city = %job.city, limit = job.limit, "searching Google Maps");
        let mut seen = HashSet::new();
        let mut urls: Vec<String> = self
            .source
            .search(&job.niche, &job.city, job.limit as usize)
            .await?
            .into_iter()
            .filter(|u| seen.insert(place_key(u)))
            .collect();
        urls.truncate(job.limit as usize);
        if urls.is_empty() {
            bail!(
                "No businesses found on Google Maps for \"{} in {}\". Check the spelling, or Google may have changed its page layout.",
                job.niche, job.city
            );
        }
        let found = urls.len() as u32;
        tracing::info!(found, "reading listings");
        self.repo.set_job_progress(&job.id, found, 0)?;

        let stats = Mutex::new(CrawlStats::default());
        let stop: Mutex<Option<String>> = Mutex::new(None);
        let mut failures_in_a_row = 0;
        let mut processed = 0;
        let mut results = futures::stream::iter(urls)
            .map(|url: String| {
                let (job_id, stats, stop) = (job.id.clone(), &stats, &stop);
                async move { self.process_one(&job_id, &url, stats, stop).await }
            })
            .buffer_unordered(self.concurrency);
        while let Some(result) = results.next().await {
            processed += 1;
            match result {
                Ok(true) => failures_in_a_row = 0,
                Ok(false) => stats.lock().unwrap().skipped += 1,
                Err(e) => {
                    stats.lock().unwrap().listing_failures += 1;
                    let mut stop = stop.lock().unwrap();
                    if let Some(blocked) = e.downcast_ref::<Blocked>() {
                        stop.get_or_insert_with(|| blocked.0.clone());
                    } else {
                        tracing::warn!("skipped one business: {e:#}");
                        failures_in_a_row += 1;
                        if failures_in_a_row >= MAX_FAILURES_IN_A_ROW {
                            stop.get_or_insert_with(|| {
                                format!("{failures_in_a_row} businesses in a row failed to load; Google Maps may have changed its page layout")
                            });
                        }
                    }
                }
            }
            self.repo.set_job_progress(&job.id, found, processed)?;
        }
        drop(results);

        let stopped = stop.into_inner().unwrap();
        let leads = self.repo.list_leads(&LeadFilter { job_id: Some(job.id.clone()), ..Default::default() })?;
        if leads.is_empty() {
            match stopped {
                Some(reason) => bail!("{reason}"),
                None => bail!("Found {found} businesses but could not read any of their listings. Google Maps may have changed its page layout."),
            }
        }
        if let Some(reason) = &stopped {
            tracing::warn!(saved = leads.len(), "crawl stopped early, keeping what was found: {reason}");
        }
        let path = self.report.write(job, &leads)?;
        let s = stats.into_inner().unwrap();
        tracing::info!(
            leads = leads.len(),
            listings_read = s.listings_read,
            listing_failures = s.listing_failures,
            skipped = s.skipped,
            retries = s.retries,
            no_website = s.no_website,
            sites_reached = s.sites_reached,
            sites_unreachable = s.sites_unreachable,
            emails_found = s.emails_found,
            maps_delay_s = format!("{:.1}", self.maps_throttle.delay().as_secs_f64()),
            elapsed_s = started.elapsed().as_secs(),
            "crawl stats"
        );
        tracing::info!(path = %path.display(), "Excel report written");
        Ok(path)
    }

    /// Reads, analyses and saves one business. `Ok(false)` when skipped because the crawl is stopping.
    async fn process_one(&self, job_id: &str, place_url: &str, stats: &Mutex<CrawlStats>, stop: &Mutex<Option<String>>) -> Result<bool> {
        self.maps_throttle.wait().await;
        if stop.lock().unwrap().is_some() {
            return Ok(false);
        }
        let (listing, retries) = with_retries(LISTING_RETRIES, RETRY_BACKOFF, |_| true, || async {
            let began = Instant::now();
            let result = self.source.details(place_url).await;
            self.maps_throttle.record(began.elapsed(), result.is_ok());
            result
        })
        .await;
        stats.lock().unwrap().retries += retries;
        let listing = listing?;
        stats.lock().unwrap().listings_read += 1;

        // Social pages and directory listings aren't the business's site: nothing to audit there.
        let (audit, emails) = match listing.website.clone().filter(|_| listing.has_website()) {
            None => {
                stats.lock().unwrap().no_website += 1;
                (None, Vec::new())
            }
            Some(website) => {
                let (pages, retries) = with_retries(SITE_RETRIES, RETRY_BACKOFF, is_transient, || self.sites.fetch(&website)).await;
                stats.lock().unwrap().retries += retries;
                match pages {
                    Ok(pages) => {
                        let contact_html = pages.contact.as_ref().map(|c| c.html.as_str());
                        let audit = audit_website(&pages.home.html, contact_html, &pages.home.final_url, pages.home.load_ms, Utc::now().year());
                        let mut emails = extract_emails(&pages.home.html);
                        for e in contact_html.map(extract_emails).unwrap_or_default() {
                            if !emails.contains(&e) {
                                emails.push(e);
                            }
                        }
                        stats.lock().unwrap().sites_reached += 1;
                        (Some(audit), emails)
                    }
                    Err(e) => {
                        tracing::info!(%website, "website did not load: {e:#}");
                        stats.lock().unwrap().sites_unreachable += 1;
                        (Some(unreachable_audit()), Vec::new())
                    }
                }
            }
        };
        let lead = build_lead(job_id, listing, audit.as_ref(), &emails);
        if lead.email.is_some() {
            stats.lock().unwrap().emails_found += 1;
        }
        tracing::info!(name = %lead.listing.name, priority = lead.priority.as_str(), "lead saved");
        self.repo.save_lead(&lead)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use anyhow::anyhow;
    use async_trait::async_trait;

    use super::*;
    use crate::application::analyzer::UNREACHABLE;
    use crate::application::ports::{PageCapture, SitePages};
    use crate::domain::lead::Lead;
    use crate::domain::listing::BusinessListing;
    use crate::infrastructure::sqlite_repo::SqliteLeadRepository;

    struct FakeSource(Vec<String>, HashMap<String, BusinessListing>);
    #[async_trait]
    impl LeadSource for FakeSource {
        async fn search(&self, _: &str, _: &str, _: usize) -> Result<Vec<String>> {
            Ok(self.0.clone())
        }
        async fn details(&self, url: &str) -> Result<BusinessListing> {
            if url.contains("captcha") {
                return Err(Blocked("Google showed a CAPTCHA".into()).into());
            }
            self.1.get(url).cloned().ok_or_else(|| anyhow!("listing did not load"))
        }
    }

    struct FakeSites;
    #[async_trait]
    impl SiteFetcher for FakeSites {
        async fn fetch(&self, url: &str) -> Result<SitePages> {
            if url.contains("dead") {
                bail!("timed out");
            }
            let home = PageCapture { final_url: url.into(), html: "<a href='mailto:hi@good.in'>x</a>".into(), load_ms: 500 };
            Ok(SitePages { home, contact: None })
        }
    }

    #[derive(Default)]
    struct FakeReport(Mutex<usize>);
    impl ReportWriter for FakeReport {
        fn write(&self, _: &CrawlJob, leads: &[Lead]) -> Result<PathBuf> {
            *self.0.lock().unwrap() = leads.len();
            Ok(PathBuf::from("output/test.xlsx"))
        }
    }

    fn place(name: &str, website: Option<&str>) -> BusinessListing {
        BusinessListing { name: name.into(), website: website.map(String::from), maps_url: format!("u/{name}"), ..Default::default() }
    }

    fn service(urls: &[&str], repo: Arc<SqliteLeadRepository>, report: Arc<FakeReport>) -> CrawlService {
        let places = [place("good", Some("https://good.in")), place("dead", Some("https://dead.in")), place("nosite", None)];
        let map = places.into_iter().map(|p| (p.maps_url.clone(), p)).collect();
        let source = FakeSource(urls.iter().map(|s| s.to_string()).collect(), map);
        CrawlService::new(Arc::new(source), Arc::new(FakeSites), repo, report, 2)
    }

    #[tokio::test(start_paused = true)]
    async fn crawls_dedupes_skips_broken_and_writes_report() {
        let repo = Arc::new(SqliteLeadRepository::in_memory().unwrap());
        let report = Arc::new(FakeReport::default());
        let job = CrawlJob::new("dentist", "Surat", 10);
        repo.create_job(&job).unwrap();
        let urls = ["u/good", "u/dead", "u/nosite", "u/good", "u/missing"];
        let path = service(&urls, repo.clone(), report.clone()).run(&job).await.unwrap();

        assert_eq!(path, PathBuf::from("output/test.xlsx"));
        assert_eq!(*report.0.lock().unwrap(), 3);
        let saved = repo.get_job(&job.id).unwrap().unwrap();
        assert_eq!((saved.status, saved.found, saved.processed), (JobStatus::Done, 4, 4));
        let leads = repo.list_leads(&LeadFilter::default()).unwrap();
        let by_name = |n: &str| leads.iter().find(|l| l.listing.name == n).unwrap();
        assert_eq!(by_name("good").email.as_ref().unwrap().address, "hi@good.in");
        assert_eq!(by_name("dead").website_improvements, vec![UNREACHABLE]);
        assert!(!by_name("nosite").website_needed_reasons.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn empty_search_fails_job_with_clear_message() {
        let repo = Arc::new(SqliteLeadRepository::in_memory().unwrap());
        let job = CrawlJob::new("zzz", "Nowhere", 10);
        repo.create_job(&job).unwrap();
        assert!(service(&[], repo.clone(), Arc::default()).run(&job).await.is_err());
        let saved = repo.get_job(&job.id).unwrap().unwrap();
        assert_eq!(saved.status, JobStatus::Failed);
        assert!(saved.error.unwrap().starts_with("No businesses found on Google Maps for \"zzz in Nowhere\""));
    }

    #[tokio::test(start_paused = true)]
    async fn captcha_stops_the_crawl_but_keeps_what_was_found() {
        let repo = Arc::new(SqliteLeadRepository::in_memory().unwrap());
        let report = Arc::new(FakeReport::default());
        let job = CrawlJob::new("dentist", "Surat", 10);
        repo.create_job(&job).unwrap();
        let urls = ["u/good", "u/captcha", "u/nosite", "u/dead"];
        service(&urls, repo.clone(), report.clone()).run(&job).await.unwrap();

        let names: Vec<String> = repo.list_leads(&LeadFilter::default()).unwrap().into_iter().map(|l| l.listing.name).collect();
        assert!(names.contains(&"good".to_string()));
        assert!(!names.contains(&"dead".to_string()), "crawl should stop after the CAPTCHA: {names:?}");
        assert_eq!(repo.get_job(&job.id).unwrap().unwrap().status, JobStatus::Done);
        assert_eq!(*report.0.lock().unwrap(), names.len());
    }

    #[tokio::test(start_paused = true)]
    async fn captcha_before_any_lead_fails_with_its_message() {
        let repo = Arc::new(SqliteLeadRepository::in_memory().unwrap());
        let job = CrawlJob::new("dentist", "Surat", 10);
        repo.create_job(&job).unwrap();
        assert!(service(&["u/captcha", "u/good"], repo.clone(), Arc::default()).run(&job).await.is_err());
        let saved = repo.get_job(&job.id).unwrap().unwrap();
        assert_eq!(saved.status, JobStatus::Failed);
        assert!(saved.error.unwrap().contains("CAPTCHA"));
    }
}
