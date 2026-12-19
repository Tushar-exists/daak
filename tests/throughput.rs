//! Delivery throughput through the real worker loop against the fake MX. Opt-in:
//! `BENCH_SIZE=20000 cargo test --release --test throughput -- --ignored --nocapture`
//! Recipients are spread over 500 domains so per-site shaping doesn't hide engine speed.

mod common;

use std::time::{Duration, Instant};

use common::setup;
use serde_json::{Value, json};

#[tokio::test]
#[ignore]
async fn throughput() {
    // SAFETY: before setup() reads the environment; one test per binary.
    unsafe { std::env::set_var("MAX_IN_FLIGHT", "256") };
    let Some(h) = setup().await else { return };
    let n: usize = std::env::var("BENCH_SIZE").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000);
    let recipients: Vec<Value> = (0..n).map(|i| json!({ "to": format!("u{i}@d{}.test", i % 500), "vars": { "n": i } })).collect();
    let t = Instant::now();
    let (code, _) = h
        .call("POST", "/v1/broadcasts", Some(json!({ "from": "news@example.test", "subject": "Hi {{n}}", "html": "<p>Hello {{n}}</p>", "recipients": recipients })), None)
        .await;
    assert_eq!(code.as_u16(), 202);
    eprintln!("{n} recipients accepted in {:?}", t.elapsed());

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(h.worker.clone().run(stop_rx));
    let t = Instant::now();
    loop {
        let done: i64 = sqlx::query_scalar("select count(*) from messages where state = 'sent'").fetch_one(&h.pool).await.unwrap();
        if done as usize >= n {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(900), "only {done} of {n} sent");
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let took = t.elapsed();
    eprintln!("{n} delivered (rendered, DKIM-signed, SMTP) in {took:?}: {:.0} msg/s; {} SMTP connections",
        n as f64 / took.as_secs_f64(), h.sink.connections.load(std::sync::atomic::Ordering::SeqCst));
    let _ = stop_tx.send(true);
    let _ = worker.await;
    h.cleanup().await;
}
