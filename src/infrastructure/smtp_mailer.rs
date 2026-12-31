//! Sends email through the company's SMTP server, configured only by SMTP_* environment variables.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use lettre::message::header::ContentType;
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::application::ports::Mailer;

pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
    from_text: String,
    host: String,
    port: u16,
}

/// Shows where mail goes, never the password.
impl std::fmt::Debug for SmtpMailer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpMailer").field("host", &self.host).field("port", &self.port).field("from", &self.from_text).finish()
    }
}

impl SmtpMailer {
    /// `Ok(None)` when SMTP_HOST is unset (email switched off).
    pub fn from_env() -> Result<Option<Self>> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let get = |key: &str| get(key).map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(host) = get("SMTP_HOST") else { return Ok(None) };
        let missing: Vec<&str> = ["SMTP_USER", "SMTP_PASSWORD", "SMTP_FROM"].into_iter().filter(|k| get(k).is_none()).collect();
        if !missing.is_empty() {
            bail!("SMTP_HOST is set but {} {} missing", missing.join(", "), if missing.len() == 1 { "is" } else { "are" });
        }
        let port: u16 = match get("SMTP_PORT") {
            Some(p) => p.parse().with_context(|| format!("SMTP_PORT must be a number, got {p:?}"))?,
            None => 587,
        };
        let from_text = get("SMTP_FROM").unwrap_or_default();
        let from: Mailbox = from_text.parse().with_context(|| format!("SMTP_FROM is not an email address: {from_text:?}"))?;
        let credentials = Credentials::new(get("SMTP_USER").unwrap_or_default(), get("SMTP_PASSWORD").unwrap_or_default());
        let builder = if port == 465 {
            AsyncSmtpTransport::<Tokio1Executor>::relay(&host)
        } else {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&host)
        }
        .with_context(|| format!("setting up TLS for {host}"))?;
        let transport = builder.port(port).credentials(credentials).timeout(Some(Duration::from_secs(30))).build();
        Ok(Some(Self { transport, from, from_text, host, port }))
    }
}

#[async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, to: &str, subject: &str, body: &str, reply_to: Option<&str>) -> Result<()> {
        let to: Mailbox = to.parse().with_context(|| format!("{to:?} is not a valid email address"))?;
        let mut message = Message::builder().from(self.from.clone()).to(to).subject(subject).header(ContentType::TEXT_PLAIN);
        if let Some(reply_to) = reply_to {
            message = message.reply_to(reply_to.parse().context("invalid reply-to address")?);
        }
        let message = message.body(body.to_string())?;
        self.transport.send(message).await.map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(())
    }

    fn from_address(&self) -> &str {
        &self.from_text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_env_none_when_unset() {
        let none = |_: &str| None::<String>;
        assert!(SmtpMailer::from_lookup(none).unwrap().is_none());

        let partial = |k: &str| (k == "SMTP_HOST").then(|| "smtp.example.com".to_string());
        let err = SmtpMailer::from_lookup(partial).err().unwrap().to_string();
        assert!(err.contains("SMTP_USER"), "{err}");

        let full = |k: &str| match k {
            "SMTP_HOST" => Some("smtp.example.com".into()),
            "SMTP_PORT" => Some("465".into()),
            "SMTP_USER" => Some("sales@example.com".into()),
            "SMTP_PASSWORD" => Some("not-a-real-secret".into()),
            "SMTP_FROM" => Some("Sales <sales@example.com>".into()),
            _ => None,
        };
        let mailer = SmtpMailer::from_lookup(full).unwrap().unwrap();
        assert_eq!(mailer.from_address(), "Sales <sales@example.com>");
        assert!(!format!("{mailer:?}").contains("not-a-real-secret"), "the password never shows up in logs");

        let bad_port = |k: &str| if k == "SMTP_PORT" { Some("abc".into()) } else { full(k) };
        assert!(SmtpMailer::from_lookup(bad_port).is_err());
    }
}
