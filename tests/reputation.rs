//! Protecting the shared IPs: blocklist listings take an IP out of rotation (Spamhaus) or flag it (others),
//! operators hear about changes, and test-mode bounces never trigger an automatic pause.

mod common;

use std::net::Ipv4Addr;

use common::setup;
use smtp_iq::governor::{Governor, Slot};
use smtp_iq::health;
use uuid::Uuid;

const IP1: &str = "192.0.2.1";
const IP2: &str = "192.0.2.2";

/// A fake DNSBL world: which (ip, zone) pairs answer what.
fn world(entries: &'static [(&'static str, &'static str, &'static str)]) -> impl Fn(String) -> std::future::Ready<anyhow::Result<Vec<Ipv4Addr>>> {
    move |name: String| {
        let hit = entries.iter().find(|(ip, zone, _)| {
            let v4: Ipv4Addr = ip.parse().unwrap();
            name == health::query_name(v4, zone)
        });
        std::future::ready(Ok(hit.map(|(_, _, code)| vec![code.parse().unwrap()]).unwrap_or_default()))
    }
}

async fn picks(gov: &Governor, cfg: &smtp_iq::Config) -> Vec<String> {
    let mut seen = Vec::new();
    for _ in 0..40 {
        if let Slot::Granted(e) = gov.reserve(cfg, "shared", "google", None).await.unwrap() {
            let ip = e.ip.unwrap().to_string();
            if !seen.contains(&ip) {
                seen.push(ip);
            }
        }
    }
    seen.sort();
    seen
}

#[tokio::test]
async fn blocklists_and_auto_pause() {
    // SAFETY: before setup() reads the environment; one test per binary.
    unsafe { std::env::set_var("SYSTEM_FROM", "Daak <no-reply@example.test>") };
    let Some(h) = setup().await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let cfg = h.worker.cfg.clone();
    smtp_iq::users::create_user(&h.pool, &cfg, "ops@daak.test", None, true).await.unwrap();
    sqlx::query("update users set password_hash = 'set' where email = 'ops@daak.test'").execute(&h.pool).await.unwrap();
    for ip in [IP1, IP2] {
        sqlx::query("insert into egress_ips (id, ip, ehlo_name, pool) values ($1, $2, 'mta.daak.test', 'shared')")
            .bind(Uuid::new_v4())
            .bind(ip)
            .execute(&h.pool)
            .await
            .unwrap();
    }
    sqlx::query("update ip_sites set daily_cap = 100000").execute(&h.pool).await.unwrap();
    let gov = Governor::new(h.pool.clone());
    assert_eq!(picks(&gov, &cfg).await, [IP1, IP2], "both IPs in rotation to start");

    let zones: Vec<String> = ["zen.spamhaus.org", "bl.spamcop.net"].map(String::from).to_vec();
    let state = |ip: &'static str| {
        let pool = h.pool.clone();
        async move {
            sqlx::query_as::<_, (Vec<String>, bool)>("select listed_on, blocked from egress_ips where ip = $1")
                .bind(ip)
                .fetch_one(&pool)
                .await
                .unwrap()
        }
    };

    // IP1 on Spamhaus (blocks), IP2 on SpamCop (flag only).
    let changed = health::check_blocklists_once(&h.pool, &cfg, &zones,
        world(&[(IP1, "zen.spamhaus.org", "127.0.0.2"), (IP2, "bl.spamcop.net", "127.0.0.2")])).await.unwrap();
    assert_eq!(changed, 2);
    assert_eq!(state(IP1).await, (vec!["zen.spamhaus.org".to_string()], true));
    assert_eq!(state(IP2).await, (vec!["bl.spamcop.net".to_string()], false));
    sqlx::query("update ip_sites set daily_cap = 100000").execute(&h.pool).await.unwrap();
    assert_eq!(picks(&gov, &cfg).await, [IP2], "the Spamhaus-listed IP is out of rotation");
    let mailed: i64 = sqlx::query_scalar("select count(*) from messages where rcpt = 'ops@daak.test' and subject = $1")
        .bind(format!("Daak IP {IP1} is blocklisted"))
        .fetch_one(&h.pool)
        .await
        .unwrap();
    assert_eq!(mailed, 1, "operators are told");

    // Spamhaus refuses the query (public resolver): nothing changes, nothing is mailed.
    let changed = health::check_blocklists_once(&h.pool, &cfg, &zones,
        world(&[(IP1, "zen.spamhaus.org", "127.255.255.254"), (IP2, "bl.spamcop.net", "127.0.0.2")])).await.unwrap();
    assert_eq!(changed, 0);
    assert!(state(IP1).await.1, "a refusal is not a delisting");

    // Both clear.
    let changed = health::check_blocklists_once(&h.pool, &cfg, &zones, world(&[])).await.unwrap();
    assert_eq!(changed, 2);
    assert_eq!(state(IP1).await, (vec![], false));
    assert_eq!(picks(&gov, &cfg).await, [IP1, IP2], "back in rotation once delisted");

    // ---------- Auto-pause ignores test-mode traffic ----------
    let bounces = |test: bool| {
        let pool = h.pool.clone();
        let tid = h.tenant_id;
        async move {
            for _ in 0..150 {
                sqlx::query("insert into events (tenant_id, message_id, type, bounce_kind, test) values ($1, $2, 'bounced', 'bad_mailbox', $3)")
                    .bind(tid)
                    .bind(Uuid::now_v7())
                    .bind(test)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
        }
    };
    bounces(true).await;
    assert!(health::auto_pause_once(&h.pool).await.unwrap().is_empty(), "simulated bounces never pause a real account");
    bounces(false).await;
    let paused = health::auto_pause_once(&h.pool).await.unwrap();
    assert_eq!(paused.len(), 1, "real hard bounces still do");

    h.cleanup().await;
}
