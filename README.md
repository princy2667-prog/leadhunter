# LeadHunter

Finds local businesses on Google Maps for a **niche + city**, audits their websites in a real browser,
and gives you an Excel lead sheet plus a dashboard to manage the leads.

## Run

Needs Rust and Google Chrome (or Edge).

```powershell
cargo build --release
# Once: create the Admin account (asks for a password)
.\target\release\leadhunter.exe create-admin --username owner
# Dashboard (start crawls, manage leads, download Excel)
.\target\release\leadhunter.exe serve            # then open http://127.0.0.1:8080 and log in
# Or one crawl from the terminal
.\target\release\leadhunter.exe crawl --niche dentist --city Surat --limit 30
```

Options: `--headful` (watch the browser), `--concurrency 3` (pages in parallel, 1-8),
`--chrome-path <exe>` (or env `CHROME_PATH`), `--data-dir data`, `--output-dir output`, `--port 8080`, `--host 127.0.0.1`.

## Team use

Sales employees log in to the same dashboard, find and claim leads, call or email them, and the Admin sees
everything they do.

1. **Create the Admin** once: `leadhunter create-admin --username owner`. The password is typed at a hidden
   prompt (at least 8 characters). In a script you can pipe it in on stdin instead; never put it on the command line.
2. **Open it to your office network**: `leadhunter serve --host 0.0.0.0`. Employees then browse to
   `http://<this-computer's-IP>:8080`. Use the default `--host 127.0.0.1` to keep it on this computer only.
   Over the internet, put it behind HTTPS (a reverse proxy such as Caddy or nginx that sets `X-Forwarded-Proto: https`);
   the login cookie is then marked Secure.
3. **Add employees** in the **Team** tab. Each gets a username and a first password you hand them in person.
   Disabling someone logs them out at once.
4. **Turn on email** (optional) by setting these environment variables before `serve`; without them the Email
   button stays off and calls and WhatsApp still work:

   ```powershell
   $env:SMTP_HOST = "smtp.your-provider.com"
   $env:SMTP_PORT = "587"            # 587 = STARTTLS (default), 465 = TLS
   $env:SMTP_USER = "sales@yourcompany.com"
   $env:SMTP_PASSWORD = "<app password from your mail provider>"
   $env:SMTP_FROM = "Your Company <sales@yourcompany.com>"
   ```

   The password is only read from the environment: it is never logged, stored in the database, or shown in the
   dashboard. Edit the email text in the **Templates** tab (`{business}`, `{employee}`, `{why_website}`, `{improvements}`).

### Put it online for your sales team

Nobody can sign up. On the login page anyone can press **Request access** and send their name, phone and a
note. You see the requests in the **Team** tab: **Approve** creates their account with a username and first
password you choose (give those to them in person or by phone), **Reject** turns them down. Every request,
approval and rejection is in the activity log.

To run it from this PC with a free public HTTPS link:

1. Install Cloudflare's tunnel once: `winget install --id Cloudflare.cloudflared`
2. Build once: `cargo build --release`, and create your Admin account (step 1 above) with a strong password.
3. Double-click **Start LeadHunter Online.bat**. A second window shows the public address
   (`https://<random-words>.trycloudflare.com`). Send it to your team.

The server then only listens on this PC (`127.0.0.1`); the internet reaches it only through the tunnel, over
HTTPS. The link works while this PC is on and both windows are open, and it changes every time you start it.
For a link that never changes, add a domain to a free Cloudflare account and use a named tunnel instead.

How the work is split:

- **Find leads** is the shared pool. **Claim** moves a lead to that employee's **My leads**; nobody else can see,
  change, call-log or email it. If two searches found the same business, it can only be claimed by one person.
- **Call** opens the phone app (`tel:` link, works on phones and with Windows Phone Link) and then asks how it went:
  interested, not interested, no answer, busy, wrong number, or call back on a date. Call-backs appear in
  **Call back today**.
- **Monitor** (Admin): per-person calls, emails, claims, leads that became interested or won, and a feed of every
  action, filterable by person, action and date, with **Export Excel**. Dates follow this computer's time zone.
- Employees' activity is recorded: logins, claims, calls, emails, status and note changes and downloads all go into
  the activity log the Admin sees. Tell your team.

## Output — one workbook per run: `output/<niche>_<city>_<timestamp>.xlsx`

| Sheet | Rows | Columns |
|---|---|---|
| **All Leads - Analysis** | every business, best score first | name, category, **website type**, website, *why they need a website*, *website improvements*, email + **Work / Gmail-Personal**, **needs Meta marketing** + reasons, phone, rating, reviews, Hot/Warm/Cold, **score** + *why this score*, Maps link |
| **No Website - Call List** | businesses with no real website (none, a social page, or a directory listing) | name, phone, **number type** (Private mobile / Company landline / toll-free), category, address, rating, reviews, score, listed link, Maps link |

**Website type.** The "website" on a Maps listing is often not one. A Facebook/Instagram/WhatsApp/Linktree link
counts as *Social page only* and a JustDial/Practo/IndiaMART listing as *Directory listing only*: both are treated as
no website and not audited. Sites on free builder subdomains (business.site, wixsite.com, grexa.site, blogspot...)
are *Free builder site*, flagged as an upgrade opportunity. Lists live in `src/domain/site.rs`.

**Broken websites.** When a site won't load in the browser, a plain request checks why: domain gone or expired,
no server, invalid HTTPS certificate, server error, missing home page (404), or no answer at all. Pages that load but
are a parking / "for sale", hosting-suspended or "coming soon" / default server page count as broken too. A site
that is only slow is audited from the plain request instead of being called broken.

**Google Maps status.** Permanently closed businesses score 0 and are left off the call list; temporarily closed
ones lose 25 points; a listing with no opening hours gains 5 (an incomplete listing is an easy opener).

**Emails.** Home, contact and (when still nothing is found) About pages are read, including emails hidden by
Cloudflare, written as `name [at] site [dot] com`, or as HTML entities. Theme placeholders like
`your-email@...` are dropped.

**Score (0-100).** Every lead gets points with a reason for each, shown in the dashboard and the Excel file:
need (no website +40, social page only +40, directory only +35, broken site +35 (+20 if it only didn't answer), free builder +25, site problems up
to +30 weighted by how much they matter, no Meta Pixel +5), fit (reviews up to +15, rating ≥4 +5, mobile number +10,
company number +5, email +5) and penalties (no phone −15, rating under 3.5 −5, 1000+ reviews −20, a site listing
several branches −15). **Hot** is 65+, **Warm** 45-64, **Cold** below 45. When the rules change, saved leads are
re-scored automatically the next time the app starts (their status, notes and owner are kept).

**One lead per business.** A business is saved once, by its Google Maps place, however many crawls find it. Finding
it again refreshes its details and adds it to that crawl's list and Excel file, without touching who is working it.

Website audit checks: HTTPS, mobile viewport, load time, title, meta description, H1, image alt text,
click-to-call, WhatsApp button, contact form, Google Analytics / Tag Manager, schema.org, copyright year.
Meta check: Meta Pixel, Facebook link, Instagram link, review count.

## Architecture (ports & adapters)

```
src/
  domain/          pure types: BusinessListing, Lead, CrawlJob, enums
  application/     rules (analyzer.rs, contact.rs), ports.rs (traits), crawl_service.rs (pipeline)
  infrastructure/  browser.rs (chromiumoxide), google_maps.rs, site_fetcher.rs, sqlite_repo.rs, excel_report.rs
  interfaces/      cli.rs (clap), http/ (axum JSON API)
  app.rs           wires real adapters together
static/dashboard.html   embedded single-page dashboard
```

All Google Maps selectors live in `src/infrastructure/google_maps.rs`; if Google changes its layout, fix them there.
Run `cargo test` for the rule, storage, Excel, pipeline and API tests (no browser needed).

## Notes

- Google Analytics only covers sites you own, so it can't list other businesses. Here it is used as an
  audit check (is GA/GTM installed on the lead's site?).
- Google's terms don't allow automated Maps scraping. Keep runs small; if Google shows a CAPTCHA the
  job stops with a message (it is never solved automatically). The Places API is the safe route for volume.
- Number type is a guess from the number's format (tuned for India).
- Follow anti-spam law (CAN-SPAM, GDPR, India DPDP) before cold outreach.
