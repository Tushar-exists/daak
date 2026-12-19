use std::sync::Arc;

use anyhow::{Context, bail};
use smtp_iq::{Config, admin, api, sink, worker};
use sqlx::PgPool;
use uuid::Uuid;

const USAGE: &str = "usage:
  smtp-iq serve                              run the API and delivery workers
  smtp-iq migrate                            apply database migrations
  smtp-iq tenant-create <name> [--transactional]
  smtp-iq domain-add <tenant-id> <domain>    create DKIM keys, print the DNS records to publish
  smtp-iq ip-add <ipv4> <ehlo-name> <shared|transactional|probation> [weight] [--force]   (checks PTR <-> A)
  smtp-iq tenant-set <tenant-id> pool <shared|probation> | status <active|paused> | quota <n> | tracking <off|opens|clicks|both>
  smtp-iq user-add <email> [--tenant <tenant-id>] [--operator]   dashboard login; prints a set-password link
  smtp-iq sink [bind] [dir]                  fake receiving server for dev (default 127.0.0.1:2525)
  smtp-iq gen-secret                         print 32 random bytes as hex";

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,sqlx=warn".into()))
        .init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);

    match arg(0) {
        Some("sink") => {
            let s = sink::Sink::start(arg(1).unwrap_or("127.0.0.1:2525"), Some(arg(2).unwrap_or("sink-mail").into())).await?;
            tracing::info!(addr = %s.addr, "sink listening; messages saved as .eml");
            std::future::pending::<()>().await;
            Ok(())
        }
        Some("gen-secret") => {
            println!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            Ok(())
        }
        Some(cmd @ ("serve" | "migrate" | "tenant-create" | "domain-add" | "ip-add" | "tenant-set" | "user-add")) => {
            let cfg = Arc::new(Config::from_env()?);
            let pool = PgPool::connect(&cfg.database_url).await.context("connecting to DATABASE_URL")?;
            sqlx::migrate!("./migrations").run(&pool).await?;
            match cmd {
                "serve" => serve(cfg, pool).await,
                "migrate" => {
                    println!("migrations applied");
                    Ok(())
                }
                "tenant-create" => tenant_create(&pool, arg(1).context(USAGE)?, args.iter().any(|a| a == "--transactional")).await,
                "ip-add" => {
                    let (ip, ehlo) = (arg(1).context(USAGE)?, arg(2).context(USAGE)?);
                    if !cfg.dev_mode() && !args.iter().any(|a| a == "--force") {
                        let resolver = smtp_iq::mx::Resolver::new()?;
                        admin::check_fcrdns(&resolver, ip, ehlo).await.context("forward-confirmed reverse DNS (pass --force to skip)")?;
                    }
                    let weight = arg(4).filter(|a| !a.starts_with("--")).map(str::parse).transpose()?.unwrap_or(10);
                    let id = admin::add_ip(&pool, arg(1).context(USAGE)?, arg(2).context(USAGE)?, arg(3).context(USAGE)?, weight).await?;
                    println!("egress IP {id} added");
                    Ok(())
                }
                "user-add" => {
                    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1));
                    let tenant = flag("--tenant").map(|t| t.parse::<Uuid>()).transpose().context("--tenant must be a tenant id")?;
                    let operator = args.iter().any(|a| a == "--operator");
                    let link = smtp_iq::users::create_user(&pool, &cfg, arg(1).context(USAGE)?, tenant, operator).await?;
                    println!("set-password link (one use, shown once): {link}");
                    Ok(())
                }
                "tenant-set" => {
                    admin::set_tenant(&pool, arg(1).context(USAGE)?.parse()?, arg(2).context(USAGE)?, arg(3).context(USAGE)?).await?;
                    println!("updated");
                    Ok(())
                }
                _ => domain_add(&cfg, &pool, arg(1).context(USAGE)?.parse()?, arg(2).context(USAGE)?).await,
            }
        }
        _ => bail!("{USAGE}"),
    }
}

async fn serve(cfg: Arc<Config>, pool: PgPool) -> anyhow::Result<()> {
    cfg.check_delivery_guard()?;
    let w = Arc::new(worker::Worker::new(pool.clone(), cfg.clone())?);
    let resolver = w.resolver.clone();
    tokio::spawn(smtp_iq::domains::reverify_loop(cfg.clone(), pool.clone(), resolver.clone()));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(w.run(stop_rx));
    tokio::spawn(smtp_iq::retention::retention_loop(pool.clone(), cfg.clone()));
    let hooks = Arc::new(smtp_iq::webhooks::Dispatcher { pool: pool.clone(), cfg: cfg.clone(), http: smtp_iq::webhooks::http_client(cfg.allow_insecure_webhooks) });
    tokio::spawn(hooks.run());
    tokio::spawn(smtp_iq::health::auto_pause_loop(pool.clone(), cfg.clone()));
    tokio::spawn(smtp_iq::health::blocklist_loop(pool.clone(), cfg.clone(), resolver.clone()));
    let state = api::AppState { pool: pool.clone(), cfg: cfg.clone(), resolver: resolver.clone() };
    let tls = match (&cfg.tls_cert, &cfg.tls_key) {
        (Some(c), Some(k)) => Some(smtp_iq::submission::tls_acceptor(c, k)?),
        _ => None,
    };
    let inbound = tokio::net::TcpListener::bind(cfg.inbound_addr).await?;
    tokio::spawn(smtp_iq::inbound::serve(inbound, cfg.clone(), pool.clone(), tls.clone()));
    if let Some(addr) = cfg.submission_addr {
        if tls.is_none() && !cfg.dev_mode() {
            bail!("SUBMISSION_ADDR needs TLS_CERT_FILE and TLS_KEY_FILE (AUTH is refused without TLS)");
        }
        let l = tokio::net::TcpListener::bind(addr).await?;
        tokio::spawn(smtp_iq::submission::serve(l, state.clone(), tls.clone(), false));
        tracing::info!(%addr, "SMTP submission (STARTTLS) listening");
    }
    if let Some(addr) = cfg.submission_tls_addr {
        let Some(acc) = tls.clone() else { bail!("SUBMISSION_TLS_ADDR needs TLS_CERT_FILE and TLS_KEY_FILE") };
        let l = tokio::net::TcpListener::bind(addr).await?;
        tokio::spawn(smtp_iq::submission::serve(l, state.clone(), Some(acc), true));
        tracing::info!(%addr, "SMTP submission (implicit TLS) listening");
    }
    let listener = tokio::net::TcpListener::bind(cfg.bind_addr).await?;
    tracing::info!(api = %cfg.bind_addr, inbound = %cfg.inbound_addr, mx_override = ?cfg.mx_override, "SMTP-iq serving");
    axum::serve(listener, api::router(state)).with_graceful_shutdown(shutdown_signal()).await?;
    tracing::info!("shutting down: no new claims; waiting for deliveries in flight");
    let _ = stop_tx.send(true);
    let _ = worker.await;
    tracing::info!("stopped");
    Ok(())
}

/// SIGTERM (systemd, docker) or Ctrl-C.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {}
        _ = term => {}
    }
}

async fn tenant_create(pool: &PgPool, name: &str, transactional: bool) -> anyhow::Result<()> {
    let (tenant_id, key) = admin::create_tenant(pool, name, transactional).await?;
    println!("tenant id: {tenant_id}\nAPI key (shown once, store it now): {key}");
    Ok(())
}

async fn domain_add(cfg: &Config, pool: &PgPool, tenant_id: Uuid, domain: &str) -> anyhow::Result<()> {
    let d = admin::add_domain(cfg, pool, tenant_id, domain).await?;
    println!(
        "Publish these DNS records for {name}:\n\n\
         {sel}._domainkey.{name}  TXT  \"v=DKIM1; k=rsa; p={p}\"\n\
         {rp}  MX 10  {ehlo}\n\
         {rp}  TXT  \"v=spf1 ip4:<egress IPs> -all\"\n\
         _dmarc.{name}  TXT  \"v=DMARC1; p=none; rua=mailto:dmarc@{name}\"  (if none exists)",
        name = d.name, sel = d.selector, p = d.dkim_public, rp = d.return_path_host, ehlo = cfg.ehlo_name,
    );
    Ok(())
}
