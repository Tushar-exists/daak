<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg">
    <img src="docs/assets/hero-light.svg" alt="Daak: your mail, straight to the inbox. The email API with its own delivery engine." width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/Tushar-exists/daak/actions/workflows/ci.yml"><img src="https://github.com/Tushar-exists/daak/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/status-pre--launch-c8371d?style=flat-square" alt="Status: pre-launch">
  <img src="https://img.shields.io/badge/API%20·%20SMTP%20·%20MCP-17140f?style=flat-square" alt="API, SMTP and MCP">
  <img src="https://img.shields.io/badge/built%20in-Rust-17140f?style=flat-square&logo=rust&logoColor=white" alt="Built in Rust">
</p>

<p align="center">
  <b>Daak</b> (डाक, "post") is email sending as a service.<br>
  One API for receipts, alerts and newsletters, delivered by our own engine. No relay in between.
</p>

<p align="center">
  <a href="docs/API.md"><b>API reference</b></a> &nbsp;·&nbsp;
  <a href="sdks/python"><b>Python</b></a> &nbsp;·&nbsp;
  <a href="sdks/typescript"><b>TypeScript</b></a> &nbsp;·&nbsp;
  <a href="docs/OVERVIEW.md"><b>Overview</b></a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/features-dark.svg">
  <img src="docs/assets/features-light.svg" alt="Broadcasts to 100,000 people in one call, IP warmup, signed webhooks, 20 MCP tools for AI assistants, one-click unsubscribe, and test mode" width="100%">
</picture>

## Send an email

<img src="docs/assets/terminal.svg" alt="A message is queued, deferred by a 451 reply, then sent with a 250" width="100%">

## Straight to their server

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/flow-dark.svg">
    <img src="docs/assets/flow-light.svg" alt="App, intake, Postgres queue, DKIM signing, governor, then each mailbox provider. A temporary refusal goes back to the queue and is retried with the same signed bytes." width="100%">
  </picture>
</p>

## See everything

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

## Tests

18 integration suites start a real Postgres database and a fake mail server. One kills the process mid-delivery and checks that every message still arrives. The [overview](docs/OVERVIEW.md#tests) shows how to run them.

---

<p align="center">
  <sub>Daak is an independent product, designed and built by <a href="https://github.com/Tushar-exists">Tushar Kumar Bhushan</a>.<br>
  © 2026 Tushar Kumar Bhushan. All rights reserved. The source is public to read; please ask before reusing it.</sub>
</p>
