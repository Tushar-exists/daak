//! Keeping the shared IPs clean, and seeing what the system is doing.
//!
//! - Auto-pause: a tenant whose last 24 h shows too many hard bounces or spam complaints is paused
//!   before it hurts the IPs everyone shares. The operator looks, then resumes (`tenant-set ... status active`).
//! - Blocklists: our sending IPs are checked against DNS blocklists hourly. A Spamhaus listing takes the IP out
//!   of rotation until it clears; other lists are flagged for the operator. Operators get an email either way.
//! - `/metrics`: Prometheus text for queue depth and age, outcomes, paused pairs and tenants, webhook backlog.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use sqlx::PgPool;
use uuid::Uuid;

use crate::Config;
use crate::api::AppState;

pub const MAX_HARD_BOUNCE_RATE: f64 = 0.05;
pub const MAX_COMPLAINT_RATE: f64 = 0.001;
const MIN_SENT_FOR_BOUNCES: i64 = 100;
const MIN_COMPLAINTS: i64 = 2;

/// Pure decision, unit-tested: the reason to pause, if any.
pub fn should_pause(sent: i64, hard: i64, complaints: i64) -> Option<String> {
    let attempted = sent + hard;
    if attempted >= MIN_SENT_FOR_BOUNCES && hard as f64 / attempted as f64 > MAX_HARD_BOUNCE_RATE {
        return Some(format!("hard bounces {hard} of {attempted} in 24 h (limit 5%)"));
    }
    if complaints >= MIN_COMPLAINTS && complaints as f64 / sent.max(1) as f64 > MAX_COMPLAINT_RATE {
        return Some(format!("spam complaints {complaints} of {sent} delivered in 24 h (limit 0.1%)"));
    }
    None
}

pub async fn auto_pause_once(pool: &PgPool) -> anyhow::Result<Vec<(Uuid, String)>> {
    let rows: Vec<(Uuid, i64, i64, i64)> = sqlx::query_as(
        "select e.tenant_id,
                count(*) filter (where e.type = 'sent'),
                count(*) filter (where e.type = 'bounced' and e.bounce_kind = 'bad_mailbox'),
                count(*) filter (where e.type = 'complained')
         from events e join tenants t on t.id = e.tenant_id
         where e.at > now() - interval '24 hours' and t.status = 'active' and not e.test
         group by e.tenant_id",
    )
    .fetch_all(pool)
    .await?;
    let mut paused = Vec::new();
    for (tenant_id, sent, hard, complaints) in rows {
        if let Some(reason) = should_pause(sent, hard, complaints) {
            sqlx::query("update tenants set status = 'paused', pause_reason = $2, paused_at = now() where id = $1 and status = 'active'")
                .bind(tenant_id)
                .bind(&reason)
                .execute(pool)
                .await?;
            tracing::warn!(%tenant_id, %reason, "tenant auto-paused to protect shared IPs");
            paused.push((tenant_id, reason));
        }
    }
    Ok(paused)
}

pub async fn auto_pause_loop(pool: PgPool, cfg: Arc<Config>) {
    loop {
        match auto_pause_once(&pool).await {
            Ok(paused) => {
                for (tenant_id, reason) in paused {
                    let text = format!(
                        "We paused sending on your Daak account automatically: {reason}.\n\nHigh bounce or complaint rates \
                         get shared sending IPs blocked by Gmail and Outlook, so we stop early to protect your mail and \
                         everyone else's. Queued messages wait; nothing is lost.\n\nTo resume: clean your list (remove \
                         addresses that never opted in or haven't engaged), then reply to this email."
                    );
                    crate::users::mail_owners(&pool, &cfg, tenant_id, "Sending is paused on your Daak account", &text).await;
                    crate::users::mail_operators(&pool, &cfg, "Daak auto-paused a tenant", &format!("Tenant {tenant_id}: {reason}")).await;
                }
            }
            Err(e) => tracing::error!(error = %e, "auto-pause check failed"),
        }
        tokio::time::sleep(Duration::from_secs(300)).await;
    }
}

// ---------- DNS blocklists for our sending IPs ----------

/// One blocklist's answer for one IP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    Clean,
    /// Listed, with the return codes (e.g. "127.0.0.2").
    Listed(String),
    /// The list refused to answer (Spamhaus returns 127.255.255.x to public resolvers and over-limit queries).
    Refused,
}

/// Pure: what a blocklist's A records mean.
pub fn interpret(answers: &[Ipv4Addr]) -> Listing {
    if answers.is_empty() {
        Listing::Clean
    } else if answers.iter().any(|a| a.octets()[..3] == [127, 255, 255]) {
        Listing::Refused
    } else {
        Listing::Listed(answers.iter().map(Ipv4Addr::to_string).collect::<Vec<_>>().join(", "))
    }
}

/// Lists whose listing stops an IP: Gmail and Microsoft act on Spamhaus. Others are flagged only.
pub fn blocks_sending(zone: &str) -> bool {
    zone.contains("spamhaus")
}

/// The DNSBL query name for an IPv4 address: octets reversed, then the zone.
pub fn query_name(ip: Ipv4Addr, zone: &str) -> String {
    let [a, b, c, d] = ip.octets();
    format!("{d}.{c}.{b}.{a}.{zone}")
}

/// Checks every active IPv4 egress IP against `zones` using `lookup` (DNS in production, a fake in tests).
/// Unknown answers (errors, refusals) keep the previous state. Returns how many IPs changed.
pub async fn check_blocklists_once<F, Fut>(pool: &PgPool, cfg: &Config, zones: &[String], lookup: F) -> anyhow::Result<usize>
where
    F: Fn(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<Ipv4Addr>>>,
{
    let ips: Vec<(Uuid, String, Vec<String>)> =
        sqlx::query_as("select id, ip, listed_on from egress_ips where active").fetch_all(pool).await?;
    let mut changed = 0;
    for (id, ip, before) in ips {
        let Ok(v4) = ip.parse::<Ipv4Addr>() else { continue };
        let mut listed = before.clone();
        for zone in zones {
            match lookup(query_name(v4, zone)).await.map(|a| interpret(&a)) {
                Ok(Listing::Listed(codes)) => {
                    if !listed.contains(zone) {
                        listed.push(zone.clone());
                        tracing::warn!(%ip, zone, codes, "sending IP is blocklisted");
                    }
                }
                Ok(Listing::Clean) => listed.retain(|z| z != zone),
                Ok(Listing::Refused) => tracing::warn!(%ip, zone, "blocklist refused the query; use a DQS zone or your own resolver"),
                Err(e) => tracing::warn!(%ip, zone, error = %format!("{e:#}"), "blocklist lookup failed; keeping the last result"),
            }
        }
        let blocked = listed.iter().any(|z| blocks_sending(z));
        sqlx::query("update egress_ips set listed_on = $2, blocked = $3, listed_checked_at = now() where id = $1")
            .bind(id)
            .bind(&listed)
            .bind(blocked)
            .execute(pool)
            .await?;
        let added: Vec<&String> = listed.iter().filter(|z| !before.contains(z)).collect();
        let cleared: Vec<&String> = before.iter().filter(|z| !listed.contains(z)).collect();
        if added.is_empty() && cleared.is_empty() {
            continue;
        }
        changed += 1;
        let mut text = String::new();
        for z in &added {
            let effect = if blocks_sending(z) { "Daak stopped sending from it until the listing clears" } else { "it keeps sending; watch bounces" };
            text.push_str(&format!("{ip} is now listed on {z}: {effect}.\n"));
        }
        for z in &cleared {
            text.push_str(&format!("{ip} is no longer listed on {z}.\n"));
        }
        text.push_str(&format!("\nIP status: {}/operator/ips", cfg.public_base_url));
        let subject = if added.is_empty() { format!("Daak IP {ip} delisted") } else { format!("Daak IP {ip} is blocklisted") };
        crate::users::mail_operators(pool, cfg, &subject, &text).await;
    }
    Ok(changed)
}

pub async fn blocklist_loop(pool: PgPool, cfg: Arc<Config>, resolver: Arc<crate::mx::Resolver>) {
    if cfg.dnsbl_zones.is_empty() {
        return;
    }
    loop {
        let lookup = |name: String| {
            let r = resolver.clone();
            async move { r.dnsbl(&name).await }
        };
        if let Err(e) = check_blocklists_once(&pool, &cfg, &cfg.dnsbl_zones, lookup).await {
            tracing::error!(error = %format!("{e:#}"), "blocklist check failed");
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

/// Prometheus text format. Requires `Authorization: Bearer <METRICS_TOKEN>`; disabled when unset.
pub async fn metrics(State(state): State<AppState>, headers: HeaderMap) -> Result<String, StatusCode> {
    let Some(token) = &state.cfg.metrics_token else { return Err(StatusCode::NOT_FOUND) };
    let given = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    if !given.is_some_and(|g| crate::constant_time_eq(g.as_bytes(), token.as_bytes())) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    render(&state.pool).await.map_err(|e| {
        tracing::error!(error = %e, "metrics query failed");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}

async fn render(pool: &PgPool) -> sqlx::Result<String> {
    let mut out = String::new();
    let mut gauge = |name: &str, help: &str, rows: Vec<(String, f64)>, label: &str| {
        out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} gauge\n"));
        for (l, v) in rows {
            if label.is_empty() {
                out.push_str(&format!("{name} {v}\n"));
            } else {
                out.push_str(&format!("{name}{{{label}=\"{}\"}} {v}\n", l.replace(['"', '\\', '\n'], "_")));
            }
        }
    };

    let queue: Vec<(String, i64)> = sqlx::query_as(
        "select state, count(*) from messages where state in ('queued', 'deferred', 'sending') group by state",
    )
    .fetch_all(pool)
    .await?;
    gauge("smtpiq_queue_messages", "Messages not yet final, by state.", queue.into_iter().map(|(s, n)| (s, n as f64)).collect(), "state");

    let oldest: Option<f64> = sqlx::query_scalar(
        "select extract(epoch from now() - min(next_attempt_at))::float8 from messages
         where state in ('queued', 'deferred') and next_attempt_at <= now()",
    )
    .fetch_one(pool)
    .await?;
    gauge("smtpiq_queue_oldest_due_seconds", "How late the most overdue message is.", vec![(String::new(), oldest.unwrap_or(0.0))], "");

    let outcomes: Vec<(String, i64)> =
        sqlx::query_as("select type, count(*) from events where at > now() - interval '5 minutes' group by type")
            .fetch_all(pool)
            .await?;
    gauge("smtpiq_events_5m", "Events in the last 5 minutes, by type.", outcomes.into_iter().map(|(t, n)| (t, n as f64)).collect(), "type");

    let by_site: Vec<(String, i64)> = sqlx::query_as(
        "select coalesce(m.site, 'unknown') || ':' || e.type, count(*) from events e join messages m on m.id = e.message_id
         where e.at > now() - interval '1 hour' and e.type in ('sent', 'deferred', 'bounced')
         group by 1",
    )
    .fetch_all(pool)
    .await?;
    gauge("smtpiq_site_outcomes_1h", "Delivery outcomes in the last hour, as site:type.", by_site.into_iter().map(|(k, n)| (k, n as f64)).collect(), "site_type");

    let paused_pairs: i64 = sqlx::query_scalar("select count(*) from ip_sites where paused_until > now()").fetch_one(pool).await?;
    gauge("smtpiq_ip_site_paused", "(IP, site) pairs currently paused by throttles or blocks.", vec![(String::new(), paused_pairs as f64)], "");

    let paused_tenants: i64 = sqlx::query_scalar("select count(*) from tenants where status = 'paused'").fetch_one(pool).await?;
    gauge("smtpiq_tenants_paused", "Paused tenants.", vec![(String::new(), paused_tenants as f64)], "");

    let hooks: i64 = sqlx::query_scalar("select count(*) from webhook_deliveries where status = 'pending'").fetch_one(pool).await?;
    gauge("smtpiq_webhook_backlog", "Webhook deliveries waiting to be sent.", vec![(String::new(), hooks as f64)], "");

    let abuse: i64 = sqlx::query_scalar("select count(*) from abuse_reports where handled_at is null").fetch_one(pool).await?;
    gauge("smtpiq_abuse_reports_open", "Abuse reports nobody has handled yet.", vec![(String::new(), abuse as f64)], "");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_thresholds() {
        assert!(should_pause(90, 9, 0).is_none(), "below the minimum volume");
        assert!(should_pause(940, 60, 0).is_some(), "6% hard bounces");
        assert!(should_pause(960, 40, 0).is_none(), "4% is fine");
        assert!(should_pause(1000, 0, 1).is_none(), "one complaint is not a pattern");
        assert_eq!(query_name("192.0.2.10".parse().unwrap(), "zen.spamhaus.org"), "10.2.0.192.zen.spamhaus.org");
        assert_eq!(interpret(&[]), Listing::Clean);
        assert_eq!(interpret(&["127.0.0.2".parse().unwrap()]), Listing::Listed("127.0.0.2".into()));
        assert_eq!(interpret(&["127.255.255.254".parse().unwrap()]), Listing::Refused, "public resolver refused");
        assert!(blocks_sending("zen.spamhaus.org") && blocks_sending("key.zen.dq.spamhaus.net") && !blocks_sending("bl.spamcop.net"));
        assert!(should_pause(1000, 0, 2).is_some(), "0.2% complaints");
        assert!(should_pause(5000, 0, 3).is_none(), "0.06% complaints");
    }
}
