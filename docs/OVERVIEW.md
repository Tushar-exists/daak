# Daak: full overview

An email sending service built from scratch: an HTTP API, SMTP submission and a dashboard in front of
our own Rust MTA, which delivers straight to recipients' mail servers from our own IPs. No third-party
sending provider. Multi-tenant: any customer gets an account and API keys and sends transactional and
bulk mail (one call can carry 100k recipients).

- API reference: [API.md](API.md) and [openapi.yaml](openapi.yaml)
- Running it in production: [DEPLOY.md](DEPLOY.md)
- SDKs: [sdks/python](../sdks/python) and [sdks/typescript](../sdks/typescript) (zero dependencies)

## What's in it

**Sending**
- `POST /v1/messages`: to/cc/bcc (up to 50, one row per recipient), display names, Reply-To, custom headers,
  attachments and inline images, stored templates (`template_id` + `vars`), `send_at` (up to 30 days),
  `metadata`, open/click tracking, transactional or bulk lane, `Idempotency-Key`
- `POST /v1/messages/batch`: up to 500 different messages, all or nothing
- `POST /v1/broadcasts`: one template, up to 100k recipients with per-recipient `{{vars}}`, inserted in one statement;
  cancel what hasn't gone out
- SMTP submission on 587 (STARTTLS) and 465 (implicit TLS), AUTH with an API key
- MCP server at `/mcp` for AI assistants: API key for Claude Code/Cursor/VS Code, OAuth sign-in for Claude.ai and ChatGPT connectors
- `{{unsubscribe_url}}` placeholder, RFC 8058 one-click unsubscribe headers on bulk mail
- Per-domain tracking hosts (links.acme.com) for open/click/unsubscribe links, certificates via Caddy on-demand TLS

**Reading**
- Message log with filters and paging, message detail with its event trail, broadcast list with progress
- `GET /v1/events`: an ordered event feed with a cursor, for reconciliation without webhooks
- `GET /v1/stats`: daily outcomes and rates
- Webhooks: Standard Webhooks signatures, retries for 5 days, secret rotation with 24 h dual signing,
  edit/disable/re-enable, delivery log, SSRF-safe (public addresses only, pinned at connect)

**Accounts and dashboard**
- Dashboard (React, served by the same binary): overview, messages, broadcasts, templates, domains (DNS records +
  live checks), API keys, webhooks, suppressions, team, settings, developer quickstart
- Sessions in HttpOnly cookies, CSRF header on writes, login lockout, invites and password resets
- Self-serve signup (optional) lands in a pending state until an operator approves it
- Operator console: tenants (approve, pause, pools, quotas, lanes), broadcast review queue, IPs and warmup,
  queue health, abuse desk

**Delivery engine**
- Postgres queue with leases and heartbeats; fair share per tenant, transactional first; crash-tested with SIGKILL
  (no losses, duplicates only among messages in flight at the kill) and graceful SIGTERM
- Sign once: render, track, DKIM-sign (tenant key + operator key), store bytes, resend the same bytes on retry
- Own SMTP client: source-IP binding, connection reuse per (IP, MX), PIPELINING, opportunistic STARTTLS,
  MTA-STS enforcement, full reply capture; MX lookup with implicit and null MX, site rollup (google, microsoft, yahoo, ...)
- Governor: IP pools (shared, transactional, probation), daily caps per (IP, site), connection and rate limits,
  throttle and block replies pause the pair, warmup review every 24 h (x1.5 when clean, halve after two bad days)
- Reply classification: bad mailbox (global suppression), mailbox full (after 3), policy (never suppresses), 4xx backoff with expiry

**Inbound and abuse controls**
- Inbound SMTP (with STARTTLS) for VERP bounces (HMAC-checked at RCPT) and ARF complaints; other reports go to the abuse desk
- Auto-pause tenants over 5% hard bounces or 0.1% complaints; human review of broadcasts for new accounts
- Per-key rate limit; optional Spamhaus DBL check of linked domains; forward-confirmed reverse DNS required for sending IPs

**Operations**
- Prometheus `/metrics` and alert rules, data retention (bodies after 7 days, logs after a year), TLS certificates
  reloaded on renewal, systemd unit, Caddyfile, Dockerfile, backup script

## Run it locally (build in WSL; Windows Application Control blocks cargo build scripts)

```bash
docker compose up -d                                   # Postgres on 127.0.0.1:5433
cp .env.example .env                                   # fill MASTER_KEY and SIGNING_SECRET with `cargo run -- gen-secret`
export PATH=$HOME/.cargo/bin:$PATH CARGO_TARGET_DIR=$HOME/.cache/smtp-iq-target
(cd web && npm ci && npm run build)                    # dashboard -> web/dist
cargo run -- sink &                                    # fake receiving server on 127.0.0.1:2525 (MX_OVERRIDE points here)
cargo run -- user-add you@example.com --operator       # prints a link to set your password
cargo run -- serve                                     # http://127.0.0.1:8080
```

Then sign in, create a tenant from the operator console (or `cargo run -- tenant-create acme --transactional`,
which prints an API key), add a domain, and send:

```bash
curl -X POST localhost:8080/v1/messages -H "authorization: Bearer <key>" -H 'content-type: application/json' \
  -d '{"from":"Acme <hi@acme.test>","to":"a@example.net","subject":"Hello","text":"Hi"}'
```

In dev mode (`MX_OVERRIDE` set) unverified domains may send and everything lands in the sink; real delivery
needs `ALLOW_REAL_DELIVERY=yes` and no override.

## Tests

```bash
TEST_DATABASE_URL=postgres://smtpiq:smtpiq@127.0.0.1:5433/smtpiq cargo test
```

Each integration suite makes a throwaway database, runs against the fake MX and drops it afterwards:
account, crash (real binary, SIGKILL and SIGTERM), dashboard (sessions, signup, team, operator, review), e2e,
engine (connection reuse, pipelining, MTA-STS), governor, health, inbound, retention, send (MIME features
verified with a DKIM verifier), submission, tls, tracking, webhooks. SDK tests: `python3 -m unittest discover`
in `sdks/python`, `npm test` in `sdks/typescript`.

## Not built yet

- CNAME-delegated DKIM (needs our own authoritative DNS); today tenants publish the DKIM TXT record directly
- Tax invoices and a public status page (Razorpay subscriptions exist)
- Multi-node coordination (the queue already works across nodes; rate limits and connection caps are per node)
- DANE (needs a DNSSEC-validating resolver) and TLS-RPT reports
