//! Operator actions (invite-only onboarding): create tenants and sending domains.

use mail_auth::dkim::generate::DkimKeyPair;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{Config, new_api_key};

/// Returns (tenant id, API key). The key is shown once and only its hash is stored.
pub async fn create_tenant(pool: &PgPool, name: &str, transactional: bool) -> anyhow::Result<(Uuid, String)> {
    let tenant_id = Uuid::new_v4();
    let (key, hash, prefix) = new_api_key();
    let mut tx = pool.begin().await?;
    sqlx::query("insert into tenants (id, name, transactional_allowed) values ($1, $2, $3)")
        .bind(tenant_id)
        .bind(name)
        .bind(transactional)
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into api_keys (id, tenant_id, key_hash, prefix) values ($1, $2, $3, $4)")
        .bind(Uuid::new_v4())
        .bind(tenant_id)
        .bind(hash)
        .bind(prefix)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok((tenant_id, key))
}

pub struct NewDomain {
    pub name: String,
    pub selector: String,
    pub dkim_public: String,
    pub return_path_host: String,
}

/// Generates an RSA-2048 DKIM key (stored encrypted) for a tenant's sending domain.
pub async fn add_domain(cfg: &Config, pool: &PgPool, tenant_id: Uuid, domain: &str) -> anyhow::Result<NewDomain> {
    let name = domain.trim().trim_end_matches('.').to_ascii_lowercase();
    let selector = format!("sq{}", chrono::Utc::now().format("%Y%m"));
    let pair = DkimKeyPair::generate_rsa(2048)?;
    let d = NewDomain {
        return_path_host: format!("bounce.{name}"),
        dkim_public: pair.encoded_public_key(),
        selector,
        name,
    };
    sqlx::query(
        "insert into domains (id, tenant_id, name, dkim_selector, dkim_key_enc, dkim_public, return_path_host)
         values ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(Uuid::new_v4())
    .bind(tenant_id)
    .bind(&d.name)
    .bind(&d.selector)
    .bind(cfg.encrypt(pair.private_key()))
    .bind(&d.dkim_public)
    .bind(&d.return_path_host)
    .execute(pool)
    .await?;
    Ok(d)
}

/// Registers a sending IP. Its PTR must resolve to `ehlo_name` and back (FCrDNS) before real traffic.
pub async fn add_ip(pool: &PgPool, ip: &str, ehlo_name: &str, ip_pool: &str, weight: i32) -> anyhow::Result<Uuid> {
    let _: std::net::Ipv4Addr = ip.parse().map_err(|_| anyhow::anyhow!("{ip} is not an IPv4 address"))?;
    anyhow::ensure!(["shared", "transactional", "probation"].contains(&ip_pool), "pool must be shared, transactional or probation");
    let id = Uuid::new_v4();
    sqlx::query("insert into egress_ips (id, ip, ehlo_name, pool, weight) values ($1, $2, $3, $4, $5)")
        .bind(id)
        .bind(ip)
        .bind(ehlo_name)
        .bind(ip_pool)
        .bind(weight)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Forward-confirmed reverse DNS: the IP's PTR must be `ehlo_name`, and `ehlo_name` must resolve back to the IP.
/// Receivers (Gmail, Outlook, Yahoo) reject or junk mail from IPs that fail this.
pub async fn check_fcrdns(resolver: &crate::mx::Resolver, ip: &str, ehlo_name: &str) -> anyhow::Result<()> {
    let addr: std::net::IpAddr = ip.parse().map_err(|_| anyhow::anyhow!("{ip} is not an IP address"))?;
    let want = ehlo_name.trim_end_matches('.').to_ascii_lowercase();
    let ptrs = resolver.ptr(addr).await.unwrap_or_default();
    anyhow::ensure!(ptrs.contains(&want), "PTR of {ip} is {ptrs:?}, not {want}; ask the host to set it");
    let back = resolver.ipv4s(&want).await.unwrap_or_default();
    anyhow::ensure!(back.contains(&addr), "{want} resolves to {back:?}, not {ip}; add an A record");
    Ok(())
}

/// Moves a tenant between the probation and shared pools, or pauses/resumes it.
pub async fn set_tenant(pool: &PgPool, tenant_id: Uuid, field: &str, value: &str) -> anyhow::Result<()> {
    let sql = match (field, value) {
        ("pool", "shared" | "probation") => "update tenants set pool = $2 where id = $1",
        ("status", "active") => "update tenants set status = 'active', pause_reason = null, paused_at = null where id = $1 and $2 <> ''",
        ("status", "paused") => "update tenants set status = 'paused', pause_reason = 'paused by operator', paused_at = now() where id = $1 and $2 <> ''",
        ("quota", v) if v.parse::<u32>().is_ok() => "update tenants set daily_quota = $2::int where id = $1",
        ("tracking", "off" | "opens" | "clicks" | "both") => {
            "update tenants set track_opens = $2 in ('opens', 'both'), track_clicks = $2 in ('clicks', 'both') where id = $1"
        }
        _ => anyhow::bail!("use: pool shared|probation, status active|paused, quota <messages per day>, or tracking off|opens|clicks|both"),
    };
    let n = sqlx::query(sql).bind(tenant_id).bind(value).execute(pool).await?.rows_affected();
    anyhow::ensure!(n == 1, "no tenant {tenant_id}");
    Ok(())
}
