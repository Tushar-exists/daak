//! Decides which IP sends to which site, how much, and how fast.
//!
//! - Daily caps per (IP, site), persisted, so warmup survives restarts. Overflow waits in the queue.
//! - Connection and rate limits per (IP, site), in memory, from the shaping table below.
//! - Throttle and policy replies pause the (IP, site) pair; the next attempt picks another IP.
//! - `review` advances or steps back each pair's cap from its own deferral and bounce numbers.
//!
//! With no rows in `egress_ips` (dev), mail goes out from the OS default address with no caps.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Config, mx};

pub const INITIAL_CAP_MAJOR: i32 = 50;
pub const INITIAL_CAP_OTHER: i32 = 200;
const STEP_UP: f64 = 1.5;
const MAX_DEFERRAL_RATE: f64 = 0.05;
const MAX_HARD_BOUNCE_RATE: f64 = 0.02;
const MIN_UTILISATION: f64 = 0.5;

/// (max concurrent connections, max new connections per minute) per (IP, site).
/// Starting points from KumoMTA's community shaping defaults; tune with our own data.
fn shaping(site: &str) -> (usize, u32) {
    match site {
        "google" | "microsoft" => (5, 120),
        "yahoo" => (5, 60),
        _ => (10, 300),
    }
}

#[derive(Debug, Clone)]
pub struct Egress {
    pub id: Option<Uuid>,
    pub ip: Option<IpAddr>,
    pub ehlo: String,
}

pub enum Slot {
    Granted(Egress),
    /// No capacity now; try again at this time.
    Wait(DateTime<Utc>, String),
}

struct Gate {
    conns: Arc<Semaphore>,
    next_start: tokio::sync::Mutex<Instant>,
    interval: Duration,
}

/// (egress IP, site): None is dev mode's default route.
type GateKey = (Option<Uuid>, String);
/// ip_id, site, daily_cap, gate_failures, paused_until
type DueRow = (Uuid, String, i32, i32, Option<DateTime<Utc>>);

pub struct Governor {
    pool: PgPool,
    gates: Mutex<HashMap<GateKey, Arc<Gate>>>,
}

#[derive(sqlx::FromRow)]
struct Ip {
    id: Uuid,
    ip: String,
    ehlo_name: String,
    weight: i32,
}

impl Governor {
    pub fn new(pool: PgPool) -> Governor {
        Governor { pool, gates: Mutex::default() }
    }

    /// Reserves one message of daily volume on an IP from `pool_name` for `site`.
    /// `sticky` is tried first so retries keep their IP (greylisting needs that).
    pub async fn reserve(&self, cfg: &Config, pool_name: &str, site: &str, sticky: Option<Uuid>) -> anyhow::Result<Slot> {
        let mut ips: Vec<Ip> = sqlx::query_as("select id, ip, ehlo_name, weight from egress_ips where pool = $1 and active and not blocked")
            .bind(pool_name)
            .fetch_all(&self.pool)
            .await?;
        if ips.is_empty() {
            let any: bool = sqlx::query_scalar("select exists (select 1 from egress_ips where active)").fetch_one(&self.pool).await?;
            if !any {
                return Ok(Slot::Granted(Egress { id: None, ip: cfg.egress_ip, ehlo: cfg.ehlo_name.clone() }));
            }
            tracing::warn!(pool = pool_name, "no active IPs in pool; mail waits");
            return Ok(Slot::Wait(Utc::now() + chrono::Duration::minutes(15), format!("no IPs in pool {pool_name}")));
        }

        // Weighted random order (Efraimidis-Spirakis), sticky IP first.
        let mut keyed: Vec<(f64, Ip)> = ips
            .drain(..)
            .map(|ip| {
                let key = if Some(ip.id) == sticky { f64::MAX } else { unit_random().powf(1.0 / ip.weight as f64) };
                (key, ip)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.total_cmp(&a.0));

        let initial = if mx::is_major(site) { INITIAL_CAP_MAJOR } else { INITIAL_CAP_OTHER };
        for (_, ip) in &keyed {
            sqlx::query("insert into ip_sites (ip_id, site, daily_cap) values ($1, $2, $3) on conflict do nothing")
                .bind(ip.id)
                .bind(site)
                .bind(initial)
                .execute(&self.pool)
                .await?;
            let got = sqlx::query(
                "update ip_sites
                 set sent_today = case when day = current_date then sent_today else 0 end + 1, day = current_date
                 where ip_id = $1 and site = $2
                   and (paused_until is null or paused_until <= now())
                   and case when day = current_date then sent_today else 0 end < daily_cap",
            )
            .bind(ip.id)
            .bind(site)
            .execute(&self.pool)
            .await?
            .rows_affected();
            if got == 1 {
                return Ok(Slot::Granted(Egress { id: Some(ip.id), ip: Some(ip.ip.parse()?), ehlo: ip.ehlo_name.clone() }));
            }
        }

        let ids: Vec<Uuid> = keyed.iter().map(|(_, ip)| ip.id).collect();
        let paused: Option<DateTime<Utc>> = sqlx::query_scalar(
            "select min(paused_until) from ip_sites where ip_id = any($1) and site = $2 and paused_until > now()",
        )
        .bind(&ids)
        .bind(site)
        .fetch_one(&self.pool)
        .await?;
        let tomorrow = (Utc::now().date_naive() + chrono::Days::new(1)).and_hms_opt(0, 0, 0).expect("midnight").and_utc();
        Ok(match paused {
            Some(t) if t < tomorrow => Slot::Wait(t, format!("{site} paused on every {pool_name} IP")),
            _ => Slot::Wait(tomorrow + chrono::Duration::seconds((unit_random() * 3600.0) as i64), format!("daily cap reached for {site}")),
        })
    }

    /// Waits for a connection slot on (IP, site): concurrency first, then the start rate.
    pub async fn connection(&self, egress: Option<Uuid>, site: &str) -> OwnedSemaphorePermit {
        let gate = {
            let mut gates = self.gates.lock().expect("gates lock");
            gates
                .entry((egress, site.to_string()))
                .or_insert_with(|| {
                    let (conns, per_min) = shaping(site);
                    Arc::new(Gate {
                        conns: Arc::new(Semaphore::new(conns)),
                        next_start: tokio::sync::Mutex::new(Instant::now()),
                        interval: Duration::from_secs(60) / per_min,
                    })
                })
                .clone()
        };
        let permit = gate.conns.clone().acquire_owned().await.expect("gate open");
        let start = {
            let mut next = gate.next_start.lock().await;
            let start = (*next).max(Instant::now());
            *next = start + gate.interval;
            start
        };
        tokio::time::sleep_until(start).await;
        permit
    }

    pub async fn pause(&self, egress: Option<Uuid>, site: &str, for_: Duration, reason: &str) -> anyhow::Result<()> {
        let Some(ip_id) = egress else { return Ok(()) };
        tracing::warn!(%ip_id, site, minutes = for_.as_secs() / 60, reason, "pausing IP for site");
        sqlx::query(
            "update ip_sites set paused_until = greatest(coalesce(paused_until, now()), now() + make_interval(secs => $3)),
                 pause_reason = $4
             where ip_id = $1 and site = $2",
        )
        .bind(ip_id)
        .bind(site)
        .bind(for_.as_secs_f64())
        .bind(reason)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Warmup gates, once per (IP, site) per day. Pass -> cap x1.5. Fail -> hold; two fails in a row -> halve.
    /// Gates use our own numbers (deferrals, hard bounces, pauses) because those exist at any volume.
    // ponytail: seed placement and Postmaster spam rate aren't wired in; the operator pauses by hand on those.
    pub async fn review(&self) -> anyhow::Result<u64> {
        let due: Vec<DueRow> = sqlx::query_as(
            "select ip_id, site, daily_cap, gate_failures, paused_until from ip_sites where reviewed_at <= now() - interval '24 hours'",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut changed = 0;
        for (ip_id, site, cap, failures, paused_until) in due {
            let (attempts, sent, deferred, hard): (i64, i64, i64, i64) = sqlx::query_as(
                "select count(*),
                        count(*) filter (where e.type = 'sent'),
                        count(*) filter (where e.type = 'deferred'),
                        count(*) filter (where e.type = 'bounced' and e.bounce_kind = 'bad_mailbox')
                 from events e join messages m on m.id = e.message_id
                 where m.egress_ip_id = $1 and m.site = $2 and e.at > now() - interval '24 hours'
                   and e.type in ('sent', 'deferred', 'bounced')",
            )
            .bind(ip_id)
            .bind(&site)
            .fetch_one(&self.pool)
            .await?;
            let paused_recently = paused_until.is_some_and(|t| t > Utc::now() - chrono::Duration::hours(24));
            let decision = gate(cap, attempts, sent, deferred, hard, paused_recently);
            let (new_cap, new_failures) = match decision {
                Review::Advance => (((cap as f64) * STEP_UP).ceil() as i32, 0),
                Review::Hold => (cap, 0),
                Review::Fail if failures + 1 >= 2 => ((cap / 2).max(INITIAL_CAP_MAJOR / 2), 0),
                Review::Fail => (cap, failures + 1),
            };
            tracing::info!(%ip_id, site, cap, new_cap, ?decision, attempts, deferred, hard, "warmup review");
            sqlx::query("update ip_sites set daily_cap = $3, gate_failures = $4, reviewed_at = now() where ip_id = $1 and site = $2")
                .bind(ip_id)
                .bind(&site)
                .bind(new_cap)
                .bind(new_failures)
                .execute(&self.pool)
                .await?;
            changed += 1;
        }
        Ok(changed)
    }
}

#[derive(Debug, PartialEq)]
enum Review {
    Advance,
    /// Not enough traffic to judge, and nothing bad: keep the cap.
    Hold,
    Fail,
}

fn gate(cap: i32, attempts: i64, sent: i64, deferred: i64, hard: i64, paused: bool) -> Review {
    let rate = |n: i64| if attempts == 0 { 0.0 } else { n as f64 / attempts as f64 };
    if paused || rate(deferred) > MAX_DEFERRAL_RATE || rate(hard) > MAX_HARD_BOUNCE_RATE {
        Review::Fail
    } else if (sent as f64) >= MIN_UTILISATION * cap as f64 {
        Review::Advance
    } else {
        Review::Hold
    }
}

fn unit_random() -> f64 {
    let n = u64::from_le_bytes(Uuid::new_v4().as_bytes()[..8].try_into().expect("8 bytes"));
    (n >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warmup_gates() {
        assert_eq!(gate(50, 40, 40, 0, 0, false), Review::Advance);
        assert_eq!(gate(50, 10, 10, 0, 0, false), Review::Hold, "too little volume to advance");
        assert_eq!(gate(50, 40, 36, 4, 0, false), Review::Fail, "10% deferrals");
        assert_eq!(gate(50, 40, 39, 0, 1, false), Review::Fail, "2.5% hard bounces");
        assert_eq!(gate(50, 40, 40, 0, 0, true), Review::Fail, "paused by a throttle or block");
        assert_eq!(gate(50, 0, 0, 0, 0, false), Review::Hold, "no data is neutral");
    }
}
