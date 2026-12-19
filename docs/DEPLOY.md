# Deploying and running Daak

The runbook for one production node: a dedicated server running Postgres, Daak (API, dashboard,
delivery workers, inbound SMTP, submission) and Caddy for HTTPS, plus a warm standby with a streaming
replica. Everything is one binary; the files referenced here are in `deploy/`.

Throughout, replace `example.com` with the operator domain, `app.example.com` with the dashboard/API
host, and `mta1.example.com` with the SMTP host name.

## 0. Where each part can run

| Part | Vercel | Railway | ngrok (from a laptop) | VPS with port 25 (Hetzner, OVH) |
|---|---|---|---|---|
| Public site (`site/`) | Yes, free. Static files | Yes | Yes | Yes (Caddy `file_server`) |
| API, dashboard, MCP | No: needs a long-running server and Postgres | Yes, from the Dockerfile | Yes, for demos | Yes |
| Real delivery to inboxes | No | Not usable: outbound SMTP only on Pro, still reported blocked, and no reverse DNS on its IPs | No: home IPs are blocked by Gmail and Outlook | **Yes. The only option** |

So: put the site on Vercel, demo the app through ngrok, and send real mail only from a VPS with port 25 open
and reverse DNS (PTR) set on its IP.

**Site on Vercel.** Import the repo with `site/` as the root directory (`site/vercel.json` serves it as-is,
no build). Set `<meta name="app-url" content="https://app.example.com">` in `site/*.html` so the sign-up
and sign-in buttons go to the app, and make `og:image` an absolute URL. After changing `src/postbox3d.js`,
run `npm install && npm run build` in `site/` and commit `js/postbox3d.js`.

**App demo through ngrok.** Run the binary on the laptop with `MX_OVERRIDE` pointing at the fake MX
(`smtp-iq sink 127.0.0.1:2525`), so nothing reaches real inboxes. Set `PUBLIC_BASE_URL` to the reserved ngrok
domain and `WEB_DIR=web/dist`, then `ngrok http --url=<reserved-domain> 8080`. The dashboard, API, webhooks and
the MCP endpoint (including Claude.ai and ChatGPT sign-in) all work over that URL. When the laptop sleeps,
the demo stops.

## 1. Before you start (things that take days)

- **Servers**: two dedicated servers (Hetzner Robot or OVH; not cloud VMs, which block or throttle port 25),
  Ubuntu 24.04. Order a failover subnet with 6+ IPv4 addresses for sending; never send from a server's main IP.
- **Port 25 outbound**: confirm from the server: `nc -vz -w5 gmail-smtp-in.l.google.com 25`. If it times
  out, ask the host to unblock it before going further.
- **Every sending IP**: check it on Spamhaus (check.spamhaus.org), Barracuda and SpamCop before you accept it.
- **PTR**: in the host's panel set the reverse DNS of each sending IP to `mta1.example.com` (or mta2, ...),
  and give that name an A record pointing back at the IP (forward-confirmed reverse DNS).
  `smtp-iq ip-add` refuses an IP that fails this check.
- **Postmaster tools**: Google Postmaster Tools, Microsoft SNDS + JMRP, Yahoo Complaint Feedback Loop
  (after the operator DKIM signature is live). JMRP and Yahoo CFL reports go to `fbl@example.com`.

## 2. DNS for the operator domain

| Name | Type | Value |
|---|---|---|
| `app.example.com` | A | server IP (dashboard, API, unsubscribe and tracking links) |
| `mta1.example.com` | A | sending IP (also the PTR target) |
| `example.com` | MX 10 | `mta1.example.com` (receives `abuse@`, `postmaster@`, `fbl@`) |
| `_spf.example.com` | TXT | `v=spf1 ip4:<sending subnet>/29 -all` (tenants include this via `SPF_INCLUDE=include:_spf.example.com`) |
| `<selector>._domainkey.example.com` | TXT | operator DKIM public key (see below) |
| `_dmarc.example.com` | TXT | `v=DMARC1; p=none; rua=mailto:dmarc@example.com` (move to quarantine/reject once reports are clean) |
| `mta-sts.example.com` | A | server IP (Caddy serves the policy) |
| `_mta-sts.example.com` | TXT | `v=STSv1; id=20261218` (change the id whenever the policy changes) |
| `_smtp._tls.example.com` | TXT | `v=TLSRPTv1; rua=mailto:tlsrpt@example.com` |

Operator DKIM key (signs every message a second time, so one feedback-loop registration covers all tenants):

```bash
openssl genrsa -out /etc/smtp-iq/operator-dkim.pem 2048
openssl rsa -in /etc/smtp-iq/operator-dkim.pem -pubout -outform der | base64 -w0   # the p= value
chown smtpiq: /etc/smtp-iq/operator-dkim.pem && chmod 600 /etc/smtp-iq/operator-dkim.pem
```

## 3. Install

```bash
# Packages
apt-get update && apt-get install -y postgresql-16 caddy acl rsync
useradd --system --home /var/lib/smtp-iq --shell /usr/sbin/nologin smtpiq

# Postgres
sudo -u postgres createuser smtpiq --pwprompt
sudo -u postgres createdb -O smtpiq smtpiq
# postgresql.conf for a 64 GB box: shared_buffers=16GB, effective_cache_size=48GB, work_mem=64MB,
# maintenance_work_mem=2GB, max_connections=200, wal_level=replica, synchronous_commit=on,
# random_page_cost=1.1 (NVMe). Listen on localhost (and the replica's private address only).

# Binary and dashboard: build on a machine with Rust + Node (or use the Dockerfile), then copy:
#   cargo build --release && (cd web && npm ci && npm run build)
install -m 755 target/release/smtp-iq /usr/local/bin/smtp-iq
mkdir -p /usr/share/smtp-iq && cp -r web/dist /usr/share/smtp-iq/web
install -m 755 deploy/backup.sh /usr/local/bin/smtp-iq-backup

# Config
mkdir -p /etc/smtp-iq && cp .env.example /etc/smtp-iq/env && chmod 600 /etc/smtp-iq/env && chown smtpiq: /etc/smtp-iq/env
smtp-iq gen-secret   # run twice: MASTER_KEY and SIGNING_SECRET. Back both up offline: losing MASTER_KEY loses every DKIM key.
```

Production values in `/etc/smtp-iq/env` (everything else as in `.env.example`):

```
DATABASE_URL=postgres://smtpiq:<password>@127.0.0.1:5432/smtpiq
PUBLIC_BASE_URL=https://app.example.com
WEB_DIR=/usr/share/smtp-iq/web
EHLO_NAME=mta1.example.com
BOUNCE_MX_HOST=mta1.example.com
SPF_INCLUDE=include:_spf.example.com
INBOUND_ADDR=0.0.0.0:25
SUBMISSION_ADDR=0.0.0.0:587
SUBMISSION_TLS_ADDR=0.0.0.0:465
TLS_CERT_FILE=/var/lib/caddy/.local/share/caddy/certificates/acme-v02.api.letsencrypt.org-directory/mta1.example.com/mta1.example.com.crt
TLS_KEY_FILE=/var/lib/caddy/.local/share/caddy/certificates/acme-v02.api.letsencrypt.org-directory/mta1.example.com/mta1.example.com.key
OPERATOR_DKIM_DOMAIN=example.com
OPERATOR_DKIM_SELECTOR=op202612
OPERATOR_DKIM_KEY_FILE=/etc/smtp-iq/operator-dkim.pem
MX_OVERRIDE=
ALLOW_REAL_DELIVERY=yes
METRICS_TOKEN=<random>
SYSTEM_FROM=Daak <no-reply@example.com>
```

```bash
# HTTPS (also issues the certificate SMTP TLS uses)
cp deploy/Caddyfile /etc/caddy/Caddyfile   # edit the host names first
systemctl reload caddy
setfacl -R -m u:smtpiq:rX /var/lib/caddy/.local/share/caddy/certificates
setfacl -R -d -m u:smtpiq:rX /var/lib/caddy/.local/share/caddy/certificates

# Service
cp deploy/smtp-iq.service /etc/systemd/system/
sudo -u smtpiq env $(cat /etc/smtp-iq/env | xargs) smtp-iq migrate
systemctl daemon-reload && systemctl enable --now smtp-iq
journalctl -u smtp-iq -f

# Backups
cp deploy/smtp-iq-backup.service deploy/smtp-iq-backup.timer /etc/systemd/system/
systemctl enable --now smtp-iq-backup.timer
```

Firewall (nftables/ufw): allow 22 (your IPs only), 25, 80, 443, 465, 587. Postgres only on localhost and the
private link to the standby. `/metrics` stays on 127.0.0.1 (Caddy answers 404 for it publicly).

## 4. First run

```bash
# 1. Your operator login (prints a one-time link to set a password)
sudo -u smtpiq env $(cat /etc/smtp-iq/env | xargs) smtp-iq user-add you@example.com --operator

# 2. Sending IPs, per pool (shared, transactional, probation; a low-weight shared IP is the warm spare)
smtp-iq ip-add 203.0.113.10 mta1.example.com shared
smtp-iq ip-add 203.0.113.11 mta2.example.com shared
smtp-iq ip-add 203.0.113.12 mta3.example.com transactional
smtp-iq ip-add 203.0.113.13 mta4.example.com shared 1

# 3. Your own account for system mail: create it in the console (Tenants → New tenant), add example.com as a
#    sending domain, publish its records, verify. Then SYSTEM_FROM works.
```

Then, in the dashboard: create each customer from **Tenants → New tenant** (they get an invite link),
or open signup (`SIGNUP_OPEN=yes`) and approve applicants from the same screen. New tenants start on the
probation pool; self-signups also have their broadcasts held for review until you trust them.

**Tracking domains.** A tenant can set a tracking host per sending domain (e.g. `links.acme.com`, a CNAME to
`app.example.com`). Once the daily DNS check sees it resolve to us, that domain's open, click and unsubscribe
links use it. Caddy issues its certificate on the first request (`on_demand_tls` in the Caddyfile), but only
after `/internal/tls-ask` confirms the host is a verified tracking host, so nobody can make us request
certificates for arbitrary names. Keep `/internal/*` blocked publicly, as the Caddyfile does.

Warmup: start with the most engaged recipients, ~50/day per IP per major site; the governor
raises caps by 1.5x per day while deferrals and bounces stay low and halves them after two bad days.
Watch **IPs & warmup** in the console.

**Razorpay setup (paid plans).** Optional; without it billing stays off and you set each tenant's quota.
1. In the Razorpay dashboard (test mode first), create three monthly plans: Starter, Growth, Scale. The prices
   shown to tenants (₹799, ₹2,499, ₹7,999) and the quotas they buy (2,000, 10,000, 50,000 a day; free is 100)
   live in `src/billing.rs` `PLANS`; they are placeholders, so keep the Razorpay plan amounts and that table
   in step.
2. Put the plan ids (`plan_...`) in `RAZORPAY_PLAN_STARTER`, `RAZORPAY_PLAN_GROWTH`, `RAZORPAY_PLAN_SCALE`, and
   the API key pair in `RAZORPAY_KEY_ID` / `RAZORPAY_KEY_SECRET`. A plan left empty shows as not offered.
3. Add a webhook (Settings → Webhooks): URL `https://app.example.com/billing/razorpay/webhook`, events
   `subscription.activated`, `subscription.charged`, `subscription.pending`, `subscription.halted`,
   `subscription.cancelled`, `subscription.completed`, `subscription.paused`, `subscription.resumed`. Choose a
   long random secret and put the same value in `RAZORPAY_WEBHOOK_SECRET`.
4. Restart smtp-iq. Owners see the plans under **Settings → Plan**; a payment moves the account's plan and quota
   within seconds of Razorpay's webhook. Every webhook received is kept in the `billing_events` table.

Switch to live keys and live plan ids together; test-mode plan ids don't exist in live mode.

## 5. Standby and point-in-time recovery

- On the standby: `pg_basebackup -h <primary private IP> -U replicator -D /var/lib/postgresql/16/main -R -X stream -C -S standby1`
  (create a `replicator` role with REPLICATION on the primary and allow it in pg_hba.conf for the private address).
- Archive WAL off-box for point-in-time recovery (e.g. `archive_command` with rsync to a Storage Box, or wal-g).
- Failover: promote the standby (`pg_ctl promote`), move the failover subnet to the standby in the host's panel,
  start smtp-iq there with the same `/etc/smtp-iq/env` (same MASTER_KEY and SIGNING_SECRET). Mail that was
  in flight is resent from the lease; anything committed after the last replicated WAL is lost with async
  replication, so prefer `synchronous_commit=remote_write` with the standby in `synchronous_standby_names`.
- **Restore drill (monthly)**: `pg_restore -d smtpiq_restore_test /var/backups/smtp-iq/<latest>.dump`, start a
  throwaway smtp-iq against it with `MX_OVERRIDE` pointing at `smtp-iq sink`, sign in, check recent messages.

## 6. Upgrades

```bash
install -m 755 smtp-iq /usr/local/bin/smtp-iq.new && mv /usr/local/bin/smtp-iq.new /usr/local/bin/smtp-iq
rsync -a --delete web/dist/ /usr/share/smtp-iq/web/
systemctl restart smtp-iq   # SIGTERM: finishes SMTP sessions in flight (up to 90 s); migrations run on start
```

Migrations are additive; take a backup before upgrades that the release notes mark as schema changes.

## 7. Monitoring

Prometheus scrapes `http://127.0.0.1:8080/metrics` with `Authorization: Bearer <METRICS_TOKEN>`; load
`deploy/prometheus-alerts.yml`. Page on: service down, queue more than 15 minutes overdue. Warn on: deferrals
over 20%, bounces over 5%, paused (IP, site) pairs, auto-paused tenants, webhook backlog, unhandled abuse
reports after 4 hours. Also check daily: Google Postmaster (spam rate, IP/domain reputation) and SNDS colours.
Blocklists are checked hourly for you (`DNSBL_ZONES`); Spamhaus answers only through your own resolver (run
`unbound` on the host) or a DQS key, so set that up or its checks are logged as refused.

## 8. Incident playbooks

**An IP is blocklisted or a site returns policy blocks (5.7.x).** A Spamhaus listing takes the IP out of
rotation automatically (operators are emailed; **IPs & warmup** shows "Out of rotation: blocklisted") and it
comes back on its own once the hourly check sees it clear. Policy blocks about the IP (blocklisted, no PTR,
banned IP) pause that (IP, site) pair for an hour and move traffic to the pool's other IPs; blocks about one
tenant's domain authentication or one message's content only fail that message. Find the cause (tenant, campaign) in the console, pause the
tenant if needed, request delisting (Spamhaus/Barracuda/Microsoft forms), then lift the pause from
**IPs & warmup** once delisted. If the IP stays listed, set it inactive and promote the spare.

**Complaint or bounce spike.** Tenants over 5% hard bounces or 0.1% complaints are paused automatically.
Read the abuse desk and the tenant's recent broadcasts; resume only after the list is cleaned. Purchased-list
signs: many unknown users at one domain, role accounts, spam traps.

**Queue backlog.** Check `/admin/queue`: by site (a provider throttling us: deferrals with 421/4.7.x; let the
governor back off, don't raise caps) or by tenant (one huge broadcast: fair sharing keeps others moving).
Raise `MAX_IN_FLIGHT` only if CPU and connections allow and sites aren't throttling.

**Disk filling.** Message bodies are cleared after `BODY_RETENTION_DAYS` and logs after `LOG_RETENTION_DAYS`
(hourly job). If Postgres still grows, check bloat (`VACUUM (VERBOSE)` on messages/events) and the WAL archive.

**Abuse desk.** Mail to abuse@/postmaster@/fbl@ that isn't an automatic complaint shows in **Abuse desk**;
answer within a business day and mark handled.

**Lost MASTER_KEY.** DKIM keys and webhook secrets can't be decrypted: every tenant must re-add domains and
webhooks. Keep MASTER_KEY and SIGNING_SECRET in an offline password manager and in the standby's env file.
