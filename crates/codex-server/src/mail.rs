//! Email: instant notification emails and a daily digest, sent through an SMTP server.
//!
//! Configure with `CODEX_SMTP_URL` (for example `smtps://user:pass@smtp.example.com` or
//! `smtp://user:pass@smtp.example.com:587?tls=required`) and `CODEX_MAIL_FROM`
//! ("Codex <codex@example.com>"). Without them nothing is sent and the settings screen
//! says so. Each person chooses in Settings whether to get emails.

use crate::{db, S};
use lettre::{message::header::ContentType, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use rusqlite::{params, Connection, OptionalExtension};
use std::sync::OnceLock;

struct Mailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: lettre::message::Mailbox,
}

fn mailer() -> Option<&'static Mailer> {
    static M: OnceLock<Option<Mailer>> = OnceLock::new();
    M.get_or_init(|| {
        let url = std::env::var("CODEX_SMTP_URL").ok().filter(|u| !u.is_empty())?;
        let from = std::env::var("CODEX_MAIL_FROM").ok().filter(|f| !f.is_empty()).unwrap_or_else(|| "Codex <codex@localhost>".into());
        let transport = match AsyncSmtpTransport::<Tokio1Executor>::from_url(&url) {
            Ok(t) => t.build(),
            Err(e) => {
                tracing::error!("CODEX_SMTP_URL is not a valid SMTP URL: {e}");
                return None;
            }
        };
        let from = match from.parse() {
            Ok(f) => f,
            Err(e) => {
                tracing::error!("CODEX_MAIL_FROM is not a valid address: {e}");
                return None;
            }
        };
        Some(Mailer { transport, from })
    })
    .as_ref()
}

pub fn enabled() -> bool {
    mailer().is_some()
}

/// A person's email preferences.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Prefs {
    /// "off" or "daily"
    #[serde(default)]
    pub digest: String,
    /// Email straight away for mentions, replies, assignments and access requests.
    #[serde(default)]
    pub email_mentions: bool,
}

pub fn prefs(conn: &Connection, user_id: &str) -> Prefs {
    conn.query_row("SELECT digest, email_mentions FROM user_prefs WHERE user_id=?1", [user_id], |r| {
        Ok(Prefs { digest: r.get(0)?, email_mentions: r.get::<_, i64>(1)? != 0 })
    })
    .optional()
    .ok()
    .flatten()
    .unwrap_or(Prefs { digest: "off".into(), email_mentions: false })
}

pub fn set_prefs(conn: &Connection, user_id: &str, p: &Prefs) -> rusqlite::Result<()> {
    let digest = if p.digest == "daily" { "daily" } else { "off" };
    conn.execute(
        "INSERT INTO user_prefs(user_id,digest,email_mentions,last_digest_at) VALUES(?1,?2,?3,?4)
         ON CONFLICT(user_id) DO UPDATE SET digest=excluded.digest, email_mentions=excluded.email_mentions",
        params![user_id, digest, p.email_mentions as i64, db::now()],
    )?;
    Ok(())
}

fn send(to: String, subject: String, body: String) {
    let Some(m) = mailer() else { return };
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    rt.spawn(async move {
        let Ok(to) = to.parse() else { return };
        let msg = Message::builder().from(m.from.clone()).to(to).subject(subject).header(ContentType::TEXT_PLAIN).body(body);
        match msg {
            Ok(msg) => {
                if let Err(e) = m.transport.send(msg).await {
                    tracing::warn!("email not sent: {e}");
                }
            }
            Err(e) => tracing::warn!("email not built: {e}"),
        }
    });
}

fn public_url() -> String {
    std::env::var("CODEX_PUBLIC_URL").unwrap_or_default()
}

/// Called for every new notification: email it now if the person asked for that.
pub fn on_notification(conn: &Connection, user_id: &str, kind: &str, title: &str, body: &str, link: &str) {
    if !enabled() || !matches!(kind, "mention" | "reply" | "assignment" | "access") {
        return;
    }
    if !prefs(conn, user_id).email_mentions {
        return;
    }
    let Ok(email) = conn.query_row("SELECT email FROM users WHERE id=?1 AND disabled=0", [user_id], |r| r.get::<_, String>(0)) else { return };
    let text = format!("{title}\n\n{body}\n\nOpen in Codex: {}/{link}\n\nYou get these emails because of your notification settings in Codex.", public_url());
    send(email, title.to_string(), text);
}

/// Hourly: send the daily digest to everyone who chose it and has unread notifications
/// since their last one.
pub fn start_digests(st: S) {
    if !enabled() {
        return;
    }
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
        loop {
            tick.tick().await;
            send_due_digests(&st.db());
        }
    });
}

pub fn send_due_digests(conn: &Connection) {
    let day_ago = db::now() - 86_400_000;
    let due: Vec<(String, String, i64)> = conn
        .prepare(
            "SELECT p.user_id, u.email, p.last_digest_at FROM user_prefs p JOIN users u ON u.id=p.user_id
             WHERE p.digest='daily' AND p.last_digest_at < ?1 AND u.disabled=0",
        )
        .and_then(|mut s| s.query_map([day_ago], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|it| it.flatten().collect()))
        .unwrap_or_default();
    for (uid, email, since) in due {
        let items: Vec<(String, String)> = conn
            .prepare("SELECT title, link FROM notifications WHERE user_id=?1 AND read=0 AND created_at>?2 ORDER BY created_at DESC LIMIT 30")
            .and_then(|mut s| s.query_map(params![uid, since], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()))
            .unwrap_or_default();
        let _ = conn.execute("UPDATE user_prefs SET last_digest_at=?2 WHERE user_id=?1", params![uid, db::now()]);
        if items.is_empty() {
            continue;
        }
        let url = public_url();
        let lines: String = items.iter().map(|(t, l)| format!("• {t}\n  {url}/{l}\n")).collect();
        let subject = format!("Codex: {} update{} for you", items.len(), if items.len() == 1 { "" } else { "s" });
        send(email, subject, format!("Here's what happened since your last digest:\n\n{lines}\nChange how often you get this in Codex → Settings → Notifications."));
    }
}
