<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg">
    <img src="docs/assets/hero-light.svg" alt="Daak: your mail, straight to the inbox. An email service written from scratch in Rust." width="100%">
  </picture>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Rust-2024-c8371d?style=flat-square&logo=rust&logoColor=white" alt="Rust 2024">
  <img src="https://img.shields.io/badge/Postgres-is%20the%20queue-17140f?style=flat-square&logo=postgresql&logoColor=white" alt="Postgres is the queue">
  <img src="https://img.shields.io/badge/API%20·%20SMTP%20·%20MCP-17140f?style=flat-square" alt="API, SMTP and MCP">
  <img src="https://img.shields.io/badge/status-in%20development-e0a32a?style=flat-square" alt="Status: in development">
</p>

**Daak** (डाक, "post") is an email sending service with its own delivery engine. It talks straight to the recipient's mail server. No SendGrid, no SES, no relay.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/flow-dark.svg">
    <img src="docs/assets/flow-light.svg" alt="App, intake, Postgres queue, DKIM signing, governor, then each mailbox provider. A temporary refusal goes back to the queue and is retried with the same signed bytes." width="100%">
  </picture>
</p>

## One call, every outcome

<img src="docs/assets/terminal.svg" alt="A message is queued, deferred by a 451 reply, then sent with a 250" width="100%">

## What's inside

| | |
|---|---|
| **Engine** | Own SMTP client, DKIM, MTA-STS, retries, crash-safe queue |
| **Reputation** | Per-provider IP warmup, throttling, automatic pauses |
| **Product** | Broadcasts, templates, webhooks, tracking, suppressions, teams |
| **Clients** | [Python](sdks/python), [TypeScript](sdks/typescript), SMTP, and an MCP server for AI assistants |

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/img/dashboard-dark.png">
  <img src="site/img/dashboard-light.png" alt="The Daak dashboard, with local sample data" width="100%">
</picture>
<p align="center"><sub>The dashboard, with local sample data</sub></p>

<details>
<summary><b>Run it locally</b></summary>

<br>

Nothing leaves your machine: mail lands in a fake receiving server.

```bash
docker compose up -d                              # Postgres
cp .env.example .env                              # fill the two keys with: cargo run -- gen-secret
(cd web && npm ci && npm run build)               # dashboard
cargo run -- sink &                               # fake receiving server
cargo run -- user-add you@example.com --operator  # prints a link to set your password
cargo run -- serve                                # http://127.0.0.1:8080
```

</details>

[Overview](docs/OVERVIEW.md) · [API](docs/API.md) · [Deploy](docs/DEPLOY.md) · [Brand](docs/BRAND.md)
