//! Finds where to deliver a recipient domain (RFC 5321 section 5.1). IPv4 only for now.
// ponytail: no MX cache yet; the system resolver caches, add our own if DNS shows up in profiles.

use std::net::{IpAddr, SocketAddr};

use hickory_resolver::TokioResolver;
use hickory_resolver::proto::rr::RData;

pub enum Route {
    /// Hosts in preference order: (address to connect to, name for TLS SNI), and the site they roll up to.
    Hosts { hosts: Vec<(SocketAddr, String)>, site: String },
    /// Domain does not exist or publishes a null MX: permanent failure.
    NoMail(&'static str),
}

pub struct Resolver(TokioResolver);

impl Resolver {
    pub fn new() -> anyhow::Result<Resolver> {
        Ok(Resolver(TokioResolver::builder_tokio()?.build()?))
    }

    pub async fn route(&self, domain: &str) -> anyhow::Result<Route> {
        let fqdn = format!("{}.", domain.trim_end_matches('.'));
        let mut exchanges: Vec<(u16, String)> = match self.0.mx_lookup(fqdn.as_str()).await {
            Ok(lookup) => lookup
                .answers()
                .iter()
                .filter_map(|r| match &r.data {
                    RData::MX(mx) => Some((mx.preference, mx.exchange.to_ascii().trim_end_matches('.').to_string())),
                    _ => None,
                })
                .collect(),
            Err(e) if e.is_nx_domain() => return Ok(Route::NoMail("recipient domain does not exist")),
            // No MX records: the domain itself is the implicit MX.
            Err(e) if e.is_no_records_found() => vec![(0, domain.to_string())],
            Err(e) => return Err(e.into()),
        };
        if exchanges.len() == 1 && (exchanges[0].1.is_empty() || exchanges[0].1 == ".") {
            return Ok(Route::NoMail("recipient domain publishes a null MX (RFC 7505)"));
        }
        exchanges.sort();
        let site = site_for(&exchanges[0].1);

        let mut hosts = Vec::new();
        for (_, host) in exchanges {
            if let Ok(ips) = self.0.lookup_ip(format!("{host}.").as_str()).await {
                hosts.extend(ips.iter().filter(IpAddr::is_ipv4).map(|ip| (SocketAddr::new(ip, 25), host.clone())));
            }
        }
        anyhow::ensure!(!hosts.is_empty(), "no reachable IPv4 address for {domain}");
        Ok(Route::Hosts { hosts, site })
    }

    /// PTR names for an IP, lowercased, without the trailing dot.
    pub async fn ptr(&self, ip: IpAddr) -> anyhow::Result<Vec<String>> {
        let l = self.0.reverse_lookup(ip).await?;
        Ok(l
            .answers()
            .iter()
            .filter_map(|r| match &r.data {
                RData::PTR(p) => Some(p.0.to_ascii().trim_end_matches('.').to_ascii_lowercase()),
                _ => None,
            })
            .collect())
    }

    /// IPv4 addresses of a host.
    pub async fn ipv4s(&self, host: &str) -> anyhow::Result<Vec<IpAddr>> {
        Ok(self.0.lookup_ip(format!("{}.", host.trim_end_matches('.')).as_str()).await?.iter().filter(IpAddr::is_ipv4).collect())
    }

    /// A DNS blocklist query: the A records at `name`, empty when it doesn't exist (not listed).
    pub async fn dnsbl(&self, name: &str) -> anyhow::Result<Vec<std::net::Ipv4Addr>> {
        match self.0.ipv4_lookup(format!("{}.", name.trim_end_matches('.')).as_str()).await {
            Ok(l) => Ok(l
                .answers()
                .iter()
                .filter_map(|r| match &r.data {
                    RData::A(a) => Some(a.0),
                    _ => None,
                })
                .collect()),
            Err(e) if e.is_nx_domain() || e.is_no_records_found() => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }

    /// TXT records at `name` (each record's strings joined). Empty when there are none.
    pub async fn txt(&self, name: &str) -> anyhow::Result<Vec<String>> {
        match self.0.txt_lookup(format!("{}.", name.trim_end_matches('.')).as_str()).await {
            Ok(l) => Ok(l
                .answers()
                .iter()
                .filter_map(|r| match &r.data {
                    RData::TXT(t) => Some(t.txt_data.iter().map(|p| String::from_utf8_lossy(p)).collect::<String>()),
                    _ => None,
                })
                .collect()),
            Err(e) if e.is_no_records_found() => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }

    /// MX host names at `name`, lowercase, without the trailing dot.
    pub async fn mx_hosts(&self, name: &str) -> anyhow::Result<Vec<String>> {
        match self.0.mx_lookup(format!("{}.", name.trim_end_matches('.')).as_str()).await {
            Ok(l) => Ok(l
                .answers()
                .iter()
                .filter_map(|r| match &r.data {
                    RData::MX(mx) => Some(mx.exchange.to_ascii().trim_end_matches('.').to_ascii_lowercase()),
                    _ => None,
                })
                .collect()),
            Err(e) if e.is_no_records_found() => Ok(vec![]),
            Err(e) => Err(e.into()),
        }
    }
}

/// Rolls an MX host (or, with MX_OVERRIDE, a recipient domain) up to a "site": every domain
/// hosted by the same provider shares one set of limits and one reputation.
pub fn site_for(host: &str) -> String {
    const PROVIDERS: [(&str, &[&str]); 7] = [
        ("google", &["google.com", "googlemail.com", "gmail.com"]),
        ("microsoft", &["outlook.com", "hotmail.com", "live.com"]),
        ("yahoo", &["yahoodns.net", "yahoo.com", "aol.com"]),
        ("zoho", &["zoho.com", "zoho.in", "zohomail.com"]),
        ("apple", &["icloud.com", "me.com", "mac.com"]),
        ("rediff", &["rediffmail.com", "rediff.com"]),
        ("proton", &["protonmail.ch", "proton.me"]),
    ];
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    for (site, suffixes) in PROVIDERS {
        if suffixes.iter().any(|s| h == *s || h.ends_with(&format!(".{s}"))) {
            return site.to_string();
        }
    }
    let labels: Vec<&str> = h.rsplit('.').take(2).collect();
    labels.into_iter().rev().collect::<Vec<_>>().join(".")
}

/// Major providers warm slowly; the long tail starts higher.
pub fn is_major(site: &str) -> bool {
    matches!(site, "google" | "microsoft" | "yahoo" | "zoho" | "apple" | "rediff")
}

#[cfg(test)]
mod tests {
    use super::site_for;

    #[test]
    fn rolls_up_sites() {
        assert_eq!(site_for("aspmx.l.google.com."), "google");
        assert_eq!(site_for("acme-com.mail.protection.outlook.com"), "microsoft");
        assert_eq!(site_for("mta7.am0.yahoodns.net"), "yahoo");
        assert_eq!(site_for("mx1.acme.co"), "acme.co");
        assert_eq!(site_for("notgoogle.com"), "notgoogle.com");
    }
}
