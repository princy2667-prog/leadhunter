# LeadHunter — Design Spec

**Date:** 2026-12-30
**Status:** Draft, waiting for approval

## 1. What it does

You give a **niche** (e.g. "dentist") and a **city** (e.g. "Surat"). LeadHunter:

1. Opens a real Chrome/Edge browser and searches Google Maps for `"<niche> in <city>"`.
2. Scrolls the results and opens every business listing to read its name, category, address, phone, website, rating and review count.
3. For each business **with a website**, it opens the site in the browser, audits it, and pulls out email addresses (home page and contact page).
4. Runs rules over every business to decide:
   - why a business without a website needs one,
   - what a business with a website should improve,
   - whether the email is a **work** address (own domain) or a **Gmail/personal** one,
   - whether they need **Meta (Facebook/Instagram) marketing**, and why.
5. Saves everything to a local database and writes **one Excel workbook per run** with two sheets.
6. A **web dashboard** (http://127.0.0.1:8080) starts crawls, shows progress, lists and filters leads, tracks each lead's status and notes, and downloads the Excel files.

## 2. About "Google Analytics"

Google Analytics only shows data for websites **you own**. It can't list other businesses, so it can't be a lead source. LeadHunter uses it as an **audit signal**: it checks whether each lead's website has Google Analytics / Tag Manager installed. A missing tag goes on the improvement list, and the Meta Pixel check works the same way. **Google Maps is the only lead source.**

## 3. Excel output (one workbook per run)

File: `output/<niche>_<city>_<YYYYMMDD_HHMM>.xlsx`. The name is cleaned of characters Windows won't accept, and the timestamp gives each run its own file, so re-running never overwrites a file you have open.

**Sheet 1 — "All Leads - Analysis"** (every business found)

| Business Name | Category | Has Website | Website | Why They Need a Website | Website Improvements | Email | Email Type | Needs Meta Marketing | Meta Marketing Reasons | Phone | Rating | Reviews | Priority | Google Maps Link |

- *Why They Need a Website*: filled only for businesses without a website.
- *Website Improvements*: filled only for businesses with a website.
- *Email Type*: `Work` or `Gmail/Personal`.
- *Needs Meta Marketing*: `Yes` / `No`.
- *Priority*: `Hot` / `Warm` / `Cold`.

**Sheet 2 — "No Website - Call List"** (only businesses with no website, so no email either)

| Business Name | Phone | Number Type | Category | Address | Rating | Reviews | Google Maps Link |

*Number Type* is a best guess from the number's format (tuned for Indian numbers): `Private (mobile)`, `Company (landline)`, `Company (toll-free)` or `Unknown`. A business can use a mobile number as its main line, so treat this as a hint.

## 4. Rules (exact copy and thresholds)

### Website audit issues (only for businesses with a website)
| Check | Issue text |
|---|---|
| Page failed to load within 25 s | `Website not reachable / broken` (no other checks run) |
| Final URL not https | `Not secure: site does not use HTTPS` |
| No `<meta name="viewport">` | `Not mobile-friendly: missing viewport meta tag` |
| Load time > 3000 ms | `Slow loading: took {x.x}s (target under 3s)` |
| No/empty `<title>` | `Missing page title` |
| No meta description | `Missing meta description (hurts Google ranking)` |
| No `<h1>` | `No H1 heading` |
| ≥ 3 `<img>` without alt | `{n} images missing alt text` |
| No `tel:` link | `No click-to-call phone link` |
| No `wa.me` / `api.whatsapp.com` link | `No WhatsApp chat button` |
| No `<form>` on home or contact page | `No contact form` |
| No `gtag(`, `googletagmanager.com`, `google-analytics.com` | `No Google Analytics / Tag Manager tracking` |
| No `application/ld+json` and no `itemtype="...schema.org` | `No structured data (schema.org) for local SEO` |
| Highest `©`/copyright year < current year − 1 | `Outdated copyright year ({y})` |

### Why they need a website (only when there is no website)
Always:
- `No website: customers searching on Google can't see services, prices or photos`
- `Relies only on the Google Maps listing — no owned online presence`
- `Cannot take online bookings or enquiries 24×7`

Conditional:
- reviews ≥ 50 and rating ≥ 4.0 → `Strong reputation ({rating}★, {n} reviews) not turned into a website`
- reviews < 20 → `Few reviews ({n}) — a website with testimonials builds trust`

### Meta marketing
Reasons (any that apply):
- no website → `No website — Facebook/Instagram ads are the fastest way to get enquiries`
- website, no Meta Pixel (`connect.facebook.net` + `fbq(`) → `No Meta Pixel installed — can't run retargeting ads`
- no `facebook.com/` link on site (or no site) → `No Facebook page linked`
- no `instagram.com/` link on site (or no site) → `No Instagram profile linked`
- reviews < 50 → `Low online visibility ({n} reviews)`

`Needs Meta Marketing = Yes` if there is at least one reason.

### Email
- Collected from `mailto:` links and text on the home page and the first same-site link whose URL or text has "contact".
- Ignored: addresses ending in an image extension, and the domains `example.com`, `domain.com`, `email.com`, `sentry.io`, `wixpress.com`, `sentry-next.wixpress.com`.
- `Gmail/Personal` when the domain is one of gmail.com, googlemail.com, yahoo.com, yahoo.co.in, ymail.com, hotmail.com, outlook.com, live.com, rediffmail.com, icloud.com, aol.com, protonmail.com, proton.me; otherwise `Work`.
- One email per lead: a work email on the website's own domain first, then any work email, then a personal one.

### Phone type
Keep only the digits. Drop a leading `91` when 12 digits remain, or a leading `0` when 11 remain. Then:
- starts with `1800` → toll-free
- 10 digits starting 6–9 → mobile
- ≥ 6 digits otherwise → landline
- else unknown

### Priority
- **Hot**: no website, or site not reachable, or ≥ 5 issues
- **Warm**: 2–4 issues, or Meta marketing needed
- **Cold**: everything else

## 5. Dashboard

- Stat cards: total leads, no website, Meta needed, Hot leads.
- "New crawl" form: niche, city, max results (1–200, default 30).
- Jobs table: niche, city, status (Queued/Running/Done/Failed), progress (processed / found), error, **Download Excel** button. Refreshes every 3 s while a job is running.
- Leads table: filter by job, has-website, priority, status, and search text. You can change a lead's status (New → Contacted → Interested → Won / Lost) and edit its notes in the table. Click a row to see all its reasons.
- One crawl runs at a time; any you start meanwhile wait in the queue.
- Listens on **127.0.0.1 only** with no login, so it's for your machine only.

## 6. Architecture

One Rust binary in layers (ports and adapters):

```
domain/          pure types: listing, lead, job, enums
application/     rules (analyzer, contact extraction), ports (traits), CrawlService
infrastructure/  browser (chromiumoxide), Google Maps source, site fetcher, SQLite repo, Excel writer
interfaces/      CLI (clap), HTTP API (axum) + embedded dashboard
```

The application layer depends only on traits, so the pipeline can be tested with fakes and no browser.

**Stack:** Rust 1.100, tokio, chromiumoxide (Chrome DevTools Protocol, drives your installed Chrome/Edge), scraper (HTML parsing), rusqlite (bundled SQLite), rust_xlsxwriter, axum 0.8, clap, serde, tracing.

**CLI:**
- `leadhunter serve [--port 8080] [--headful] [--concurrency 3]` starts the dashboard.
- `leadhunter crawl --niche dentist --city Surat [--limit 30] [--headful]` runs one crawl from the terminal and prints the Excel path.

**Data:** `data/leads.db` (SQLite), `output/*.xlsx`.

## 7. Limits and risks

- **Google's terms** don't allow automated scraping of Maps. LeadHunter keeps the volume low (3 pages at once, random 1–2.5 s delays, at most 200 results per run), but Google can still show a CAPTCHA or block heavy use. LeadHunter **won't try to solve CAPTCHAs**: if one appears, the job fails with a clear message. If you need more volume, the official Places API is the safe route, and it can plug in later as a second `LeadSource`.
- Google changes the Maps page layout from time to time. All Maps selectors live in one file (`google_maps.rs`), so a layout change is a one-file fix.
- Emails come only from what businesses publish on their own websites.
- Before cold-emailing anyone, follow the anti-spam law for your country (e.g. CAN-SPAM, GDPR, India's DPDP Act).
