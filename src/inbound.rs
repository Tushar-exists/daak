//! Inbound SMTP for our bounce subdomains and feedback-loop addresses.
//!
//! - `b-<id>-<tag>@bounce.<tenant domain>` (VERP): late bounces (RFC 3464 DSNs) for that message.
//!   The HMAC tag is checked at RCPT time, so forged bounces are refused before any data.
//! - `fbl@`, `abuse@`, `postmaster@`: ARF spam complaints (RFC 5965) from Yahoo CFL / Microsoft JMRP
//!   become complaint suppressions; anything else is kept for the abuse desk.
//!
//! Accepted mail always gets 250 (we never generate bounces of bounces).
// STARTTLS is offered when TLS_CERT_FILE/TLS_KEY_FILE are set (receivers like Gmail prefer it for ARF/DSN).
// ponytail: one recipient per transaction; senders of DSNs and ARFs cope.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use tokio::io::{AsyncBufReadExt, BufStream};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::classify::{self, Reply, Verdict};
use crate::submission::{Conn, read_line, say};
use crate::{Config, mail, worker};

const MAX_MESSAGE: u64 = 10 << 20;
const IDLE: Duration = Duration::from_secs(120);
const REPORT_BOXES: [&str; 3] = ["fbl", "abuse", "postmaster"];

pub async fn serve(listener: TcpListener, cfg: Arc<Config>, pool: PgPool, tls: Option<TlsAcceptor>) {
    let sem = Arc::new(tokio::sync::Semaphore::new(200));
    while let Ok((conn, peer)) = listener.accept().await {
        let Ok(permit) = sem.clone().acquire_owned().await else { return };
        let (cfg, pool, tls) = (cfg.clone(), pool.clone(), tls.clone());
        tokio::spawn(async move {
            if let Err(e) = session(conn, &cfg, &pool, tls).await {
                tracing::debug!(%peer, error = %e, "inbound session ended");
            }
            drop(permit);
        });
    }
}

enum Rcpt {
    Bounce(Uuid),
    Reports(String),
}

async fn session(conn: TcpStream, cfg: &Config, pool: &PgPool, tls: Option<TlsAcceptor>) -> anyhow::Result<()> {
    let mut c: Conn = BufStream::new(Box::new(conn));
    let mut secure = false;
    say(&mut c, &format!("220 {} ESMTP Daak", cfg.bounce_mx_host)).await?;
    let mut rcpt: Option<Rcpt> = None;
    loop {
        let cmd = read_line(&mut c, IDLE).await?;
        let upper = cmd.to_ascii_uppercase();
        let reply: String = if upper.starts_with("EHLO") {
            let starttls = if tls.is_some() && !secure { "250-STARTTLS\r\n" } else { "" };
            format!("250-{}\r\n250-8BITMIME\r\n{starttls}250 SIZE {MAX_MESSAGE}", cfg.bounce_mx_host)
        } else if upper.starts_with("HELO") {
            format!("250 {}", cfg.bounce_mx_host)
        } else if upper == "STARTTLS" && !secure && tls.is_some() {
            say(&mut c, "220 2.0.0 ready").await?;
            let acc = tls.clone().expect("checked");
            c = BufStream::new(Box::new(timeout(IDLE, acc.accept(c.into_inner())).await??));
            secure = true;
            rcpt = None;
            continue;
        } else if upper.starts_with("MAIL FROM:") {
            rcpt = None;
            "250 2.1.0 OK".into()
        } else if upper.starts_with("RCPT TO:") {
            if rcpt.is_some() {
                "452 4.5.3 one recipient per message, please".into()
            } else {
                match accept_rcpt(cfg, &cmd) {
                    Some(r) => {
                        rcpt = Some(r);
                        "250 2.1.5 OK".into()
                    }
                    None => "550 5.1.1 no such mailbox".into(),
                }
            }
        } else if upper == "DATA" {
            let Some(target) = rcpt.take() else {
                say(&mut c, "503 5.5.1 RCPT first").await?;
                continue;
            };
            say(&mut c, "354 go ahead").await?;
            let data = read_data(&mut c).await?;
            if let Err(e) = handle(pool, target, &data).await {
                tracing::error!(error = %format!("{e:#}"), "processing inbound report failed");
                say(&mut c, "451 4.3.0 try again later").await?;
                continue;
            }
            "250 2.0.0 thanks".into()
        } else if upper == "QUIT" {
            say(&mut c, "221 bye").await?;
            return Ok(());
        } else if upper == "RSET" || upper == "NOOP" {
            rcpt = None;
            "250 OK".into()
        } else {
            "502 5.5.1 not implemented".into()
        };
        say(&mut c, &reply).await?;
    }
}

fn accept_rcpt(cfg: &Config, cmd: &str) -> Option<Rcpt> {
    let addr = cmd.split_once('<')?.1.split_once('>')?.0;
    let (local, _domain) = addr.rsplit_once('@')?;
    if let Some(id) = mail::parse_verp(cfg, local) {
        return Some(Rcpt::Bounce(id));
    }
    let local = local.to_ascii_lowercase();
    REPORT_BOXES.contains(&local.as_str()).then(|| Rcpt::Reports(addr.to_ascii_lowercase()))
}

async fn read_data<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R) -> anyhow::Result<Vec<u8>> {
    let mut data = Vec::new();
    loop {
        let mut line = Vec::new();
        anyhow::ensure!(timeout(IDLE, r.read_until(b'\n', &mut line)).await?? > 0, "closed during DATA");
        if line == b".\r\n" || line == b".\n" {
            return Ok(data);
        }
        anyhow::ensure!((data.len() as u64) < MAX_MESSAGE, "message too large");
        data.extend_from_slice(if line.starts_with(b"..") { &line[1..] } else { &line });
    }
}

async fn handle(pool: &PgPool, target: Rcpt, data: &[u8]) -> anyhow::Result<()> {
    let text = String::from_utf8_lossy(data);
    let fields = unfolded_fields(&text);
    match target {
        Rcpt::Bounce(id) => {
            let Some(dsn) = parse_dsn(&fields) else {
                tracing::debug!(%id, "non-DSN mail to a bounce address (auto-reply?); ignored");
                return Ok(());
            };
            let verdict = classify::classify(&dsn);
            if matches!(verdict, Verdict::Delivered | Verdict::Retry) {
                return Ok(()); // "delayed" or "delivered" notices
            }
            let changed = worker::record_bounce(pool, id, None, verdict, Some(&dsn), &format!("late bounce: {}", dsn.summary())).await?;
            tracing::info!(%id, changed, kind = verdict.bounce_kind(), "late bounce (DSN)");
        }
        Rcpt::Reports(addr) => {
            let is_arf = fields.iter().any(|(k, _)| k == "feedback-type");
            let ids = our_message_ids(&text);
            let mut matched = 0;
            if is_arf {
                for id in &ids {
                    matched += u64::from(record_complaint(pool, *id).await?);
                }
            }
            if !is_arf || matched == 0 {
                sqlx::query("insert into abuse_reports (id, rcpt, is_arf, raw) values ($1, $2, $3, $4)")
                    .bind(Uuid::now_v7())
                    .bind(&addr)
                    .bind(is_arf)
                    .bind(data)
                    .execute(pool)
                    .await?;
                tracing::warn!(rcpt = %addr, is_arf, "report kept for the abuse desk");
            }
        }
    }
    Ok(())
}

/// A spam complaint: the recipient never hears from this tenant again (any lane).
async fn record_complaint(pool: &PgPool, id: Uuid) -> anyhow::Result<bool> {
    let row: Option<(Uuid, String)> = sqlx::query_as("select tenant_id, rcpt from messages where id = $1").bind(id).fetch_optional(pool).await?;
    let Some((tenant_id, rcpt)) = row else { return Ok(false) };
    let mut tx = pool.begin().await?;
    let new = sqlx::query(
        "insert into suppressions (tenant_id, email, reason, scope) values ($1, $2, 'complaint', 'all')
         on conflict (coalesce(tenant_id, '00000000-0000-0000-0000-000000000000'::uuid), email)
         do update set reason = 'complaint', scope = 'all'",
    )
    .bind(tenant_id)
    .bind(rcpt.to_ascii_lowercase())
    .execute(&mut *tx)
    .await?;
    let seen: bool = sqlx::query_scalar("select exists (select 1 from events where message_id = $1 and type = 'complained')")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !seen {
        sqlx::query("insert into events (tenant_id, message_id, type) values ($1, $2, 'complained')")
            .bind(tenant_id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    tracing::info!(%id, %tenant_id, rows = new.rows_affected(), "spam complaint");
    Ok(true)
}

/// All `name: value` header-style lines in the message, continuation lines unfolded, names lowercased.
/// DSN and ARF report parts are header-style, so this finds their fields without walking MIME.
pub fn unfolded_fields(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':')
            && !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                out.push((k.to_ascii_lowercase(), v.trim().to_string()));
            }
    }
    out
}

/// The failure in a DSN, as a reply: status from `Status:`, text from `Diagnostic-Code:`.
pub fn parse_dsn(fields: &[(String, String)]) -> Option<Reply> {
    let get = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    let action = get("action")?.to_ascii_lowercase();
    let status = get("status")?.split_whitespace().next()?.to_string();
    let class: u16 = status.split('.').next()?.parse().ok()?;
    let code = match (action.as_str(), class) {
        ("failed", 5) => 550,
        ("failed", 4) | ("delayed", _) => 450,
        ("delivered" | "relayed" | "expanded", _) => 250,
        _ => return None,
    };
    let diag = get("diagnostic-code").map(|d| d.split_once(';').map_or(d, |(_, t)| t.trim())).unwrap_or("");
    Reply::parse(&[format!("{code} {status} {diag}")])
}

/// Message ids we generated (`<32 hex>@domain`, or our X-SMTPIQ-ID header) found anywhere in the report's included original.
pub fn our_message_ids(text: &str) -> Vec<Uuid> {
    let mut ids = Vec::new();
    for (k, v) in unfolded_fields(text) {
        if k != "message-id" && k != "x-smtpiq-id" {
            continue;
        }
        let local = v.trim_matches(['<', '>', ' ']).split('@').next().unwrap_or("");
        if local.len() == 32
            && let Ok(id) = Uuid::parse_str(local)
                && !ids.contains(&id) {
                    ids.push(id);
                }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    const DSN: &str = "From: MAILER-DAEMON@mx.example\r\nSubject: Undelivered\r\nContent-Type: multipart/report; report-type=delivery-status; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSorry.\r\n--b\r\nContent-Type: message/delivery-status\r\n\r\nReporting-MTA: dns; mx.example\r\n\r\nFinal-Recipient: rfc822; gone@example.com\r\nAction: failed\r\nStatus: 5.1.1\r\nDiagnostic-Code: smtp; 550 5.1.1 <gone@example.com>:\r\n Recipient address rejected: User unknown\r\n--b--\r\n";

    #[test]
    fn parses_dsn() {
        let r = parse_dsn(&unfolded_fields(DSN)).unwrap();
        assert_eq!(r.code, 550);
        assert_eq!(r.enhanced.as_deref(), Some("5.1.1"));
        assert!(r.text.contains("User unknown"), "folded diagnostic is unfolded: {}", r.text);
        assert_eq!(classify::classify(&r), Verdict::BadMailbox);
        let delayed = DSN.replace("Action: failed", "Action: delayed").replace("Status: 5.1.1", "Status: 4.4.7");
        assert_eq!(classify::classify(&parse_dsn(&unfolded_fields(&delayed)).unwrap()), Verdict::Retry);
        assert!(parse_dsn(&unfolded_fields("Subject: I'm on holiday\r\n\r\nBack Monday")).is_none());
    }

    #[test]
    fn finds_our_ids_in_arf() {
        let id = Uuid::now_v7();
        let arf = format!(
            "Message-ID: <report-1@yahoo.com>\r\nContent-Type: multipart/report; report-type=feedback-report\r\n\r\n\
             Feedback-Type: abuse\r\nUser-Agent: Yahoo!\r\n\r\nFrom: news@acme.com\r\nMessage-ID: <{}@acme.com>\r\n",
            id.simple()
        );
        assert_eq!(our_message_ids(&arf), vec![id]);
        assert!(unfolded_fields(&arf).iter().any(|(k, v)| k == "feedback-type" && v == "abuse"));
    }
}
