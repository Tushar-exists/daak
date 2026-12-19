//! Data retention, run hourly: message bodies go soon after a message is final (BODY_RETENTION_DAYS,
//! default 7); logs (messages, events, broadcasts) after LOG_RETENTION_DAYS (default 365).
//! Deletes run in small batches walking primary keys (message ids are UUIDv7, so id order is time order).

use std::time::Duration;

use sqlx::PgPool;
use uuid::{NoContext, Timestamp, Uuid};

use crate::Config;

const BATCH: i64 = 5000;

/// The smallest UUIDv7 for an instant `days` ago: ids below it were created earlier.
fn id_boundary(days: u32) -> Uuid {
    let secs = (chrono::Utc::now() - chrono::Duration::days(days as i64)).timestamp().max(0) as u64;
    let v = Uuid::new_v7(Timestamp::from_unix(NoContext, secs, 0));
    let mut b = *v.as_bytes();
    b[6] &= 0xf0; // keep version nibble 7, zero everything after the timestamp
    b[7..].fill(0);
    b[8] = 0x80;
    Uuid::from_bytes(b)
}

#[derive(Debug, Default, PartialEq)]
pub struct Purged {
    pub bodies: u64,
    pub messages: u64,
    pub events: u64,
    pub other: u64,
}

pub async fn purge_once(pool: &PgPool, cfg: &Config) -> anyhow::Result<Purged> {
    let mut p = Purged::default();
    let body_cut = id_boundary(cfg.body_retention_days);
    let log_cut = id_boundary(cfg.log_retention_days);

    // Bodies of final messages, from where the last run stopped.
    let start: Uuid = sqlx::query_scalar::<_, String>("select value from maintenance where key = 'bodies_cleared_to'")
        .fetch_optional(pool)
        .await?
        .and_then(|v| v.parse().ok())
        .unwrap_or(Uuid::nil());
    let mut from = start;
    loop {
        // (id, final, held). Held messages (waiting for review) keep their vars and don't stop the scan.
        let rows: Vec<(Uuid, bool, bool)> = sqlx::query_as(
            "select id, state in ('sent', 'bounced', 'dropped', 'expired', 'cancelled'), state = 'held' from messages
             where id > $1 and id < $2 order by id limit $3",
        )
        .bind(from)
        .bind(body_cut)
        .bind(BATCH)
        .fetch_all(pool)
        .await?;
        let Some(last) = rows.last().map(|r| r.0) else { break };
        // ponytail: the watermark stops at the first message still scheduled or retrying (at most ~33 days old),
        // so bodies after it wait; fine until scheduled sends are common, then track open ids separately.
        let open_at = rows.iter().position(|r| !r.1 && !r.2);
        let done: Vec<Uuid> = rows.iter().take(open_at.unwrap_or(rows.len())).filter(|r| r.1).map(|r| r.0).collect();
        p.bodies += sqlx::query(
            "update messages set text_body = null, html_body = null, vars = null, attachments = null, headers = null,
                 source = null, raw = null
             where id = any($1) and (text_body is not null or html_body is not null or vars is not null
                 or attachments is not null or headers is not null or source is not null)",
        )
        .bind(&done)
        .execute(pool)
        .await?
        .rows_affected();
        match open_at {
            Some(0) => break,
            Some(i) => {
                from = rows[i - 1].0;
                break;
            }
            None => from = last,
        }
        if (rows.len() as i64) < BATCH {
            break;
        }
    }
    if from != start {
        sqlx::query(
            "insert into maintenance (key, value) values ('bodies_cleared_to', $1)
             on conflict (key) do update set value = excluded.value",
        )
        .bind(from.to_string())
        .execute(pool)
        .await?;
    }
    p.other += sqlx::query(
        "update broadcasts b set text_body = null, html_body = null, attachments = null, headers = null
         where created_at < now() - make_interval(days => $1) and (text_body is not null or html_body is not null)
           and not exists (select 1 from messages m where m.broadcast_id = b.id and m.state not in ('sent', 'bounced', 'dropped', 'expired', 'cancelled'))",
    )
    .bind(cfg.body_retention_days as i32)
    .execute(pool)
    .await?
    .rows_affected();

    // Logs: events (and their webhook deliveries) and final messages older than the log window.
    loop {
        let ids: Vec<i64> = sqlx::query_scalar(
            "select id from events where id in (select id from events order by id limit $1)
               and at < now() - make_interval(days => $2)",
        )
        .bind(BATCH)
        .bind(cfg.log_retention_days as i32)
        .fetch_all(pool)
        .await?;
        if ids.is_empty() {
            break;
        }
        sqlx::query("delete from webhook_deliveries where event_id = any($1)").bind(&ids).execute(pool).await?;
        p.events += sqlx::query("delete from events where id = any($1)").bind(&ids).execute(pool).await?.rows_affected();
        if (ids.len() as i64) < BATCH {
            break;
        }
    }
    loop {
        let n = sqlx::query(
            "delete from messages where id in (
                 select id from messages where id < $1 and state in ('sent', 'bounced', 'dropped', 'expired', 'cancelled')
                 order by id limit $2)",
        )
        .bind(log_cut)
        .bind(BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        p.messages += n;
        if (n as i64) < BATCH {
            break;
        }
    }
    let days = cfg.log_retention_days as i32;
    for sql in [
        "delete from broadcasts b where created_at < now() - make_interval(days => $1)
           and not exists (select 1 from messages m where m.broadcast_id = b.id)",
        "delete from tenant_usage where day < current_date - $1",
        "delete from abuse_reports where handled_at < now() - make_interval(days => $1)",
    ] {
        p.other += sqlx::query(sql).bind(days).execute(pool).await?.rows_affected();
    }
    loop {
        let n = sqlx::query(
            "delete from webhook_deliveries where id in (
                 select id from webhook_deliveries where status <> 'pending' and created_at < now() - interval '30 days'
                 order by id limit $1)",
        )
        .bind(BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        p.other += n;
        if (n as i64) < BATCH {
            break;
        }
    }
    p.other += sqlx::query("delete from sessions where expires_at < now()").execute(pool).await?.rows_affected();
    p.other += sqlx::query("delete from user_tokens where expires_at < now() - interval '1 day'").execute(pool).await?.rows_affected();
    p.other += sqlx::query("delete from oauth_codes where expires_at < now()").execute(pool).await?.rows_affected();
    p.other += purge_closed_accounts(pool).await?;
    Ok(p)
}

/// Accounts closed by their owner more than 30 days ago are deleted outright, children first.
// ponytail: one transaction per account; a closed account with tens of millions of rows would want batching.
async fn purge_closed_accounts(pool: &PgPool) -> anyhow::Result<u64> {
    let due: Vec<Uuid> = sqlx::query_scalar("select id from tenants where status = 'closed' and closed_at < now() - interval '30 days'")
        .fetch_all(pool)
        .await?;
    let mut n = 0;
    for tid in due {
        let mut tx = pool.begin().await?;
        for sql in [
            "delete from webhook_deliveries where event_id in (select id from events where tenant_id = $1)",
            "delete from webhooks where tenant_id = $1",
            "delete from events where tenant_id = $1",
            "delete from messages where tenant_id = $1",
            "delete from broadcasts where tenant_id = $1",
            "delete from templates where tenant_id = $1",
            "delete from suppressions where tenant_id = $1",
            "delete from api_keys where tenant_id = $1",
            "delete from domains where tenant_id = $1",
            "delete from tenant_usage where tenant_id = $1",
            "delete from billing_events where tenant_id = $1",
            "delete from users where tenant_id = $1",
            "delete from tenants where id = $1",
        ] {
            n += sqlx::query(sql).bind(tid).execute(&mut *tx).await?.rows_affected();
        }
        tx.commit().await?;
        tracing::info!(tenant = %tid, "closed account purged");
    }
    Ok(n)
}

pub async fn retention_loop(pool: PgPool, cfg: std::sync::Arc<Config>) {
    loop {
        match purge_once(&pool, &cfg).await {
            Ok(p) if p != Purged::default() => tracing::info!(?p, "retention purge"),
            Ok(_) => {}
            Err(e) => tracing::error!(error = %format!("{e:#}"), "retention purge failed"),
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_orders_with_v7() {
        let cut = id_boundary(1);
        let older = Uuid::new_v7(Timestamp::from_unix(NoContext, (chrono::Utc::now() - chrono::Duration::days(2)).timestamp() as u64, 0));
        assert!(older < cut);
        assert!(Uuid::now_v7() > cut);
        assert_eq!(cut.get_version_num(), 7);
    }
}
