# LeadHunter for a Sales Team — Design

**Date:** 2026-12-30
**Status:** Approved in chat ("ok do it") on the design below

## Why

The owner wants sales employees to work the leads LeadHunter finds: claim a lead, call or
email it, record what happened. The owner needs to see who did what, so the team can grow
and stay accountable.

## Goals

- Each person has their own login. The owner is **Admin**, everyone else is **Employee**.
- A lead is worked by one person at a time (claiming), so a business is never called twice.
- Calls and emails are started from the app and recorded with their outcome.
- Every action is recorded with who, what and when, and the owner can see it per employee and per day.

## Non-goals

- No call recording or automatic dialing. Calls go through the employee's phone and they log the outcome themselves.
- No inbox: replies to emails land in the company mailbox, not in the app.
- No running crawls in parallel. They still run one at a time.
- No deploying to a server as part of this work. That is a separate step and needs the owner's OK (it costs money and puts the app on the internet).

## Anti-goals (failure even if it "works")

- Employees can see or change each other's claimed leads, or can see the monitor page.
- An action happens without a record of who did it.
- Passwords or the mail password are stored or logged in plain text.

## Approaches considered

1. **Extend the existing Rust app (picked).** Add users, sessions and an activity log to the
   same SQLite database and the same Axum server. One program, one file to back up.
2. Put a ready-made CRM (HubSpot, Zoho) in front and push leads into it. That gives better
   phone and email tools, but costs per seat and splits the data in two.
3. A separate admin app. More moving parts for no gain at this size.

## Design

### Accounts and login
- `leadhunter create-admin --username <name>` creates the first Admin. The password is typed at a prompt, never on the command line.
- The Admin adds, disables and resets passwords for employees on a **Team** page.
- Passwords are stored as Argon2 hashes.
- Login sets a random session cookie (HttpOnly, SameSite=Strict, and Secure when served over HTTPS). Sessions last 12 hours. Disabling a user ends their sessions.
- Five failed logins in a row lock the account for 15 minutes.

### Who sees what
- **Employee:** unclaimed leads plus leads they have claimed. They can claim, release, call, email, set status and write notes on their own leads. They can start crawls.
- **Admin:** everything, plus reassigning any lead, the Team page, Templates, and the Monitor page.

### Claiming
- **Claim** assigns the lead to the employee. It is refused if the same business (same Maps place) is already claimed by someone else under another crawl.
- **Release** puts it back in the pool. The Admin can reassign any lead to anyone.

### Calling
- **Call** is a `tel:` link, so on a phone it dials. The click is recorded as *call started*.
- An outcome form then opens: Interested / Not interested / No answer / Busy / Wrong number / Call back on a date. It has a note field and is recorded as *call logged*.
- "Call back on a date" adds the lead to the employee's **Follow-ups** list for that day.

### Emailing
- Emails are sent from the company mailbox over SMTP. Settings come from environment variables (`SMTP_HOST`, `SMTP_PORT`, `SMTP_USER`, `SMTP_PASSWORD`, `SMTP_FROM`), which the owner sets. The app never shows the password.
- The Admin manages **templates** with placeholders: `{business}`, `{employee}`, `{improvements}`, `{why_website}`.
- The employee picks a template, edits the text, and sends. Every attempt is logged as *email sent* or *email failed* (with the error), including subject and recipient.
- Without SMTP settings the Email button is disabled and says why.

### Activity log (the record behind monitoring)
- One table, written in the same database transaction as the action itself.
- Each entry has: who, lead (if any), kind, short detail, and time.
- Kinds: login, logout, login_failed, crawl_requested, lead_claimed, lead_released, lead_reassigned, call_started, call_logged, email_sent, email_failed, status_changed, note_changed, excel_downloaded, user_created, user_disabled, password_reset, template_saved.
- Every lead's detail view shows its timeline.

### Monitor page (Admin only)
- Per employee, for a date range (default today): calls, calls by outcome, emails sent, leads claimed, interested, won, last active time.
- An activity feed filtered by employee, kind and date.
- Export the feed and the totals to Excel.

### Crawls
- Unchanged pipeline. Each job records who requested it. Employees see crawl status and can download a crawl's Excel file only if they requested it; the Admin can download any.

### Running it for the team
- A new `--host` option (default `127.0.0.1`) lets it listen on the office network (`0.0.0.0`).
- Over the internet it must sit behind HTTPS (a reverse proxy, or the hosting provider's). Deployment is the separate step noted in Non-goals.

## Left to the builder
- Table and column names, the migration of the existing database (existing leads become unclaimed), page layout in the existing single-file dashboard style, the Rust crates used (`argon2`, `lettre` for SMTP, `rpassword` for the prompt).
