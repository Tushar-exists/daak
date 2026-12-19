//! The delivery loop: claim due messages fairly, sign once, get a slot from the governor,
//! deliver, record the outcome.
//!
//! Crash rule: a message whose 250 was recorded is never resent. A message that was in flight
//! when the process died keeps state 'sending'; once its lease expires it is claimed again and
//! the stored bytes are resent unchanged (at-least-once).

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;

use crate::classify::{self, Reply, Verdict};
use crate::governor::{Governor, Slot};
use crate::mail::{self, Draft};
use crate::mx::{self, Resolver, Route};
use crate::smtp::{self, Envelope, Outcome};
use crate::{Config, Lane, template};

const SESSION_DEADLINE: Duration = Duration::from_secs(15 * 60); // keep below LEASE_SECS
const MAILBOX_FULL_LIMIT: i64 = 3;
const POLICY_PAUSE: Duration = Duration::from_secs(60 * 60);

pub struct Worker {
    pub pool: PgPool,
    pub cfg: Arc<Config>,
    pub resolver: Arc<Resolver>,
    pub governor: Arc<Governor>,
    /// Open SMTP sessions kept for reuse.
    pub conns: Arc<smtp::ConnPool>,
    /// Recipient MTA-STS policies.
    pub sts: Arc<crate::mta_sts::Sts>,
}

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    tenant_id: Uuid,
    tenant_status: String,
    tenant_pool: String,
    lane: String,
    mail_from: String,
    rcpt: String,
    rcpt_domain: String,
    subject: String,
    text_body: Option<String>,
    html_body: Option<String>,
    vars: Option<Value>,
    reply_to: Option<Vec<String>>,
    header_to: Option<Vec<String>>,
    header_cc: Option<Vec<String>>,
    headers: Option<Value>,
    attachments: Option<Value>,
    track_opens: bool,
    track_clicks: bool,
    raw: Option<Vec<u8>>,
    source: Option<Vec<u8>>,
    attempts: i32,
    expires_at: chrono::DateTime<chrono::Utc>,
    egress_ip_id: Option<Uuid>,
    lease_token: Uuid,
    domain: String,
    dkim_selector: String,
    dkim_key_enc: Vec<u8>,
    return_path_host: String,
    tracking_host: Option<String>,
}

impl Worker {
    pub fn new(pool: PgPool, cfg: Arc<Config>) -> anyhow::Result<Worker> {
        Ok(Worker {
            governor: Arc::new(Governor::new(pool.clone())),
            resolver: Arc::new(Resolver::new()?),
            conns: Arc::default(),
            sts: Arc::default(),
            pool,
            cfg,
        })
    }

    /// Claims and delivers until `stop` turns true, then waits (up to 90 s) for sessions in flight.
    /// Anything still running after that is covered by its lease and resent after the restart.
    pub async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let reviewer = self.clone();
        tokio::spawn(async move {
            loop {
                if let Err(e) = reviewer.governor.review().await {
                    tracing::error!(error = %e, "warmup review failed");
                }
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        });

        let conns = self.conns.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                conns.reap();
            }
        });

        let sem = Arc::new(Semaphore::new(self.cfg.max_in_flight));
        let idle = |d: Duration, stop: &mut tokio::sync::watch::Receiver<bool>| {
            let mut stop = stop.clone();
            async move {
                tokio::select! {
                    _ = tokio::time::sleep(d) => {}
                    _ = stop.changed() => {}
                }
            }
        };
        while !*stop.borrow() {
            let free = sem.available_permits() as i64;
            let ids = if free == 0 { Ok(vec![]) } else { self.claim(free.min(200)).await };
            match ids {
                Ok(ids) if !ids.is_empty() => {
                    for (id, token) in ids {
                        let permit = sem.clone().acquire_owned().await.expect("semaphore open");
                        let w = self.clone();
                        tokio::spawn(async move {
                            if let Err(e) = w.process(id, token).await {
                                tracing::error!(%id, error = %format!("{e:#}"), "processing failed; lease will expire and retry");
                            }
                            drop(permit);
                        });
                    }
                }
                Ok(_) => idle(Duration::from_millis(250), &mut stop).await,
                Err(e) => {
                    tracing::error!(error = %e, "claim failed");
                    idle(Duration::from_secs(2), &mut stop).await;
                }
            }
        }
        let in_flight = self.cfg.max_in_flight - sem.available_permits();
        tracing::info!(in_flight, "worker stopping; finishing sessions in flight");
        let _ = tokio::time::timeout(Duration::from_secs(90), sem.acquire_many(self.cfg.max_in_flight as u32)).await;
    }

    /// Claims up to `limit` messages: expired leases from crashed runs first, then an equal share
    /// per active tenant (transactional before bulk inside each tenant), so one big broadcast
    /// never starves another tenant.
    // ponytail: equal shares; weighted shares per plan tier when billing exists.
    /// Returns (message id, lease token) pairs.
    pub async fn claim(&self, limit: i64) -> sqlx::Result<Vec<(Uuid, Uuid)>> {
        let mut ids: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "update messages set lease_until = now() + make_interval(secs => $2), lease_token = gen_random_uuid(),
                 attempts = attempts + 1, updated_at = now()
             where id in (select id from messages where state = 'sending' and lease_until < now()
                          limit $1 for update skip locked)
             returning id, lease_token",
        )
        .bind(limit)
        .bind(self.cfg.lease_secs as f64)
        .fetch_all(&self.pool)
        .await?;
        let left = limit - ids.len() as i64;
        if left <= 0 {
            return Ok(ids);
        }
        let tenants: i64 = sqlx::query_scalar("select count(*) from tenants where status = 'active'").fetch_one(&self.pool).await?;
        let share = (left + tenants.max(1) - 1) / tenants.max(1);
        ids.extend(
            sqlx::query_as::<_, (Uuid, Uuid)>(
                "update messages set state = 'sending', lease_until = now() + make_interval(secs => $3),
                     lease_token = gen_random_uuid(), attempts = attempts + 1, updated_at = now()
                 where id in (
                     select due.id from tenants t cross join lateral (
                         select m.id from messages m
                         where m.tenant_id = t.id and m.state in ('queued', 'deferred') and m.next_attempt_at <= now()
                         order by (m.lane = 'transactional') desc, m.next_attempt_at
                         limit $2
                         for update skip locked
                     ) due
                     where t.status = 'active'
                     limit $1)
                 returning id, lease_token",
            )
            .bind(left)
            .bind(share)
            .bind(self.cfg.lease_secs as f64)
            .fetch_all(&self.pool)
            .await?,
        );
        Ok(ids)
    }

    pub async fn process(&self, id: Uuid, token: Uuid) -> anyhow::Result<()> {
        let job: Option<Job> = sqlx::query_as(
            "select m.id, m.tenant_id, t.status as tenant_status, t.pool as tenant_pool, m.lane, m.mail_from, m.rcpt,
                    m.rcpt_domain, coalesce(m.subject, b.subject, '') as subject,
                    coalesce(m.text_body, b.text_body) as text_body, coalesce(m.html_body, b.html_body) as html_body,
                    m.vars, coalesce(m.reply_to, b.reply_to) as reply_to, m.header_to, m.header_cc,
                    coalesce(m.headers, b.headers) as headers, coalesce(m.attachments, b.attachments) as attachments,
                    coalesce(m.track_opens, b.track_opens, false) as track_opens,
                    coalesce(m.track_clicks, b.track_clicks, false) as track_clicks, m.raw, m.source, m.attempts, m.expires_at, m.egress_ip_id, m.lease_token,
                    d.name as domain, d.dkim_selector, d.dkim_key_enc, d.return_path_host,
                    case when d.tracking_verified_at is not null then d.tracking_host end as tracking_host
             from messages m
             join domains d on d.id = m.domain_id
             join tenants t on t.id = m.tenant_id
             left join broadcasts b on b.id = m.broadcast_id
             where m.id = $1 and m.state = 'sending' and m.lease_token = $2",
        )
        .bind(id)
        .bind(token)
        .fetch_optional(&self.pool)
        .await?;
        let Some(job) = job else {
            return Ok(()); // another worker took this message over after our lease expired
        };
        // Keep the lease alive however long the gate queue or a multi-host session takes.
        let _beat = Heartbeat::start(self.pool.clone(), job.id, job.lease_token, self.cfg.lease_secs);
        let lane = Lane::parse(&job.lane);

        if job.tenant_status != "active" {
            return self.wait(&job, chrono::Utc::now() + chrono::Duration::minutes(15), "tenant paused").await;
        }
        if let Some(reason) = suppressed(&self.pool, job.tenant_id, &job.rcpt, lane).await? {
            return self.finish(&job, "dropped", "dropped", None, Some(&format!("suppressed: {reason}"))).await;
        }

        let mut require_tls = false;
        let (hosts, site) = match self.cfg.mx_override {
            Some(addr) => (vec![(addr, "localhost".to_string())], mx::site_for(&job.rcpt_domain)),
            None => match self.resolver.route(&job.rcpt_domain).await {
                Ok(Route::Hosts { hosts, site }) => match self.sts.enforced(&self.resolver, &job.rcpt_domain).await {
                    Some(policy) => {
                        let allowed: Vec<_> = hosts.into_iter().filter(|(_, name)| policy.allows(name)).collect();
                        if allowed.is_empty() {
                            return self.retry(&job, lane, "MTA-STS: no MX host matches the recipient's enforce policy").await;
                        }
                        require_tls = true;
                        (allowed, site)
                    }
                    None => (hosts, site),
                },
                Ok(Route::NoMail(why)) => return self.bounce(&job, Verdict::BadMailbox, None, why).await,
                Err(e) => return self.retry(&job, lane, &format!("dns: {e:#}")).await,
            },
        };

        let ip_pool = if lane == Lane::Transactional { "transactional" } else { job.tenant_pool.as_str() };
        let egress = match self.governor.reserve(&self.cfg, ip_pool, &site, job.egress_ip_id).await? {
            Slot::Granted(e) => e,
            Slot::Wait(at, why) => return self.wait(&job, at, &why).await,
        };
        sqlx::query("update messages set site = $2, egress_ip_id = $3 where id = $1 and lease_token = $4")
            .bind(job.id)
            .bind(&site)
            .bind(egress.id)
            .bind(job.lease_token)
            .execute(&self.pool)
            .await?;

        let raw = self.signed_bytes(&job, lane).await?;
        let mail_from = mail::verp(&self.cfg, job.id, &job.return_path_host);
        let env = Envelope { ehlo: &egress.ehlo, source_ip: egress.ip, mail_from: &mail_from, rcpt: &job.rcpt, data: &raw, require_tls };

        let _conn = self.governor.connection(egress.id, &site).await;
        // The heartbeat may have found the lease gone while we waited: stand down if so.
        if !renew(&self.pool, job.id, job.lease_token, self.cfg.lease_secs).await? {
            tracing::warn!(id = %job.id, "lease lost before sending; leaving it to the new owner");
            return Ok(());
        }
        let mut last_failure = String::from("no hosts");
        for (addr, name) in &hosts {
            let outcome = tokio::time::timeout(SESSION_DEADLINE, smtp::deliver(&self.conns, *addr, name, &env))
                .await
                .unwrap_or_else(|_| Outcome::Failed(format!("{addr}: session deadline exceeded")));
            match outcome {
                Outcome::Failed(why) => last_failure = why, // try the next MX host
                Outcome::Replied { stage, reply, tls } => {
                    tracing::info!(id = %job.id, site, stage, tls, reply = %reply.summary(), "smtp reply");
                    if let Some(pause) = classify::throttle(&reply) {
                        self.governor.pause(egress.id, &site, pause, &reply.summary()).await?;
                    }
                    let verdict = classify::classify(&reply);
                    // Only blocks about the IP pause it; a tenant's content or domain problem fails just that message.
                    match (verdict, classify::block_scope(&reply)) {
                        (Verdict::PolicyBlock, classify::BlockScope::Ip) => {
                            self.governor.pause(egress.id, &site, POLICY_PAUSE, &reply.summary()).await?;
                        }
                        // The receiver says the sender's domain fails SPF/DKIM/DMARC: its DNS may have just broken.
                        // Re-check it on the next hourly pass instead of waiting a day; owners get mailed if so.
                        (Verdict::PolicyBlock, classify::BlockScope::Sender) => {
                            sqlx::query(
                                "update domains set last_checked_at = null
                                 where id = (select domain_id from messages where id = $1) and verified_at is not null",
                            )
                            .bind(job.id)
                            .execute(&self.pool)
                            .await?;
                        }
                        _ => {}
                    }
                    return self.apply(&job, lane, verdict, &reply).await;
                }
            }
        }
        self.retry(&job, lane, &last_failure).await
    }

    /// Sign once, store, then send. Retries and crash recovery reuse these exact bytes.
    async fn signed_bytes(&self, job: &Job, lane: Lane) -> anyhow::Result<Vec<u8>> {
        if let Some(raw) = &job.raw {
            return Ok(raw.clone());
        }
        let base = job.tracking_host.as_ref().map_or_else(|| self.cfg.public_base_url.clone(), |h| format!("https://{h}"));
        if let Some(source) = &job.source {
            let message = mail::prepare_submitted(&self.cfg, &base, job.id, job.tenant_id, lane, &job.domain, source);
            let key = self.cfg.decrypt(&job.dkim_key_enc)?;
            let raw = mail::sign_message(&self.cfg, message, &job.domain, &job.dkim_selector, &key)?;
            return self.store_raw(job, raw).await;
        }
        // {{unsubscribe_url}} in a body becomes this recipient's one-click unsubscribe link.
        let unsub = format!("{base}/u/{}", mail::unsubscribe_token(&self.cfg, job.id));
        let text_body = job.text_body.as_deref().map(|t| t.replace("{{unsubscribe_url}}", &unsub));
        let html_body = job.html_body.as_deref().map(|t| t.replace("{{unsubscribe_url}}", &unsub));
        let (subject, text, html) = match &job.vars {
            Some(vars) => (
                template::render_subject(&job.subject, vars),
                text_body.as_deref().map(|t| template::render(t, vars, false)),
                html_body.as_deref().map(|t| template::render(t, vars, true)),
            ),
            None => (job.subject.clone(), text_body, html_body),
        };
        let html = html.map(|h| crate::tracking::instrument(&self.cfg, &base, job.id, &h, job.track_opens, job.track_clicks));
        let key = self.cfg.decrypt(&job.dkim_key_enc)?;
        let raw = mail::render_and_sign(&self.cfg, &Draft {
            id: job.id,
            tenant_id: job.tenant_id,
            lane,
            from: &job.mail_from,
            rcpt: &job.rcpt,
            header_to: job.header_to.as_deref(),
            header_cc: job.header_cc.as_deref(),
            reply_to: job.reply_to.as_deref(),
            headers: job.headers.as_ref(),
            attachments: job.attachments.as_ref(),
            subject: &subject,
            link_base: &base,
            text: text.as_deref(),
            html: html.as_deref(),
            domain: &job.domain,
            dkim_selector: &job.dkim_selector,
            dkim_key_der: &key,
        })?;
        self.store_raw(job, raw).await
    }

    async fn store_raw(&self, job: &Job, raw: Vec<u8>) -> anyhow::Result<Vec<u8>> {
        sqlx::query("update messages set raw = $2 where id = $1 and state = 'sending' and lease_token = $3")
            .bind(job.id)
            .bind(&raw)
            .bind(job.lease_token)
            .execute(&self.pool)
            .await?;
        Ok(raw)
    }

    async fn apply(&self, job: &Job, lane: Lane, verdict: Verdict, reply: &Reply) -> anyhow::Result<()> {
        match verdict {
            Verdict::Delivered => self.finish(job, "sent", "sent", Some(reply), None).await,
            Verdict::Retry => self.retry(job, lane, &reply.summary()).await,
            v => self.bounce(job, v, Some(reply), &reply.summary()).await,
        }
    }

    /// No capacity (cap reached, pair paused, tenant paused): wait without spending an attempt or the expiry.
    async fn wait(&self, job: &Job, at: chrono::DateTime<chrono::Utc>, why: &str) -> anyhow::Result<()> {
        if at >= job.expires_at {
            return self.finish(job, "expired", "expired", None, Some(&format!("expired while waiting: {why}"))).await;
        }
        sqlx::query(
            "update messages set state = 'deferred', attempts = greatest(attempts - 1, 0), lease_until = null,
                 next_attempt_at = $2, last_reply = $3, updated_at = now()
             where id = $1 and state = 'sending' and lease_token = $4",
        )
        .bind(job.id)
        .bind(at)
        .bind(format!("waiting: {why}"))
        .bind(job.lease_token)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn retry(&self, job: &Job, lane: Lane, why: &str) -> anyhow::Result<()> {
        let delay = classify::backoff(lane, job.attempts.max(1) as u32);
        if chrono::Utc::now() + chrono::Duration::from_std(delay)? >= job.expires_at {
            return self.finish(job, "expired", "expired", None, Some(why)).await;
        }
        let moved = sqlx::query(
            "update messages set state = 'deferred', lease_until = null, last_reply = $2,
                 next_attempt_at = now() + make_interval(secs => $3), updated_at = now()
             where id = $1 and state = 'sending' and lease_token = $4",
        )
        .bind(job.id)
        .bind(why)
        .bind(delay.as_secs_f64())
        .bind(job.lease_token)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if moved == 1 {
            event(&self.pool, job, "deferred", None, None, Some(why)).await?;
        }
        Ok(())
    }

    async fn bounce(&self, job: &Job, verdict: Verdict, reply: Option<&Reply>, why: &str) -> anyhow::Result<()> {
        record_bounce(&self.pool, job.id, Some(job.lease_token), verdict, reply, why).await.map(|_| ())
    }

    async fn finish(&self, job: &Job, state: &str, event_type: &str, reply: Option<&Reply>, why: Option<&str>) -> anyhow::Result<()> {
        let detail = reply.map(Reply::summary).or(why.map(str::to_string));
        let done = sqlx::query(
            "update messages set state = $2, raw = null, source = null, attachments = null, lease_until = null, last_reply = $3, updated_at = now()
             where id = $1 and state = 'sending' and lease_token = $4",
        )
        .bind(job.id)
        .bind(state)
        .bind(&detail)
        .bind(job.lease_token)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if done == 1 {
            event(&self.pool, job, event_type, reply, None, detail.as_deref()).await?;
        }
        Ok(())
    }
}

async fn event(pool: &PgPool, job: &Job, kind: &str, reply: Option<&Reply>, bounce: Option<&str>, detail: Option<&str>) -> anyhow::Result<()> {
    sqlx::query(
        "insert into events (tenant_id, message_id, type, smtp_code, enhanced, bounce_kind, detail)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(job.tenant_id)
    .bind(job.id)
    .bind(kind)
    .bind(reply.map(|r| r.code as i32))
    .bind(reply.and_then(|r| r.enhanced.clone()))
    .bind(bounce)
    .bind(detail)
    .execute(pool)
    .await?;
    Ok(())
}

/// Extends our lease; false if another worker now owns the message.
async fn renew(pool: &PgPool, id: Uuid, token: Uuid, lease_secs: u64) -> sqlx::Result<bool> {
    let n = sqlx::query(
        "update messages set lease_until = now() + make_interval(secs => $3)
         where id = $1 and lease_token = $2 and state = 'sending'",
    )
    .bind(id)
    .bind(token)
    .bind(lease_secs as f64)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(n == 1)
}

/// Renews a lease every third of its length until dropped or the lease is lost.
struct Heartbeat(tokio::task::JoinHandle<()>);

impl Heartbeat {
    fn start(pool: PgPool, id: Uuid, token: Uuid, lease_secs: u64) -> Heartbeat {
        Heartbeat(tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs_f64(lease_secs as f64 / 3.0));
            tick.tick().await; // the claim just set a full lease
            loop {
                tick.tick().await;
                match renew(&pool, id, token, lease_secs).await {
                    Ok(true) => {}
                    Ok(false) => return,
                    Err(e) => tracing::warn!(%id, error = %e, "lease renewal failed; retrying"),
                }
            }
        }))
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Marks a message bounced, records the event and applies
/// suppression: bad mailboxes globally, mailbox-full after repeats, policy blocks never.
/// `lease`: Some(token) for a synchronous bounce by the worker holding the message;
/// None for a late DSN about mail already accepted (state 'sent').
/// Returns whether the message changed state.
pub async fn record_bounce(pool: &PgPool, id: Uuid, lease: Option<Uuid>, verdict: Verdict, reply: Option<&Reply>, why: &str) -> anyhow::Result<bool> {
    let mut tx = pool.begin().await?;
    let row: Option<(Uuid, String)> = sqlx::query_as(
        "update messages set state = 'bounced', raw = null, source = null, attachments = null, lease_until = null, last_reply = $3, updated_at = now()
         where id = $1 and case when $2::uuid is null then state = 'sent' else state = 'sending' and lease_token = $2 end
         returning tenant_id, rcpt",
    )
    .bind(id)
    .bind(lease)
    .bind(why)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((tenant_id, rcpt)) = row else { return Ok(false) };
    sqlx::query(
        "insert into events (tenant_id, message_id, type, smtp_code, enhanced, bounce_kind, detail)
         values ($1, $2, 'bounced', $3, $4, $5, $6)",
    )
    .bind(tenant_id)
    .bind(id)
    .bind(reply.map(|r| r.code as i32))
    .bind(reply.and_then(|r| r.enhanced.clone()))
    .bind(verdict.bounce_kind())
    .bind(why)
    .execute(&mut *tx)
    .await?;

    let suppress = match verdict {
        Verdict::BadMailbox => Some("hard_bounce"),
        Verdict::MailboxFull => {
            let repeats: i64 = sqlx::query_scalar(
                "select count(*) from events e join messages m on m.id = e.message_id
                 where m.rcpt = $1 and e.bounce_kind = 'mailbox_full' and e.at > now() - interval '30 days'",
            )
            .bind(&rcpt)
            .fetch_one(&mut *tx)
            .await?;
            (repeats >= MAILBOX_FULL_LIMIT).then_some("mailbox_full")
        }
        // Policy blocks are our reputation or authentication problem: the address is fine.
        _ => None,
    };
    if let Some(reason) = suppress {
        sqlx::query("insert into suppressions (tenant_id, email, reason, scope) values (null, $1, $2, 'all') on conflict do nothing")
            .bind(rcpt.to_ascii_lowercase())
            .bind(reason)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

/// Why `rcpt` must not receive mail from this tenant in this lane, if it mustn't.
/// Bad mailboxes are global; complaints and unsubscribes are per tenant; unsubscribes never block transactional.
pub async fn suppressed(pool: &PgPool, tenant_id: Uuid, rcpt: &str, lane: Lane) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar(
        "select reason from suppressions
         where email = $1 and (tenant_id is null or tenant_id = $2) and (scope = 'all' or $3)
         limit 1",
    )
    .bind(rcpt.to_ascii_lowercase())
    .bind(tenant_id)
    .bind(lane == Lane::Bulk)
    .fetch_optional(pool)
    .await
}
