//! Shared harness: a throwaway database, the fake MX, the API router and a worker driven by hand.
//! Needs TEST_DATABASE_URL (a role allowed to CREATE DATABASE); tests skip when it is unset.
#![allow(dead_code)]

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use smtp_iq::sink::{Script, Sink};
use smtp_iq::{Config, admin, api, worker::Worker};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

pub struct H {
    pub tenant_id: Uuid,
    pub admin: Option<(PgPool, String)>,
    pub pool: PgPool,
    pub app: Router,
    pub sink: Sink,
    pub worker: Arc<Worker>,
    pub key: String,
}

impl H {
    pub async fn call(&self, method: &str, uri: &str, body: Option<Value>, idem: Option<&str>) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(uri).header("authorization", format!("Bearer {}", self.key));
        if let Some(k) = idem {
            req = req.header("idempotency-key", k);
        }
        let body = body.map(|b| Body::from(b.to_string())).unwrap_or_else(Body::empty);
        let resp = self.app.clone().oneshot(req.header("content-type", "application/json").body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    pub async fn send(&self, to: &str, lane: &str) -> (StatusCode, Value) {
        let body = json!({ "from": "news@example.test", "to": to, "subject": "Hello", "text": "Hi there\n.dot line", "lane": lane });
        self.call("POST", "/v1/messages", Some(body), None).await
    }

    /// Runs the worker until nothing is due.
    pub async fn drain(&self) {
        loop {
            let ids = self.worker.claim(100).await.unwrap();
            if ids.is_empty() {
                return;
            }
            for (id, token) in ids {
                self.worker.process(id, token).await.unwrap();
            }
        }
    }

    pub async fn state(&self, id: &str) -> String {
        sqlx::query_scalar("select state from messages where id = $1::uuid").bind(id).fetch_one(&self.pool).await.unwrap()
    }

    pub fn script(&self, rcpt: &str, data_end: &str) {
        *self.sink.script.lock().unwrap() = Script { rcpt: rcpt.into(), data_end: data_end.into(), ..Script::default() };
    }

    pub fn received(&self) -> usize {
        self.sink.received.lock().unwrap().len()
    }
}

pub async fn setup() -> Option<H> {
    let admin_url = std::env::var("TEST_DATABASE_URL").ok()?;
    let db = format!("smtpiq_t_{}", Uuid::new_v4().simple());
    let admin_pool = PgPool::connect(&admin_url).await.unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("create database {db}"))).execute(&admin_pool).await.unwrap();
    let db_url = format!("{}/{db}", admin_url.rsplit_once('/').unwrap().0);

    let sink = Sink::start("127.0.0.1:0", None).await.unwrap();
    let secret = || format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    // SAFETY: set before any other thread reads the environment; this is the only test in the binary.
    unsafe {
        std::env::set_var("DATABASE_URL", &db_url);
        std::env::set_var("MASTER_KEY", secret());
        std::env::set_var("SIGNING_SECRET", secret());
        std::env::set_var("EHLO_NAME", "mta1.smtpiq.test");
        std::env::set_var("PUBLIC_BASE_URL", "https://smtpiq.test");
        std::env::set_var("MX_OVERRIDE", sink.addr.to_string());
        std::env::set_var("ALLOW_INSECURE_WEBHOOKS", "yes");
        std::env::set_var("METRICS_TOKEN", "test-metrics-token");
        std::env::set_var("API_RATE_LIMIT", "0");
        for k in ["OPERATOR_DKIM_DOMAIN", "OPERATOR_DKIM_SELECTOR", "OPERATOR_DKIM_KEY_FILE", "EGRESS_IP"] {
            std::env::remove_var(k);
        }
    }
    let cfg = Arc::new(Config::from_env().unwrap());
    let pool = PgPool::connect(&db_url).await.unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    let (tenant_id, key) = admin::create_tenant(&pool, "acme", true).await.unwrap();
    admin::set_tenant(&pool, tenant_id, "quota", "1000000").await.unwrap();
    admin::add_domain(&cfg, &pool, tenant_id, "example.test").await.unwrap();

    let worker = Arc::new(Worker::new(pool.clone(), cfg.clone()).unwrap());
    let app = api::router(api::AppState { pool: pool.clone(), cfg, resolver: worker.resolver.clone() });
    Some(H { tenant_id, admin: Some((admin_pool, db)), pool, app, sink, worker, key })
}


impl H {
    /// A second tenant on the same database, sharing the sink and worker.
    pub async fn other_tenant(&self, name: &str, domain: &str) -> H {
        let (tenant_id, key) = admin::create_tenant(&self.pool, name, true).await.unwrap();
        admin::set_tenant(&self.pool, tenant_id, "quota", "1000000").await.unwrap();
        admin::add_domain(&self.worker.cfg, &self.pool, tenant_id, domain).await.unwrap();
        H { tenant_id, key, admin: None, ..clone_h(self) }
    }

    pub async fn cleanup(self) {
        if let Some((admin_pool, db)) = self.admin.clone() {
            self.pool.close().await;
            sqlx::query(sqlx::AssertSqlSafe(format!("drop database {db} with (force)"))).execute(&admin_pool).await.unwrap();
        }
    }
}

pub fn clone_h(h: &H) -> H {
    H { tenant_id: h.tenant_id, admin: None, pool: h.pool.clone(), app: h.app.clone(), sink: h.sink.clone(), worker: h.worker.clone(), key: h.key.clone() }
}

/// Verifies every DKIM signature on `raw` against the public keys in `keys` ((selector._domainkey.domain, p=)).
/// No network: the TXT answers come from a cache.
pub async fn dkim_pass(raw: &[u8], keys: &[(String, String)]) -> bool {
    use mail_auth::dns::TxtRecordParser;
    use mail_auth::dkim::DomainKey;
    use mail_auth::{AuthenticatedMessage, DkimResult, DnsCache, MessageAuthenticator, Mx, Negative, Parameters, RecordSet, ResolverCache, TxtRecord};
    use std::borrow::Borrow;
    use std::collections::HashMap;
    use std::hash::Hash;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    struct Map<K, V>(Mutex<HashMap<K, V>>);
    impl<K: Hash + Eq, V: Clone> ResolverCache<K, V> for Map<K, V> {
        fn get<Q: Hash + Eq + ?Sized>(&self, name: &Q) -> Option<V> where K: Borrow<Q> {
            self.0.lock().unwrap().get(name).cloned()
        }
        fn remove<Q: Hash + Eq + ?Sized>(&self, name: &Q) -> Option<V> where K: Borrow<Q> {
            self.0.lock().unwrap().remove(name)
        }
        fn insert(&self, key: K, value: V, _: Instant) {
            self.0.lock().unwrap().insert(key, value);
        }
    }
    fn map<K, V>() -> Map<K, V> {
        Map(Mutex::new(HashMap::new()))
    }
    type A<T> = Result<RecordSet<T>, Negative>;
    struct C {
        txt: Map<Box<str>, TxtRecord>,
        mx: Map<Box<str>, A<Mx>>,
        v4: Map<Box<str>, A<Ipv4Addr>>,
        v6: Map<Box<str>, A<Ipv6Addr>>,
        ptr: Map<IpAddr, A<Box<str>>>,
    }
    impl DnsCache for C {
        type Txt = Map<Box<str>, TxtRecord>;
        type Mx = Map<Box<str>, A<Mx>>;
        type Ipv4 = Map<Box<str>, A<Ipv4Addr>>;
        type Ipv6 = Map<Box<str>, A<Ipv6Addr>>;
        type Ptr = Map<IpAddr, A<Box<str>>>;
        fn txt(&self) -> Option<&Self::Txt> { Some(&self.txt) }
        fn mx(&self) -> Option<&Self::Mx> { Some(&self.mx) }
        fn ipv4(&self) -> Option<&Self::Ipv4> { Some(&self.v4) }
        fn ipv6(&self) -> Option<&Self::Ipv6> { Some(&self.v6) }
        fn ptr(&self) -> Option<&Self::Ptr> { Some(&self.ptr) }
    }
    let caches = C { txt: map(), mx: map(), v4: map(), v6: map(), ptr: map() };
    for (name, p) in keys {
        let key = DomainKey::parse(format!("v=DKIM1; k=rsa; p={p}").as_bytes()).unwrap();
        caches.txt.insert(format!("{name}.").into_boxed_str(), TxtRecord::from(key), Instant::now() + Duration::from_secs(60));
    }
    let auth = MessageAuthenticator::new_cloudflare().unwrap();
    let msg = AuthenticatedMessage::parse(raw).unwrap();
    let out = auth.verify_dkim(Parameters::new(&msg).with_cache(&caches)).await;
    !out.is_empty() && out.iter().all(|o| matches!(o.result(), DkimResult::Pass))
}

impl H {
    /// The DKIM key name and public value for one of this tenant's domains.
    pub async fn dkim_key(&self, domain: &str) -> (String, String) {
        let (sel, p): (String, String) = sqlx::query_as("select dkim_selector, dkim_public from domains where name = $1")
            .bind(domain)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        (format!("{sel}._domainkey.{domain}"), p)
    }
}
