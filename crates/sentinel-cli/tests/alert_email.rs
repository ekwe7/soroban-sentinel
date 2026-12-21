use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Parser;
use sentinel_cli::alerts::email::{EmailAlertNotifier, EmailPayload, EmailTransport, SmtpConfig};
use sentinel_cli::args::{Cli, Commands};

#[derive(Clone, Default)]
struct MockTransport {
    sent: Arc<Mutex<Vec<EmailPayload>>>,
}

impl EmailTransport for MockTransport {
    fn send<'a>(
        &'a self,
        _config: &'a SmtpConfig,
        payload: &'a EmailPayload,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            self.sent.lock().unwrap().push(payload.clone());
            Ok(())
        })
    }
}

fn sample_config() -> SmtpConfig {
    SmtpConfig {
        host: "smtp.example.com".to_owned(),
        port: 587,
        user: Some("mailer".to_owned()),
        password: Some("super-secret-password".to_owned()),
        to: "ops@example.com".to_owned(),
        from: "sentinel@example.com".to_owned(),
    }
}

#[tokio::test]
async fn email_notifier_deduplicates_within_window_and_resends_after_expiry() {
    let transport = MockTransport::default();
    let sent = transport.sent.clone();
    let mut notifier = EmailAlertNotifier::new(sample_config(), transport, Duration::from_secs(60));

    let t0 = Instant::now();
    assert!(notifier
        .notify_at("testnet:C123:Critical", "Alert", "Body", t0)
        .await
        .unwrap());
    assert!(!notifier
        .notify_at(
            "testnet:C123:Critical",
            "Alert",
            "Body",
            t0 + Duration::from_secs(10)
        )
        .await
        .unwrap());
    assert!(notifier
        .notify_at(
            "testnet:C123:Critical",
            "Alert",
            "Body",
            t0 + Duration::from_secs(61)
        )
        .await
        .unwrap());

    let records = sent.lock().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].to, "ops@example.com");
    assert_eq!(records[0].from, "sentinel@example.com");
}

#[test]
fn smtp_config_debug_redacts_password() {
    let debug_str = format!("{:?}", sample_config());
    assert!(debug_str.contains("[REDACTED]"));
    assert!(!debug_str.contains("super-secret-password"));
}

#[test]
fn smtp_config_validates_required_watch_args() {
    let cli = Cli::try_parse_from([
        "sentinel",
        "watch",
        "CAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAD2KM",
        "--alert-email-to",
        "ops@example.com",
    ])
    .unwrap();
    let Commands::Watch(args) = cli.command else {
        panic!("expected watch command");
    };
    let err = SmtpConfig::from_watch_args(&args).unwrap_err();
    assert!(err.contains("--alert-email-from"));
}
