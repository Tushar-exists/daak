//! Retention: bodies of final messages cleared after BODY_RETENTION_DAYS, logs deleted after LOG_RETENTION_DAYS,
//! open and held messages untouched.

mod common;

use common::setup;
use smtp_iq::retention::purge_once;
use uuid::{NoContext, Timestamp, Uuid};

fn id_days_ago(days: i64) -> Uuid {
    Uuid::new_v7(Timestamp::from_unix(NoContext, (chrono::Utc::now() - chrono::Duration::days(days)).timestamp() as u64, 0))
}

#[tokio::test]
async fn retention() {
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let domain_id: Uuid = sqlx::query_scalar("select id from domains limit 1").fetch_one(&h.pool).await.unwrap();
    let insert = |id: Uuid, state: &'static str, days: i64| {
        let pool = h.pool.clone();
        let tenant = h.tenant_id;
        async move {
            sqlx::query(
                "insert into messages (id, tenant_id, domain_id, lane, mail_from, rcpt, rcpt_domain, subject, text_body, vars, state,
                     expires_at, created_at, updated_at)
                 values ($1, $2, $3, 'bulk', 'a@example.test', 'r@x.test', 'x.test', 'S', 'body', '{\"k\": 1}', $4,
                     now() + interval '1 day', now() - make_interval(days => $5), now() - make_interval(days => $5))",
            )
            .bind(id)
            .bind(tenant)
            .bind(domain_id)
            .bind(state)
            .bind(days as i32)
            .execute(&pool)
            .await
            .unwrap();
            sqlx::query("insert into events (tenant_id, message_id, type, at) values ($1, $2, $3, now() - make_interval(days => $4))")
                .bind(tenant)
                .bind(id)
                .bind(state)
                .bind(days as i32)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    let ancient = id_days_ago(400);
    let old_sent = id_days_ago(10);
    let old_held = id_days_ago(9);
    let old_sent_after_held = id_days_ago(8);
    let fresh = id_days_ago(1);
    insert(ancient, "sent", 400).await;
    insert(old_sent, "sent", 10).await;
    insert(old_held, "held", 9).await;
    insert(old_sent_after_held, "bounced", 8).await;
    insert(fresh, "sent", 1).await;

    let p = purge_once(&h.pool, &h.worker.cfg).await.unwrap();
    assert_eq!((p.messages, p.events), (1, 1), "{p:?}");
    let body = |id: Uuid| {
        let pool = h.pool.clone();
        async move { sqlx::query_scalar::<_, Option<String>>("select text_body from messages where id = $1").bind(id).fetch_one(&pool).await.unwrap() }
    };
    assert_eq!(body(old_sent).await, None, "final and older than 7 days: cleared");
    assert_eq!(body(old_held).await.as_deref(), Some("body"), "held for review: kept");
    assert_eq!(body(old_sent_after_held).await, None, "held messages don't stop the scan");
    assert_eq!(body(fresh).await.as_deref(), Some("body"), "recent: kept");
    let gone: i64 = sqlx::query_scalar("select count(*) from messages where id = $1").bind(ancient).fetch_one(&h.pool).await.unwrap();
    assert_eq!(gone, 0);
    let again = purge_once(&h.pool, &h.worker.cfg).await.unwrap();
    assert_eq!((again.bodies, again.messages, again.events), (0, 0, 0), "idempotent");
    h.cleanup().await;
}
