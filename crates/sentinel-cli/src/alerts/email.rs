//! Email alert payload formatting, deduplication, and transport abstraction.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use crate::args::WatchArgs;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmailPayload {
    pub to: String,
    pub from: String,
    pub subject: String,
    pub body: String,
}

#[derive(Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
    pub to: String,
    pub from: String,
}

impl std::fmt::Debug for SmtpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("to", &self.to)
            .field("from", &self.from)
            .finish()
    }
}

impl SmtpConfig {
    pub fn from_watch_args(args: &WatchArgs) -> Result<Option<Self>, String> {
        let any_set = args.alert_email_to.is_some()
            || args.alert_email_from.is_some()
            || args.alert_smtp_host.is_some()
            || args.alert_smtp_port.is_some()
            || args.alert_smtp_user.is_some()
            || args.alert_smtp_password.is_some();
        if !any_set {
            return Ok(None);
        }
        let to = args
            .alert_email_to
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                "--alert-email-to is required when email alerting is enabled".to_owned()
            })?;
        let from = args
            .alert_email_from
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                "--alert-email-from is required when email alerting is enabled".to_owned()
            })?;
        let host = args
            .alert_smtp_host
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                "--alert-smtp-host is required when email alerting is enabled".to_owned()
            })?;
        Ok(Some(Self {
            host,
            port: args.alert_smtp_port.unwrap_or(587),
            user: args.alert_smtp_user.clone(),
            password: args.alert_smtp_password.clone(),
            to,
            from,
        }))
    }
}

pub trait EmailTransport: Send + Sync {
    fn send<'a>(
        &'a self,
        config: &'a SmtpConfig,
        payload: &'a EmailPayload,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

pub struct DeduplicationTracker {
    window: Duration,
    last_sent: HashMap<String, Instant>,
}

impl DeduplicationTracker {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            last_sent: HashMap::new(),
        }
    }

    pub fn should_send(&mut self, key: &str, now: Instant) -> bool {
        if let Some(&prev) = self.last_sent.get(key) {
            if now.duration_since(prev) < self.window {
                return false;
            }
        }
        self.last_sent.insert(key.to_owned(), now);
        true
    }
}

pub struct EmailAlertNotifier<T: EmailTransport> {
    config: SmtpConfig,
    transport: T,
    dedup: DeduplicationTracker,
}

impl<T: EmailTransport> EmailAlertNotifier<T> {
    pub fn new(config: SmtpConfig, transport: T, dedup_window: Duration) -> Self {
        Self {
            config,
            transport,
            dedup: DeduplicationTracker::new(dedup_window),
        }
    }

    pub async fn notify(
        &mut self,
        dedup_key: &str,
        subject: impl Into<String>,
        body: impl Into<String>,
    ) -> Result<bool, String> {
        self.notify_at(dedup_key, subject, body, Instant::now())
            .await
    }

    pub async fn notify_at(
        &mut self,
        dedup_key: &str,
        subject: impl Into<String>,
        body: impl Into<String>,
        now: Instant,
    ) -> Result<bool, String> {
        if !self.dedup.should_send(dedup_key, now) {
            return Ok(false);
        }
        let payload = EmailPayload {
            to: self.config.to.clone(),
            from: self.config.from.clone(),
            subject: subject.into(),
            body: body.into(),
        };
        self.transport.send(&self.config, &payload).await?;
        Ok(true)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SmtpTcpTransport;

impl SmtpTcpTransport {
    async fn read_smtp_code<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Result<u16, String> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader
                .read_line(&mut line)
                .await
                .map_err(|e| format!("SMTP read error: {e}"))?;
            if n == 0 {
                return Err("SMTP connection closed unexpectedly".to_owned());
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed.len() >= 3 {
                let code: u16 = trimmed[..3]
                    .parse()
                    .map_err(|_| format!("invalid SMTP response: {trimmed}"))?;
                if trimmed.as_bytes().get(3) == Some(&b'-') {
                    continue;
                }
                return Ok(code);
            }
        }
    }

    async fn expect_code<R: AsyncBufReadExt + Unpin>(
        reader: &mut R,
        expected_prefix: u8,
    ) -> Result<(), String> {
        let code = Self::read_smtp_code(reader).await?;
        if (code / 100) as u8 != expected_prefix {
            return Err(format!("unexpected SMTP status code {code}"));
        }
        Ok(())
    }
}

impl EmailTransport for SmtpTcpTransport {
    fn send<'a>(
        &'a self,
        config: &'a SmtpConfig,
        payload: &'a EmailPayload,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let addr = format!("{}:{}", config.host, config.port);
            let stream = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(&addr))
                .await
                .map_err(|_| format!("SMTP connection to {addr} timed out"))?
                .map_err(|e| format!("SMTP connection to {addr} failed: {e}"))?;
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);

            Self::expect_code(&mut reader, 2).await?;
            write_half
                .write_all(b"EHLO soroban-sentinel\r\n")
                .await
                .map_err(|e| format!("SMTP write error: {e}"))?;
            Self::expect_code(&mut reader, 2).await?;

            if let (Some(user), Some(pass)) = (&config.user, &config.password) {
                let raw_auth = format!("\0{user}\0{pass}");
                let encoded = base64_encode(raw_auth.as_bytes());
                let cmd = format!("AUTH PLAIN {encoded}\r\n");
                write_half
                    .write_all(cmd.as_bytes())
                    .await
                    .map_err(|e| format!("SMTP AUTH write error: {e}"))?;
                Self::expect_code(&mut reader, 2).await?;
            }

            let mail_from = format!("MAIL FROM:<{}>\r\n", payload.from);
            write_half
                .write_all(mail_from.as_bytes())
                .await
                .map_err(|e| format!("SMTP MAIL FROM error: {e}"))?;
            Self::expect_code(&mut reader, 2).await?;

            let rcpt_to = format!("RCPT TO:<{}>\r\n", payload.to);
            write_half
                .write_all(rcpt_to.as_bytes())
                .await
                .map_err(|e| format!("SMTP RCPT TO error: {e}"))?;
            Self::expect_code(&mut reader, 2).await?;

            write_half
                .write_all(b"DATA\r\n")
                .await
                .map_err(|e| format!("SMTP DATA error: {e}"))?;
            Self::expect_code(&mut reader, 3).await?;

            let body_escaped = payload.body.replace("\r\n.", "\r\n..");
            let message = format!(
                "From: {}\r\nTo: {}\r\nSubject: {}\r\n\r\n{}\r\n.\r\n",
                payload.from, payload.to, payload.subject, body_escaped
            );
            write_half
                .write_all(message.as_bytes())
                .await
                .map_err(|e| format!("SMTP body write error: {e}"))?;
            Self::expect_code(&mut reader, 2).await?;

            let _ = write_half.write_all(b"QUIT\r\n").await;
            Ok(())
        })
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}
