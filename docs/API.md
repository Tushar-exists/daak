# Daak API reference

Daak is an email sending service. You send mail through an HTTP API (or SMTP submission); Daak signs it
with your domain's DKIM key, delivers it straight to the recipients' mail servers, retries temporary failures,
handles bounces, complaints and unsubscribes, and reports every outcome through an event feed and webhooks.

This document covers the public `/v1` API. Machine-readable spec: [`openapi.yaml`](openapi.yaml).
Official clients: [`sdks/python`](../sdks/python) and [`sdks/typescript`](../sdks/typescript).

Contents

1. [Basics](#1-basics): base URL, authentication, idempotency, errors, limits
2. [Message lifecycle](#2-message-lifecycle): states, lanes, retries, suppressions
3. [Sending](#3-sending): `POST /v1/messages`, `/v1/messages/batch`, `/v1/broadcasts`
4. [Activity](#4-activity): messages, events, stats, broadcasts
5. [Templates](#5-templates)
6. [Domains](#6-domains)
7. [Account](#7-account): `me`, API keys, suppressions, billing
8. [Webhooks](#8-webhooks)
9. [Reconciling with the event feed](#9-reconciling-with-the-event-feed)
10. [SMTP submission](#10-smtp-submission)
11. [MCP (AI assistants)](#11-mcp-ai-assistants)
12. [Unsubscribe and tracking](#12-unsubscribe-and-tracking)
13. [Domain setup (DNS)](#13-domain-setup-dns)
14. [Other endpoints](#14-other-endpoints)

---

## 1. Basics

### Base URL

Each Daak deployment has its own base URL (the operator's `PUBLIC_BASE_URL`). The examples use
`https://api.daak.example`:

```bash
export DAAK=https://api.daak.example
export DAAK_API_KEY=sq_...
```

- Requests and responses are JSON (`Content-Type: application/json`). Send that header on every request with a body.
- Times are RFC 3339 in UTC, e.g. `2026-12-18T10:15:00.123456Z`. Dates (`2026-12-18`) are UTC days.
- Message, broadcast, template, domain, key and webhook ids are UUIDs. Event ids and webhook-delivery ids are
  integers that only increase.
- Fields you send that the API doesn't know are ignored.

### Authentication

Every `/v1` call needs an API key as a bearer token:

```
Authorization: Bearer sq_3f9c0d...
```

Keys start with `sq_`. Create and revoke them with [`/v1/api-keys`](#api-keys) or in the dashboard. The full key
is shown once, at creation; Daak stores only a hash. A missing, malformed or revoked key gets
`401 {"error": "missing or invalid API key"}`.

An account that is paused or still under review can authenticate and read, but sends with a live key are refused
with `403` (`account paused; contact support` / `account under review; sending opens once it is approved`).

### Test mode

Create a **test key** (`POST /v1/api-keys` with `{"test": true}`, or the switch in the dashboard). Test keys
start with `sq_test_` and behave exactly like live keys, except that nothing is ever delivered:

- Every message is finished on the spot. The recipient decides the outcome: an address starting with `bounce`
  (for example `bounce@example.com`) hard-bounces with `550 5.1.1`, one starting with `complain` is sent and
  then complains, anything else is sent with `250 2.0.0`. Suppressed addresses are still dropped.
- Messages, events and webhook payloads carry `"test": true`, so you can build and check your webhook handler.
  Stats and the daily counts in `/v1/me` leave test traffic out.
- Test sends use no quota, broadcasts are never held for review, and the `from` domain only has to be added,
  not verified.
- They work while your account is still under review, so you can integrate before approval.
- Test keys work over the HTTP API and MCP, not SMTP submission.
- Simulated bounces and complaints never touch your real suppression list.

### Idempotency

`POST /v1/messages`, `POST /v1/messages/batch` and `POST /v1/broadcasts` accept an `Idempotency-Key` header
(any string you choose, e.g. `order-1042-receipt`). Use one on every send so a retry after a timeout or network
error can never send twice.

| Situation | Result |
|---|---|
| New key | Request is processed normally (`202`) and the key is stored with it. |
| Same key, byte-identical body | The original messages are returned with `200` instead of `202`. Nothing new is queued and no quota is used. `state` shows each message's current state; `detail` is `null`. |
| Same key, different body | `409 {"error": "Idempotency-Key reused with a different request"}` |
| Same key while the first request is still running | `409 {"error": "request with this Idempotency-Key is in progress"}`; retry shortly. |

Notes

- "Same body" means the same bytes (SHA-256 of the raw request body). Re-serializing JSON with a different
  key order or spacing counts as a different body.
- Keys are scoped to your account. `/v1/messages` and `/v1/messages/batch` share one key space;
  `/v1/broadcasts` has its own. `#` characters are removed from the key.
- Keys live as long as the messages they created (the log retention period, default 365 days).
- On `/v1/messages` and `/v1/messages/batch` the replay lookup comes first: a replay answers from the stored
  messages even if the account or the sending domain has changed since. On `/v1/broadcasts` the request is
  validated first, so a replay of a broadcast that has since become invalid gets that validation error.
- The official SDKs generate a random key per call when you don't pass one and reuse it for that call's retries.

### Errors

Every error under `/v1` (and `/auth`, `/admin`) has a 4xx/5xx status and a JSON body with one field:

```json
{ "error": "`subject` must be 1-998 characters on one line" }
```

| Status | Meaning |
|---|---|
| `400` | Malformed request: a path id that isn't a UUID, an unparseable query parameter, or malformed JSON on the non-sending endpoints. |
| `401` | Missing or invalid API key. |
| `403` | Account paused or under review (sends only). Also `missing X-SMTPIQ-CSRF header` for cookie-authenticated dashboard calls; never for API-key calls. |
| `404` | Not found in your account (`message not found`, `template not found`, ...) or `no such endpoint`. |
| `405` | Method not allowed on this path (empty body). |
| `409` | Conflict: idempotency key reuse, duplicate template name or domain, deleting a domain that has sent mail, deleting a global suppression. |
| `413` | Request body over the size limit. |
| `415` | Missing `Content-Type: application/json` on an endpoint that takes a JSON body (the three sending endpoints don't require it). |
| `422` | Validation failed; `error` says what to fix. On the sending endpoints malformed JSON is also `422` (`invalid JSON: ...`); on other endpoints a missing or wrongly typed field is `422`. |
| `429` | Rate limit (`Retry-After` header present) or daily quota (no `Retry-After`). See [Limits](#limits). |
| `500` | `{"error": "internal error"}`. Safe to retry sends that carry an `Idempotency-Key`. |
| `502` | Domain verification could not complete its DNS lookups (`DNS lookup failed, try again: ...`). |

In batch sends the error names the failing entry: `messages[3]: "bob@" is not a valid address`.

### Limits

| What | Limit |
|---|---|
| Request rate | Per API key: 50 requests/second sustained, bursts up to 250 (operator-configurable). Over it: `429 {"error": "rate limit: 50 requests per second"}` with `Retry-After: <seconds>`. |
| Daily quota | Recipients accepted per UTC day, per account (default 1,000; the operator raises it). Each envelope recipient counts, including ones dropped by suppression. Over it: `429 {"error": "daily quota reached: 980 of 1000 used today, this request needs 50"}`, no `Retry-After`; resets at 00:00 UTC. A request that would exceed the quota is rejected whole. |
| Request body | 16 MiB; 64 MiB for `/v1/messages/batch` and `/v1/broadcasts`. |
| Recipients per message | 1 to 50 unique addresses across `to`, `cc`, `bcc` (`to` needs at least one). |
| Messages per batch | 1 to 500. |
| Recipients per broadcast | 1 to 100,000. |
| Subject | 1 to 998 bytes, one line. |
| `text` + `html` | 1 MB (1,048,576 bytes) combined. At least one of them. |
| Attachments | 10 MB (10,485,760 bytes) decoded, in total. |
| Custom headers | 30 per message. |
| `reply_to` | Up to 5 addresses. |
| Display name | Up to 200 characters. |
| `send_at` | At most 30 days ahead. A time in the past means "now". |
| Active API keys | 20 per account. |
| Domains | 20 per account. |
| Active webhooks | 10 per account. |
| Templates | Name 1 to 100 characters, unique per account. |
| Page sizes | `limit` is clamped to the allowed range (never an error): messages 1-500 (default 50), events 1-1000 (default 100), broadcasts 1-100 (default 20), suppressions 1-1000 (default 100). |

### Addresses

Wherever an address is accepted you can write `ann@example.net` or `Ann Lee <ann@example.net>`
(quotes around the name are allowed: `"Lee, Ann" <ann@example.net>`). The address needs a local part, an `@`,
a domain containing a dot, and no whitespace or `<>,;"`. Recipient addresses are compared case-insensitively:
`Ann@Example.net` and `ann@example.net` are the same recipient.

---

## 2. Message lifecycle

A **message** is one email to one envelope recipient. A send to three recipients (`to` + `cc` + `bcc`) creates
three messages with their own ids, states and events; they share content.

### States

| State | Meaning | Final? |
|---|---|---|
| `queued` | Accepted, waiting for its turn (or for `send_at`). | no |
| `held` | Part of a broadcast waiting for operator review (accounts whose broadcasts need review). Becomes `queued` when approved, `cancelled` when rejected or when you cancel the broadcast. | no |
| `sending` | A delivery worker is talking to the recipient's server. | no |
| `deferred` | A temporary failure (4xx reply, connection or DNS error), or waiting for sending capacity; it will be retried. | no |
| `sent` | The recipient's server accepted it (2xx). This is delivery to the server, not to the inbox. | mostly: a later asynchronous bounce turns it into `bounced` |
| `bounced` | Permanently rejected (5xx), or a bounce report arrived after `sent`. See `bounce_kind`. | yes |
| `dropped` | Not sent because the address is suppressed (at intake or just before delivery). | yes |
| `expired` | Temporary failures continued until the lane's lifetime ran out. | yes |
| `cancelled` | Its broadcast was cancelled before it went out, or the broadcast was rejected in review. | yes |

```
             +-----------+
  intake --> |  queued   | <---- held (broadcast approved)
             +-----------+
                  |
                  v
             +-----------+   4xx / network   +-----------+
             |  sending  | ----------------> | deferred  | --> (retry) --> sending
             +-----------+                   +-----------+
               |       |                          |
          2xx  |       | 5xx                      | lifetime over
               v       v                          v
            sent --> bounced                   expired
          (late DSN)

  suppressed at intake or before delivery --> dropped
  broadcast cancelled / rejected          --> cancelled
```

### Events

Every state change worth knowing about is recorded as an **event**. Events are what webhooks deliver and what
[`GET /v1/events`](#get-v1events) lists.

| Event type | When | Extra fields |
|---|---|---|
| `queued` | Message accepted. | |
| `dropped` | Suppressed at intake or before delivery. | `detail`: `suppressed: <reason>` |
| `deferred` | A delivery attempt failed temporarily; another follows. | `detail`: the server's reply or the network/DNS error |
| `sent` | Accepted by the recipient's server. | `smtp_code`, `enhanced_code`, `detail` (the reply) |
| `bounced` | Permanent failure. | `smtp_code`, `enhanced_code`, `bounce_kind`, `detail` |
| `expired` | Retries ran out, or a wait for capacity would pass the lifetime. | `detail`: last failure, or `expired while waiting: <why>` |
| `cancelled` | Its broadcast was cancelled or rejected in review. | `detail`: `broadcast cancelled` or `rejected in review` |
| `complained` | The recipient marked it as spam (feedback loop report). Once per message. | |
| `unsubscribed` | The recipient used the one-click unsubscribe. Once per address. | |
| `opened` | First open (tracking pixel loaded). Once per message. | `detail`: user agent |
| `clicked` | A tracked link was clicked. Every click. | `detail`: `<url> \| <user agent>` |

There are no events for `held` or `sending`; read the message or broadcast to see those.
Waiting for capacity (see below) also emits no event.

`bounce_kind` values:

| `bounce_kind` | Typical reply | Effect |
|---|---|---|
| `bad_mailbox` | `5.1.1` user unknown, `5.1.x` bad address, `5.2.1` disabled, domain has no mail server (null MX / no MX or A) | Address suppressed for **every** sender on Daak (`hard_bounce`). |
| `mailbox_full` | `5.2.2` | Suppressed for every sender after 3 mailbox-full bounces within 30 days. |
| `policy` | `5.7.x`, or replies mentioning spam, blocks, reputation, SPF/DKIM/DMARC | Never suppresses the address (it's a sending-side problem). |
| `other` | Any other permanent failure (e.g. `5.3.4` message too big) | Message bounced; address kept. |

### Lanes

Each message travels in one of two lanes. Ask with `lane`; the response's `lane` tells you what you got.

| | `transactional` | `bulk` (default) |
|---|---|---|
| For | Receipts, password resets, alerts: mail the recipient expects | Newsletters, campaigns, broadcasts |
| Allowed | Only if your account has `transactional_allowed: true` ([`GET /v1/me`](#get-v1me)). Otherwise the message silently goes `bulk`. | Always |
| Priority | Claimed before your bulk mail | After your transactional mail |
| Sending IPs | Dedicated transactional pool | Your account's pool |
| Retry delays after attempt 1, 2, 3, 4, 5+ | 1, 5, 15, 30, 60 minutes, then every 60 | 15, 30, 60, 120 minutes, then every 120 |
| Lifetime (then `expired`) | 24 hours from the send time | 72 hours from the send time |
| `List-Unsubscribe` headers | Not added | Added (one-click), unless you set your own |
| Blocked by `bulk`-scope suppressions (unsubscribes) | No | Yes |

Delivery is fair across accounts: each claim cycle gives every active account an equal share, so another
account's large broadcast never starves yours. Connections to a receiving server are reused for several
messages and commands are pipelined where the server supports it; each message is still its own SMTP
transaction with its own reply.

**Waiting for capacity.** New sending IPs warm up with daily caps per mailbox provider, and providers sometimes
ask senders to slow down. When a message can't go out for those reasons (or because your account was paused
after it was queued) it is set to `deferred` with `last_reply` starting `waiting:`. Waiting does not count as an
attempt and emits no event. The lifetime clock keeps running: if the wait would end after the lifetime, the
message becomes `expired` (`detail: "expired while waiting: <why>"`).

**Crash safety.** A message is never resent after a `sent` was recorded. If the delivery process dies in the
middle of an SMTP conversation, the same signed bytes are delivered again (at-least-once), so in that rare case a
recipient can get a duplicate.

### Suppressions

A suppression blocks an address. Daak checks them when it accepts a message (the message is created
`dropped` with `detail: "suppressed: <reason>"`) and again right before delivery.

| Reason | Created by | Owner | Scope |
|---|---|---|---|
| `hard_bounce` | A `bad_mailbox` bounce | Global (all accounts) | `all` |
| `mailbox_full` | 3 `mailbox_full` bounces in 30 days | Global | `all` |
| `complaint` | Spam complaint from a mailbox provider's feedback loop, or you | Your account | `all` |
| `unsubscribe` | One-click unsubscribe, or you | Your account | `bulk` (one-click) |
| `manual` | You | Your account | your choice |

- Scope `all` blocks both lanes. Scope `bulk` blocks only bulk mail, so receipts still arrive after an unsubscribe.
- Global entries protect the shared sending reputation. You can look them up per address
  ([`GET /v1/suppressions/{email}`](#get-v1suppressionsemail)) but they are not listed in bulk (that would leak
  other accounts' recipients) and you cannot remove them (`409`).
- Accounts whose last 24 hours show more than 5% hard bounces (from 100 attempts) or more than 0.1% complaints
  (from 2 complaints) are paused automatically until the operator reviews them.

---

## 3. Sending

### POST /v1/messages

Sends one message to 1-50 recipients. Returns `202` with one entry per unique envelope recipient.

| Field | Type | Required | Notes |
|---|---|---|---|
| `from` | string | yes | Address or `Name <address>`. Its domain must be a [verified domain](#6-domains) of your account. |
| `to` | string or string[] | yes | At least one address. Shown in the `To` header as written. |
| `cc` | string or string[] | no | Shown in the `Cc` header. |
| `bcc` | string or string[] | no | Never appears in headers. |
| `subject` | string | yes, unless `template_id` | 1-998 bytes, one line. May contain `{{vars}}`. |
| `text` | string | one of `text`/`html`, unless `template_id` | Plain-text body. |
| `html` | string | one of `text`/`html`, unless `template_id` | HTML body. |
| `template_id` | UUID | no | Use a [stored template](#5-templates) instead of `subject`/`text`/`html` (giving both is a `422`). The template's content is copied at intake; editing the template later doesn't change accepted mail. |
| `vars` | object | no | Values for `{{placeholders}}` in subject and bodies. Without `vars` and without `template_id`, placeholders are left as written. See [rendering](#rendering-rules). |
| `reply_to` | string or string[] | no | Up to 5 addresses. |
| `headers` | object of string to string | no | Up to 30 custom headers. Names: 1-76 chars of `A-Z a-z 0-9 -`. Values: up to 998 chars, one line; non-ASCII is encoded for you. Reserved (set by Daak, `422` if given): `From`, `To`, `Cc`, `Bcc`, `Subject`, `Date`, `Message-ID`, `MIME-Version`, `Content-Type`, `Content-Transfer-Encoding`, `DKIM-Signature`, `Feedback-ID`, `X-SMTPIQ-ID`, `Return-Path`, `Received`, `Sender`. Threading headers such as `In-Reply-To` and `References` are allowed. A `List-Unsubscribe` header replaces Daak's own. |
| `attachments` | object[] | no | See [Attachments](#attachments). |
| `lane` | `"transactional"` \| `"bulk"` | no | Default `bulk`. See [Lanes](#lanes). |
| `metadata` | object | no | Your own data (ids, tags). Returned with the message, every event and every webhook. |
| `send_at` | RFC 3339 time | no | Schedule up to 30 days ahead. The lane's lifetime starts at this time. |
| `track` | `{"opens": bool, "clicks": bool}` | no | Overrides your account's tracking defaults (off unless the operator turned them on). |

```bash
curl -X POST $DAAK/v1/messages \
  -H "Authorization: Bearer $DAAK_API_KEY" \
  -H "Content-Type: application/json" \
  -H "Idempotency-Key: order-1042-receipt" \
  -d '{
    "from": "Acme Billing <billing@mail.example.com>",
    "to": "Ann Lee <ann@example.net>",
    "bcc": ["archive@example.com"],
    "reply_to": "Support <help@example.com>",
    "subject": "Your receipt for order {{order.id}}",
    "html": "<p>Hi {{name}}, thanks for your order.</p>",
    "text": "Hi {{name}}, thanks for your order.",
    "vars": { "name": "Ann", "order": { "id": "1042" } },
    "lane": "transactional",
    "metadata": { "order_id": "1042" }
  }'
```

`202 Accepted`

```json
{
  "id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f",
  "state": "queued",
  "lane": "transactional",
  "detail": null,
  "messages": [
    { "id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f", "to": "ann@example.net", "state": "queued", "detail": null },
    { "id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e70", "to": "archive@example.com", "state": "queued", "detail": null }
  ]
}
```

- `messages` has one entry per unique recipient, in `to`, `cc`, `bcc` order. Duplicates (case-insensitive) collapse.
- The top-level `id`, `state` and `detail` repeat the first entry, for the common one-recipient case.
- `state` is `queued` or `dropped`; a dropped entry has `detail` like `"suppressed: unsubscribe"`.
- A replay with the same `Idempotency-Key` returns the same shape with status `200`.
- If the operator enabled the link check, content that links to a domain on the Spamhaus DBL is refused:
  `422 content links to bad.example, which is listed on the Spamhaus DBL` (also for batches and broadcasts).

### POST /v1/messages/batch

Up to 500 different messages in one call. Each entry takes every field of `POST /v1/messages`. All entries are
validated first; if any is invalid nothing is queued and the error names the entry (`messages[1]: ...`). The
quota needed is the sum over all entries.

```bash
curl -X POST $DAAK/v1/messages/batch \
  -H "Authorization: Bearer $DAAK_API_KEY" \
  -H "Content-Type: application/json" \
  -H "Idempotency-Key: digest-2026-12-18" \
  -d '{
    "messages": [
      { "from": "news@mail.example.com", "to": "ann@example.net", "subject": "Your digest", "text": "..." },
      { "from": "news@mail.example.com", "to": ["bo@example.net", "cy@example.net"],
        "subject": "Hello {{team}}", "text": "...", "vars": { "team": "Ops" } }
    ]
  }'
```

`202 Accepted` (`200` on a replay)

```json
{
  "data": [
    { "index": 0, "id": "0193d2c5-0a11-7c2d-8e10-000000000001", "to": "ann@example.net", "state": "queued", "detail": null },
    { "index": 1, "id": "0193d2c5-0a11-7c2d-8e10-000000000002", "to": "bo@example.net", "state": "queued", "detail": null },
    { "index": 1, "id": "0193d2c5-0a11-7c2d-8e10-000000000003", "to": "cy@example.net", "state": "queued", "detail": null }
  ]
}
```

`index` is the position of the entry in `messages`.

### POST /v1/broadcasts

One content, up to 100,000 recipients, each with its own `vars`. Accepted in one call; rendering and signing
happen per recipient at delivery time.

| Field | Type | Required | Notes |
|---|---|---|---|
| `recipients` | object[] | yes | 1-100,000 entries of `{"to": "<address>", "vars": {...}}`. `to` is one address (a name sets the `To` header). `vars` optional, an object. |
| `from`, `subject`, `text`, `html`, `template_id`, `reply_to`, `headers`, `attachments`, `lane`, `metadata`, `send_at`, `track` | | | As in `POST /v1/messages`. `metadata` is shared by every recipient. |

There is no `to`, `cc`, `bcc` or top-level `vars`. Placeholders are always rendered (recipients without `vars`
get empty values). Invalid recipients reject the whole request, naming up to 20 positions:
`invalid recipients at positions [4, 17] (address or vars)`. Duplicate addresses are collapsed (first wins) and
the quota counts unique recipients. Suppressed recipients are created `dropped`.

```bash
curl -X POST $DAAK/v1/broadcasts \
  -H "Authorization: Bearer $DAAK_API_KEY" \
  -H "Content-Type: application/json" \
  -H "Idempotency-Key: launch-2026-12" \
  -d '{
    "from": "Acme News <news@mail.example.com>",
    "subject": "{{first}}, the winter release is here",
    "html": "<p>Hi {{first}},</p><p>...</p>",
    "send_at": "2026-12-20T09:00:00Z",
    "metadata": { "campaign": "winter-release" },
    "track": { "opens": true, "clicks": true },
    "recipients": [
      { "to": "Ann Lee <ann@example.net>", "vars": { "first": "Ann" } },
      { "to": "bo@example.net", "vars": { "first": "Bo" } }
    ]
  }'
```

`202 Accepted` (`200` on a replay)

```json
{
  "id": "6f1c2a9e-3b4d-4e5f-8a7b-9c0d1e2f3a4b",
  "subject": "{{first}}, the winter release is here",
  "from": "Acme News <news@mail.example.com>",
  "total": 2,
  "send_at": "2026-12-20T09:00:00Z",
  "cancelled_at": null,
  "created_at": "2026-12-18T10:15:00.123456Z",
  "review_state": null,
  "counts": { "queued": 2 }
}
```

`counts` maps message state to number of messages. For accounts whose broadcasts need operator review,
`review_state` is `pending` and the counts show `"held": 2` until the broadcast is approved (`approved`) or
rejected (`rejected`); otherwise `review_state` is `null`.

### GET /v1/broadcasts/{id}

The same object as above, with current counts.

### DELETE /v1/broadcasts/{id}

Cancels every message of the broadcast that is still `queued`, `deferred` or `held`: each becomes `cancelled`
and gets a `cancelled` event (`detail: "broadcast cancelled"`). Messages already being delivered finish. A broadcast
still waiting for review gets `review_state: "rejected"`. Calling it again is harmless. Returns `200` with the
broadcast object.

```bash
curl -X DELETE $DAAK/v1/broadcasts/6f1c2a9e-3b4d-4e5f-8a7b-9c0d1e2f3a4b -H "Authorization: Bearer $DAAK_API_KEY"
```

```json
{
  "id": "6f1c2a9e-3b4d-4e5f-8a7b-9c0d1e2f3a4b",
  "subject": "{{first}}, the winter release is here",
  "from": "Acme News <news@mail.example.com>",
  "total": 2,
  "send_at": "2026-12-20T09:00:00Z",
  "cancelled_at": "2026-12-18T11:02:44.501877Z",
  "created_at": "2026-12-18T10:15:00.123456Z",
  "review_state": null,
  "counts": { "cancelled": 2 }
}
```

### Rendering rules

Subjects and bodies can contain `{{placeholders}}`, filled per recipient at delivery time:

- `{{name}}` looks up `vars.name`; spaces inside the braces are ignored (`{{ name }}`).
- Dotted paths reach into objects: `{{user.address.city}}`. (There is no array indexing.)
- Missing or `null` values render as an empty string. Numbers and booleans render as JSON (`42`, `true`);
  objects and arrays render as compact JSON.
- In `html`, values are HTML-escaped (`&`, `<`, `>`, `"`, `'`). In `text` and `subject` they are inserted as-is.
  Line breaks in a value become spaces in the subject.
- An unclosed `{{` is left as written. There are no conditionals, loops or filters.
- Placeholders are rendered when the message has `vars`, uses `template_id`, or is part of a broadcast.
  Otherwise the content is sent exactly as given.
- `{{unsubscribe_url}}` (exactly this spelling) in `text` or `html` always becomes the recipient's one-click
  unsubscribe link, with or without `vars`. It is never click-tracked. Previews show it as `<base URL>/u/preview`.

Preview a stored template with [`POST /v1/templates/{id}/preview`](#post-v1templatesidpreview).

### Attachments

```json
"attachments": [
  { "filename": "invoice.pdf", "content": "JVBERi0xLjQK..." },
  { "filename": "logo.png", "content": "iVBORw0KGgo...", "content_type": "image/png", "content_id": "logo" }
]
```

| Field | Required | Notes |
|---|---|---|
| `filename` | yes | 1-255 characters; no line breaks, `/`, `\` or `"`. |
| `content` | yes | Base64, standard alphabet with padding (RFC 4648 section 4), no line breaks. |
| `content_type` | no | `type/subtype`. Guessed from the extension when omitted (pdf, png, jpg/jpeg, gif, svg, txt, csv, html/htm, ics, zip, json, doc, docx, xls, xlsx), else `application/octet-stream`. |
| `content_id` | no | Makes the attachment inline. Reference it from HTML as `<img src="cid:logo">`. 1-100 printable ASCII characters, no `<` or `>`. |

The decoded total must be at most 10 MB. Attachment content is deleted once the message reaches a final state.

---

## 4. Activity

### GET /v1/messages

Your messages, newest first.

| Query | Notes |
|---|---|
| `state` | One of the [states](#states). Anything else is `422`. |
| `to` | Exact recipient address (case-insensitive). |
| `q` | Recipient contains this text (case-insensitive; `%` and `_` match literally). |
| `broadcast_id` | Messages of one broadcast. |
| `since`, `until` | RFC 3339; `created_at >= since` and `< until`. URL-encode the `+` of an offset. |
| `before` | Message id cursor: pass the previous page's `next_before`. |
| `limit` | 1-500, default 50. |

```bash
curl "$DAAK/v1/messages?state=bounced&limit=2" -H "Authorization: Bearer $DAAK_API_KEY"
```

```json
{
  "data": [
    {
      "id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f",
      "to": "ann@example.net",
      "from": "Acme Billing <billing@mail.example.com>",
      "subject": "Your receipt for order {{order.id}}",
      "state": "bounced",
      "lane": "transactional",
      "broadcast_id": null,
      "attempts": 1,
      "last_reply": "550 5.1.1 The email account that you tried to reach does not exist",
      "metadata": { "order_id": "1042" },
      "source": "api",
      "created_at": "2026-12-18T10:15:00.123456Z",
      "updated_at": "2026-12-18T10:15:02.861204Z"
    }
  ],
  "next_before": null
}
```

- `subject` is the subject as submitted, before placeholders are filled.
- `source` is `api`, `broadcast` or `smtp`.
- `last_reply` is the latest server reply or failure reason (`waiting: ...` while waiting for capacity).
- `next_before` is set when the page is full; `null` means there are no more.

### GET /v1/messages/{id}

One message with its full event trail (oldest first).

```bash
curl $DAAK/v1/messages/0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f -H "Authorization: Bearer $DAAK_API_KEY"
```

```json
{
  "id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f",
  "to": "ann@example.net",
  "from": "Acme Billing <billing@mail.example.com>",
  "subject": "Your receipt for order {{order.id}}",
  "state": "sent",
  "lane": "transactional",
  "broadcast_id": null,
  "attempts": 2,
  "last_reply": "250 2.0.0 OK 1734516902 a1b2c3",
  "metadata": { "order_id": "1042" },
  "source": "api",
  "created_at": "2026-12-18T10:15:00.123456Z",
  "updated_at": "2026-12-18T10:16:03.004417Z",
  "events": [
    { "id": 88120, "type": "queued", "smtp_code": null, "enhanced_code": null, "bounce_kind": null, "detail": null, "at": "2026-12-18T10:15:00.123456Z" },
    { "id": 88131, "type": "deferred", "smtp_code": null, "enhanced_code": null, "bounce_kind": null, "detail": "451 4.7.1 Greylisted, please try again later", "at": "2026-12-18T10:15:01.470021Z" },
    { "id": 88342, "type": "sent", "smtp_code": 250, "enhanced_code": "2.0.0", "bounce_kind": null, "detail": "250 2.0.0 OK 1734516902 a1b2c3", "at": "2026-12-18T10:16:03.004417Z" }
  ]
}
```

`404 {"error": "message not found"}` if the id isn't yours.

### GET /v1/events

Every event of your account in order, for reconciliation and backfill. See
[Reconciling](#9-reconciling-with-the-event-feed).

| Query | Notes |
|---|---|
| `after` | Event id; returns events with a larger id. Default 0 (from the beginning). |
| `type` | One [event type](#events). |
| `limit` | 1-1000, default 100. |

```bash
curl "$DAAK/v1/events?after=88120&limit=2" -H "Authorization: Bearer $DAAK_API_KEY"
```

```json
{
  "data": [
    {
      "id": 88131, "message_id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f", "type": "deferred",
      "to": "ann@example.net", "metadata": { "order_id": "1042" },
      "smtp_code": null, "enhanced_code": null, "bounce_kind": null,
      "detail": "451 4.7.1 Greylisted, please try again later", "at": "2026-12-18T10:15:01.470021Z"
    },
    {
      "id": 88342, "message_id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f", "type": "sent",
      "to": "ann@example.net", "metadata": { "order_id": "1042" },
      "smtp_code": 250, "enhanced_code": "2.0.0", "bounce_kind": null,
      "detail": "250 2.0.0 OK 1734516902 a1b2c3", "at": "2026-12-18T10:16:03.004417Z"
    }
  ],
  "next_after": 88342
}
```

`next_after` is the id of the last event returned, or your `after` when the page is empty (`null` if you gave
no `after` and there are no events). Keep calling with `after=next_after` until `data` is empty.

### GET /v1/stats

Event counts per UTC day and type for the last `days` days (1-90, default 30; today included), plus totals and
rates over the whole range. `accepted` is not an event type: it is the number of recipients counted against your
daily quota that day (API sends, batches, broadcasts and SMTP submissions).

```bash
curl "$DAAK/v1/stats?days=2" -H "Authorization: Bearer $DAAK_API_KEY"
```

```json
{
  "days": [
    { "day": "2026-12-17", "accepted": 1200, "queued": 1200, "sent": 1180, "bounced": 12, "deferred": 40, "opened": 410 },
    { "day": "2026-12-18", "accepted": 300, "queued": 300, "sent": 260, "complained": 1 }
  ],
  "totals": { "accepted": 1500, "queued": 1500, "sent": 1440, "bounced": 12, "deferred": 40, "opened": 410, "complained": 1 },
  "rates": { "delivery": 0.9917, "bounce": 0.0083, "complaint": 0.0007, "open": 0.2847, "click": 0.0, "unsubscribe": 0.0 }
}
```

Each day lists only the keys that occurred. Rates are rounded to 4 decimals and `null` when the
denominator is 0: `delivery = sent / (sent + bounced)`, `bounce = bounced / (sent + bounced)`, and
`complaint`, `open`, `click`, `unsubscribe` are `complained`, `opened`, `clicked`, `unsubscribed` over `sent`.

### GET /v1/broadcasts

Your broadcasts, newest first, with counts.

| Query | Notes |
|---|---|
| `before` | RFC 3339 time cursor: pass the previous page's `next_before` (a `created_at`). |
| `limit` | 1-100, default 20. |

```json
{
  "data": [
    {
      "id": "6f1c2a9e-3b4d-4e5f-8a7b-9c0d1e2f3a4b",
      "subject": "{{first}}, the winter release is here",
      "from": "Acme News <news@mail.example.com>",
      "total": 2,
      "send_at": "2026-12-20T09:00:00Z",
      "cancelled_at": null,
      "created_at": "2026-12-18T10:15:00.123456Z",
      "review_state": null,
      "counts": { "queued": 2 }
    }
  ],
  "next_before": null
}
```

`review_state` is `null` (no review needed), `pending`, `approved` or `rejected`.

---

## 5. Templates

A template is a stored `subject` + `text`/`html` with [placeholders](#rendering-rules). Send it with
`template_id` and `vars`.

### POST /v1/templates

| Field | Type | Required | Notes |
|---|---|---|---|
| `name` | string | yes | 1-100 characters (trimmed), unique in your account (`409 a template with this name exists`). |
| `subject` | string | yes | 1-998 bytes, one line. |
| `text` | string | one of `text`/`html` | |
| `html` | string | one of `text`/`html` | Combined with `text` at most 1 MB. |

```bash
curl -X POST $DAAK/v1/templates \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "name": "welcome", "subject": "Welcome, {{name}}", "html": "<p>Hi {{name}}, your code is <b>{{code}}</b>.</p>" }'
```

`201 Created`

```json
{
  "id": "1d6a3f2e-8c4b-4f0a-9e7d-5b2c1a0f9e8d",
  "name": "welcome",
  "subject": "Welcome, {{name}}",
  "text": null,
  "html": "<p>Hi {{name}}, your code is <b>{{code}}</b>.</p>",
  "created_at": "2026-12-18T10:20:00.000000Z",
  "updated_at": "2026-12-18T10:20:00.000000Z"
}
```

### GET /v1/templates

`{"data": [template, ...]}`, sorted by name.

### GET /v1/templates/{id}

One template, or `404 {"error": "template not found"}`.

### PUT /v1/templates/{id}

Replaces the template; takes the same body as create (all fields; omitted `text`/`html` become `null`).
Returns the updated template. Mail already accepted keeps the content it was sent with.

### DELETE /v1/templates/{id}

`204 No Content`.

### POST /v1/templates/{id}/preview

Renders the template with sample `vars` exactly as delivery would, without tracking or signing.

```bash
curl -X POST $DAAK/v1/templates/1d6a3f2e-8c4b-4f0a-9e7d-5b2c1a0f9e8d/preview \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "vars": { "name": "<Ann>", "code": 42 } }'
```

```json
{ "subject": "Welcome, <Ann>", "text": null, "html": "<p>Hi &lt;Ann&gt;, your code is <b>42</b>.</p>" }
```

The body must be JSON (`{}` is fine); `vars` is optional.

### POST /v1/templates/preview

Renders content that isn't saved yet, the same way. Body: `subject` (required), `text`, `html` (combined at most
1 MB), `vars`. Response: `{"subject", "text", "html"}` as above.

```bash
curl -X POST $DAAK/v1/templates/preview \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "subject": "Hi {{name}}", "html": "<a href=\"{{unsubscribe_url}}\">Unsubscribe</a>", "vars": { "name": "Ann" } }'
```

```json
{ "subject": "Hi Ann", "text": null, "html": "<a href=\"https://api.daak.example/u/preview\">Unsubscribe</a>" }
```

---

## 6. Domains

You can only send from domains you have registered and verified. Registering a domain generates its DKIM key
and the DNS records to publish; verification checks them. Setup is walked through in
[Domain setup](#13-domain-setup-dns).

### POST /v1/domains

```bash
curl -X POST $DAAK/v1/domains \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "name": "mail.example.com" }'
```

`name` is lowercased and a trailing dot removed. `422` if it isn't a valid domain name, `409` if it is already
registered (by any account), `422` after 20 domains.

`201 Created`

```json
{
  "id": "9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d",
  "name": "mail.example.com",
  "verified": false,
  "verified_at": null,
  "checks": {},
  "last_checked_at": null,
  "tracking_host": null,
  "tracking_verified": false,
  "records": [
    { "purpose": "dkim", "type": "TXT", "host": "sq202612._domainkey.mail.example.com",
      "value": "v=DKIM1; k=rsa; p=MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA..." },
    { "purpose": "return_path", "type": "MX", "host": "bounce.mail.example.com",
      "value": "mx.daak.example", "priority": 10 },
    { "purpose": "return_path_spf", "type": "TXT", "host": "bounce.mail.example.com",
      "value": "v=spf1 include:_spf.daak.example -all" },
    { "purpose": "dmarc", "type": "TXT", "host": "_dmarc.mail.example.com",
      "value": "v=DMARC1; p=none; rua=mailto:dmarc@mail.example.com",
      "note": "only if the domain (or its parent) has no DMARC record yet" }
  ]
}
```

### GET /v1/domains

`{"data": [domain, ...]}`, oldest first.

### GET /v1/domains/{id}

One domain.

### POST /v1/domains/{id}/verify

Looks up the four records now and stores the result. `verified` becomes `true` when all checks pass.

```bash
curl -X POST $DAAK/v1/domains/9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d/verify -H "Authorization: Bearer $DAAK_API_KEY"
```

```json
{
  "id": "9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d",
  "name": "mail.example.com",
  "verified": true,
  "verified_at": "2026-12-18T10:40:12.338120Z",
  "checks": { "dkim": true, "return_path_mx": true, "return_path_spf": true, "dmarc": true },
  "last_checked_at": "2026-12-18T10:40:12.338120Z",
  "tracking_host": null,
  "tracking_verified": false,
  "records": [ "..." ]
}
```

`502` if a DNS lookup failed (try again); a record that simply isn't there yet is a `false` check, not an error.

### PATCH /v1/domains/{id}

Sets or clears the domain's tracking host (see [Tracking host](#tracking-host-optional)). Body:
`{"tracking_host": "links.mail.example.com"}`, or `{"tracking_host": null}` to remove it.

- The host must be a subdomain of the domain (`422` otherwise) and not used by another account
  (`409 this tracking host is already in use`).
- Saving resets `tracking_verified` and re-runs all DNS checks right away; the response is the domain, with a
  `tracking` record in `records` and `checks.tracking`. `502 saved, but the DNS check failed; try verify again`
  means the host was saved but the lookups failed.

```bash
curl -X PATCH $DAAK/v1/domains/9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "tracking_host": "links.mail.example.com" }'
```

```json
{
  "id": "9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d",
  "name": "mail.example.com",
  "verified": true,
  "verified_at": "2026-12-18T10:40:12.338120Z",
  "checks": { "dkim": true, "return_path_mx": true, "return_path_spf": true, "dmarc": true, "tracking": false },
  "last_checked_at": "2026-12-18T11:05:00.000000Z",
  "tracking_host": "links.mail.example.com",
  "tracking_verified": false,
  "records": [
    "... the four records above ...",
    { "purpose": "tracking", "type": "CNAME", "host": "links.mail.example.com", "value": "api.daak.example",
      "note": "optional: open, click and unsubscribe links use this host once it resolves to us" }
  ]
}
```

### DELETE /v1/domains/{id}

`204`. A domain that has sent mail can't be deleted (`409`; its history is kept).

---

## 7. Account

### GET /v1/me

```json
{
  "id": "4c3b2a19-0f8e-4d7c-b6a5-948372615041",
  "name": "acme",
  "status": "active",
  "pool": "shared",
  "transactional_allowed": true,
  "today": { "queued": 300, "sent": 260, "complained": 1 }
}
```

- `status`: `active`, `pending` (under review: only test keys send), `paused`, `rejected` or `closed`.
- `pool`: the sending IP pool for your bulk mail (`probation` for new accounts, `shared` once trusted).
- `transactional_allowed`: whether `lane: "transactional"` is honoured.
- `today`: event counts since 00:00 UTC.

### API keys

#### POST /v1/api-keys

Optional body: `name` (up to 60 characters) and `test` (`true` for a [test key](#test-mode)). `201 Created`; the
`key` is shown only here.

```json
{ "id": "b1a2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d", "prefix": "sq_3f9c0d1e", "name": "Production", "test": false, "key": "sq_3f9c0d1e..." }
```

`422 at most 20 active API keys` beyond the limit.

#### GET /v1/api-keys

Active and revoked keys, oldest first. Keys themselves are never listed.

```json
{ "data": [ { "id": "b1a2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d", "prefix": "sq_3f9c0d1e", "name": "Production", "test": false, "created_at": "2026-12-18T09:00:00.000000Z", "revoked_at": null } ] }
```

#### DELETE /v1/api-keys/{id}

Revokes the key at once (`204`). Calls with it get `401`. Revoking an already revoked key is fine. You can revoke
the key you are calling with.

### Suppressions

See [Suppressions](#suppressions) for what each reason and scope does.

#### POST /v1/suppressions

| Field | Required | Notes |
|---|---|---|
| `email` | yes | Stored lowercased. |
| `reason` | no | `manual` (default), `unsubscribe` or `complaint`. |
| `scope` | no | `all` (default) or `bulk`. |

Creates or overwrites your entry for the address. `204 No Content`.

```bash
curl -X POST $DAAK/v1/suppressions \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "email": "opted-out@example.net", "reason": "unsubscribe", "scope": "bulk" }'
```

#### GET /v1/suppressions

Your own entries, newest first. Global entries are not listed.

| Query | Notes |
|---|---|
| `before` | RFC 3339 cursor: the previous page's `next_before`. |
| `limit` | 1-1000, default 100. |

```json
{
  "data": [ { "email": "opted-out@example.net", "reason": "unsubscribe", "scope": "bulk", "created_at": "2026-12-18T10:50:00.000000Z" } ],
  "next_before": null
}
```

#### GET /v1/suppressions/{email}

Everything that blocks this address for you, global entries included. URL-encode the address (`+` as `%2B`).

```json
{
  "email": "dead@example.net",
  "suppressed": true,
  "entries": [ { "global": true, "reason": "hard_bounce", "scope": "all", "created_at": "2026-12-01T08:00:00.000000Z" } ]
}
```

#### DELETE /v1/suppressions/{email}

Removes your entry (`204`). `404` if you have none. `409` if only a global entry exists, which can't be removed:
`this address is blocked for every sender because it hard-bounced; it can't be removed` (or `because its mailbox
stayed full`).

### Account lifecycle

**Signing up.** A new account is `pending` until the operator approves it. The owner first confirms their email
through the link Daak sends (`POST /auth/verify` with its token; `POST /auth/verify/resend` sends a new one), and
only confirmed accounts are reviewed. Test keys work the whole time.

**Emails Daak sends to owners:** approval or rejection, sending paused or resumed, 80% of the daily limit used,
the daily limit reached (once a day), and a verified domain whose DNS stopped checking out.

#### GET /v1/account/export

Owners, from the dashboard (session) only. A JSON download of the account: details, team, domains, API keys
(prefixes and names, never secrets), templates, webhooks and the suppression list. Message history isn't included;
page through [`/v1/messages`](#get-v1messages) and [`/v1/events`](#get-v1events) for that.

#### DELETE /v1/account

Owners, from the dashboard only. Body: `{"confirm": "<account name>"}`. Closes the account at once: every API key
is revoked, webhooks are disabled, unsent mail is cancelled, sign-ins stop working and any paid plan is cancelled.
Everything is deleted 30 days later. `200 {"closed": true, "purge_on": "2027-01-17"}`; `422` if the name doesn't
match.

### Billing

Accounts are on a plan; the plan sets the daily quota. Paid plans are Razorpay subscriptions. Billing is only
on when the operator has configured Razorpay (`enabled: false` otherwise, and the operator sets quotas by hand).

| Plan | Price (placeholder) | Daily quota |
|---|---|---|
| `free` | ₹0 | 100 |
| `starter` | ₹799 / month | 2,000 |
| `growth` | ₹2,499 / month | 10,000 |
| `scale` | ₹7,999 / month | 50,000 |

Prices are placeholders: the operator sets them to match the plans created in Razorpay.

#### GET /v1/billing

API key or session.

```json
{
  "enabled": true,
  "plan": "starter",
  "status": "active",
  "daily_quota": 2000,
  "plans": [
    { "id": "free", "name": "Free", "price_inr": 0, "daily_quota": 100, "available": true },
    { "id": "starter", "name": "Starter", "price_inr": 799, "daily_quota": 2000, "available": true }
  ]
}
```

- `status`: `null` (never subscribed), `created` (checkout started, not paid yet), `active`, `past_due` (a
  renewal payment failed; the quota stays while Razorpay retries) or `cancelled`.
- `daily_quota`: the quota in force, which an operator may have set differently from the plan's.
- `available`: whether the plan can be bought on this server.

#### POST /v1/billing/checkout

**Dashboard session of an account owner only** (API keys and members get `401`/`403`: a key must not be able
to change what the account pays). Body `{"plan": "growth"}`. Returns `{"short_url", "subscription_id"}`: send
the owner to `short_url`, Razorpay's hosted payment page. The plan and quota change when Razorpay confirms the
payment (usually seconds), not when this call returns.

- `422`: unknown plan, `free`, or a plan not available on this server.
- `409`: billing is not set up, or the account already has an active subscription (cancel it first).
- `502`: Razorpay refused or could not be reached; nothing changed.

Starting a new checkout while an earlier one is still unpaid cancels the earlier one at Razorpay.

#### POST /v1/billing/cancel

Owner session only, no body. An active subscription is cancelled at the end of the current billing period
(`{"cancelled": true, "at_cycle_end": true}`); an unpaid or past-due one is cancelled now. The account moves to
`free` (100 a day) when Razorpay reports the subscription cancelled. `409` when there is nothing to cancel.

#### POST /billing/razorpay/webhook

Razorpay's callback, not for API clients. Requests must carry `X-Razorpay-Signature` (hex HMAC-SHA256 of the
raw body with the webhook secret; `400` otherwise) and `X-Razorpay-Event-Id`; each event id is applied once.
`subscription.activated`, `.charged` and `.resumed` set the plan and quota; `.pending` marks it `past_due`;
`.halted`, `.cancelled`, `.completed` and `.paused` move the account to `free`. Events for a subscription that
is not the account's current one are recorded and ignored.

---

## 8. Webhooks

Webhooks push every [event](#events) to your HTTPS endpoint as it happens.

### POST /v1/webhooks

| Field | Required | Notes |
|---|---|---|
| `url` | yes | `https://`, public host. Private, loopback and link-local addresses, `localhost`, `*.localhost` and `*.internal` are refused, also when a public name resolves to a private address at delivery time. |
| `events` | no | Event types to receive (`queued`, `sent`, `deferred`, `bounced`, `dropped`, `expired`, `cancelled`, `unsubscribed`, `complained`, `opened`, `clicked`). Empty or omitted: all. |

```bash
curl -X POST $DAAK/v1/webhooks \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "url": "https://hooks.example.com/daak", "events": ["sent", "bounced", "complained", "unsubscribed"] }'
```

`201 Created`; store the `secret`, it is shown only here (and on rotation).

```json
{
  "id": "e7d6c5b4-a392-4817-a6b5-c4d3e2f1a0b9",
  "url": "https://hooks.example.com/daak",
  "events": ["sent", "bounced", "complained", "unsubscribed"],
  "secret": "whsec_kq0wJ8m2...base64..."
}
```

`422` for a bad URL, an unknown event type, or more than 10 active webhooks.

### GET /v1/webhooks

```json
{
  "data": [
    { "id": "e7d6c5b4-a392-4817-a6b5-c4d3e2f1a0b9", "url": "https://hooks.example.com/daak",
      "events": ["sent", "bounced", "complained", "unsubscribed"], "failing_since": null, "disabled_at": null }
  ]
}
```

`failing_since` is when the current run of failed deliveries began; `disabled_at` is set when Daak gave up on
the endpoint (see [Retries](#retries-and-disabling)).

### DELETE /v1/webhooks/{id}

`204`. Pending deliveries to it are dropped.

### PATCH /v1/webhooks/{id}

Changes an endpoint. Every field is optional; omitted fields stay as they are.

| Field | Notes |
|---|---|
| `url` | New URL, same rules as on create. |
| `events` | New event filter; `[]` means all events. |
| `enabled` | `true` re-enables a disabled endpoint and clears `failing_since` (`422` if you already have 10 active webhooks); `false` disables it. |

```bash
curl -X PATCH $DAAK/v1/webhooks/e7d6c5b4-a392-4817-a6b5-c4d3e2f1a0b9 \
  -H "Authorization: Bearer $DAAK_API_KEY" -H "Content-Type: application/json" \
  -d '{ "enabled": true, "events": [] }'
```

```json
{ "id": "e7d6c5b4-a392-4817-a6b5-c4d3e2f1a0b9", "url": "https://hooks.example.com/daak",
  "events": [], "failing_since": null, "disabled_at": null }
```

Events that happened while the endpoint was disabled are not delivered afterwards; backfill them from
[`GET /v1/events`](#get-v1events).

### POST /v1/webhooks/{id}/rotate

Issues a new secret. For the next 24 hours every delivery carries two signatures, one per secret, so you can
deploy the new secret without dropping events. Rotation also re-enables a disabled endpoint.

```json
{ "id": "e7d6c5b4-a392-4817-a6b5-c4d3e2f1a0b9", "secret": "whsec_Zp3...new..." }
```

### POST /v1/webhooks/{id}/test

Sends a signed test event to the endpoint right now and reports the result (`200` either way).

```json
{ "delivered": false, "error": "endpoint answered 401 Unauthorized" }
```

The test payload is `{"type": "webhook.test", "created_at": "...", "data": {}}` with a `webhook-id` of
`test_<hex>`. It is signed with the current secret only.

### GET /v1/webhooks/{id}/deliveries

The latest 100 deliveries to this endpoint, newest first, for debugging.

```json
{
  "data": [
    { "id": 5012, "event_id": 88342, "event_type": "sent", "status": "delivered", "attempts": 1,
      "last_error": null, "next_try_at": "2026-12-18T10:18:03.120000Z", "created_at": "2026-12-18T10:16:03.004417Z" },
    { "id": 5011, "event_id": 88340, "event_type": "bounced", "status": "pending", "attempts": 2,
      "last_error": "endpoint answered 503 Service Unavailable", "next_try_at": "2026-12-18T10:21:00.000000Z",
      "created_at": "2026-12-18T10:15:55.000000Z" }
  ]
}
```

`status` is `pending`, `delivered` or `failed` (retries exhausted).

### Payload

Each delivery is a `POST` with `Content-Type: application/json`, `User-Agent: Daak-Webhooks/1` and a JSON
body:

```json
{
  "type": "message.bounced",
  "created_at": "2026-12-18T10:15:02.861204Z",
  "data": {
    "message_id": "0193d2c4-5f1a-7b3e-9c40-1a2b3c4d5e6f",
    "to": "ann@example.net",
    "broadcast_id": null,
    "metadata": { "order_id": "1042" },
    "smtp_code": 550,
    "enhanced_status": "5.1.1",
    "bounce_kind": "bad_mailbox",
    "detail": "550 5.1.1 The email account that you tried to reach does not exist"
  }
}
```

- `type` is `message.` + the [event type](#events) (`message.sent`, `message.opened`, ...), or `webhook.test`.
- `created_at` is when the event happened (not when it was delivered).
- `data.enhanced_status` holds the same value that the REST API calls `enhanced_code`.
- The event id is in the `webhook-id` header: `evt_<event id>`, the same id `GET /v1/events` uses.

### Headers and signature

Daak signs deliveries following the [Standard Webhooks](https://www.standardwebhooks.com/) specification:

| Header | Value |
|---|---|
| `webhook-id` | `evt_<event id>`. The same on every retry of the event: use it to de-duplicate. |
| `webhook-timestamp` | Unix seconds when this attempt was signed. |
| `webhook-signature` | `v1,<base64 HMAC-SHA256>`. During the 24 hours after a rotation, two entries separated by a space. |

To verify:

1. Take the secret after the `whsec_` prefix and base64-decode it: that is the HMAC key.
2. Build the signed content `{webhook-id}.{webhook-timestamp}.{raw body}` from the header values and the body
   bytes exactly as received (don't parse and re-serialize the JSON).
3. Compute HMAC-SHA256 and base64-encode it (standard alphabet, padded).
4. Accept if any `v1,` entry in `webhook-signature` matches, using a constant-time comparison.
5. Reject if `webhook-timestamp` is more than 5 minutes away from your clock (replay protection).

Python (standard library):

```python
import base64, hashlib, hmac, time

def verify(body: bytes, headers, secret: str, tolerance: int = 300) -> bool:
    msg_id, ts, sigs = headers["webhook-id"], headers["webhook-timestamp"], headers["webhook-signature"]
    if not ts.isdigit() or abs(time.time() - int(ts)) > tolerance:
        return False
    key = base64.b64decode(secret.removeprefix("whsec_"))
    mac = hmac.new(key, f"{msg_id}.{ts}.".encode() + body, hashlib.sha256).digest()
    expected = base64.b64encode(mac).decode()
    return any(
        version == "v1" and hmac.compare_digest(sig, expected)
        for version, _, sig in (entry.partition(",") for entry in sigs.split(" "))
    )
```

Node.js:

```js
import { createHmac, timingSafeEqual } from "node:crypto";

// body: the raw request body as a Buffer (e.g. express.raw({ type: "application/json" }))
export function verify(body, headers, secret, tolerance = 300) {
  const id = headers["webhook-id"], ts = headers["webhook-timestamp"], sigs = headers["webhook-signature"];
  if (!id || !/^\d+$/.test(ts ?? "") || !sigs || Math.abs(Date.now() / 1000 - Number(ts)) > tolerance) return false;
  const key = Buffer.from(secret.replace(/^whsec_/, ""), "base64");
  const expected = createHmac("sha256", key).update(`${id}.${ts}.`).update(body).digest();
  return sigs.split(" ").some((entry) => {
    const [version, sig = ""] = entry.split(",");
    const got = Buffer.from(sig, "base64");
    return version === "v1" && got.length === expected.length && timingSafeEqual(got, expected);
  });
}
```

The SDKs ship this as `smtpiq.webhooks.verify(...)` (Python) and `verifyWebhook(...)` (TypeScript, Web Crypto,
works on edge runtimes). Test vector (from the Standard Webhooks spec, also asserted in Daak's own tests):

```
secret     whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw
webhook-id msg_p5jXN8AQM9LWM0D4loKWxJek
timestamp  1614265330
body       {"test": 2432232314}
signature  v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=
```

### Delivery semantics

- **At least once.** Respond with any `2xx` once you have stored the event. Anything else (including `3xx`;
  redirects are not followed) or no answer within 10 seconds counts as a failure. De-duplicate on `webhook-id`.
- **Order is not guaranteed.** Retries and parallel delivery can reorder events; use the event id (in
  `webhook-id`) or `created_at` to order them, and treat a message's state as the final word.
- Each endpoint gets its own share of delivery capacity, so a slow endpoint doesn't delay your other endpoints.

### Retries and disabling

A failed delivery is retried after 5 seconds, 5 minutes, 30 minutes, 2 hours, 5 hours, 10 hours and 10 hours
(8 attempts over about 28 hours). Then its status becomes `failed`.

If an endpoint keeps failing for 5 days (no successful delivery since `failing_since`), it is disabled
(`disabled_at` is set). While disabled, no new deliveries are created for it: events that happen in that time
are **not** queued for it later. Fix the endpoint, re-enable it with `PATCH /v1/webhooks/{id}` and
`{"enabled": true}` (rotating the secret also re-enables it), and
backfill the gap from [`GET /v1/events`](#get-v1events). A single successful delivery clears `failing_since`.

---

## 9. Reconciling with the event feed

`GET /v1/events` is the source of truth for outcomes. Use it to:

- run without webhooks (poll every few seconds or minutes),
- backfill after your webhook endpoint was down or disabled,
- double-check that you processed everything.

Pattern: store the id of the last event you processed (the cursor), then repeatedly fetch `after=<cursor>`.

```bash
curl "$DAAK/v1/events?after=88342&limit=1000" -H "Authorization: Bearer $DAAK_API_KEY"
```

```python
cursor = db.load_cursor() or 0
while True:
    page = client.events.list(after=cursor, limit=1000)
    for event in page["data"]:
        apply(event)                 # idempotent: event ids are unique
        cursor = event["id"]
        db.save_cursor(cursor)
    if not page["data"]:
        break                        # caught up; run again later
```

(`client.iter_events(after=cursor)` in the Python SDK and `client.events.iter({ after })` in TypeScript do this
loop for you.)

- Event ids only grow, so `after` never skips or repeats an event that was already committed.
- Each event carries the message's `to` and `metadata`, so you can match it to your records without another call.
- Messages and events are kept for the deployment's log retention period (default 365 days); `after=0` starts
  at the oldest event still kept. Message bodies, `vars` and attachments are deleted sooner (default 7 days
  after the message is final).
- Webhook deliveries and the feed contain the same events: `webhook-id: evt_88342` is feed event `88342`.

---

## 10. SMTP submission

Apps that can only speak SMTP can submit mail instead of calling the HTTP API.

| Setting | Value |
|---|---|
| Host | The deployment's mail host (ask your operator; e.g. `smtp.daak.example`). |
| Port 587 | STARTTLS (plain connection upgraded with `STARTTLS`). |
| Port 465 | Implicit TLS (TLS from the first byte). |
| Authentication | `AUTH PLAIN` or `AUTH LOGIN`, only after TLS. |
| Username | Anything (ignored). |
| Password | An API key (`sq_...`). |
| Max message size | 10 MB (advertised as `SIZE 10485760`). |
| Max recipients | 100 per message (`RCPT TO`); more get `452 4.5.3 too many recipients`. |

Behaviour

- The `From:` header's address must be on a verified domain of the key's account. The envelope sender
  (`MAIL FROM`) is ignored and replaced by Daak's bounce address.
- Each `RCPT TO` becomes one message with `source: "smtp"`. The reply to `DATA` is
  `250 2.0.0 queued as <id of the first message>`.
- Lane: add the header `X-SMTPIQ-Lane: transactional` (honoured only if your account allows transactional);
  otherwise bulk. Bulk mail gets Daak's one-click `List-Unsubscribe` unless your message already has one.
- The MIME you submit is sent as is, except that `Bcc`, `X-SMTPIQ-Lane` and `X-SMTPIQ-ID` headers are removed.
  Daak adds `DKIM-Signature`, its own `X-SMTPIQ-ID`, `Feedback-ID`, and `Message-ID`/`Date` if missing.
- A message is accepted for all its recipients or for none: if storing fails, the quota is given back and the
  client gets a temporary error.
- Not available over SMTP: templates, `vars`, `metadata`, tracking, `send_at`, idempotency keys.
- Quota and suppressions apply as for the API; events and webhooks work the same.

Replies you may see

| Reply | Meaning |
|---|---|
| `538 5.7.11 encryption required for authentication` | Issue `STARTTLS` (port 587) or use port 465 first. |
| `535 5.7.8 authentication failed` | Wrong key. `535 5.7.8 account paused` if the account can't send. |
| `530 5.7.0 authentication required` | `MAIL FROM` before `AUTH`. |
| `452 4.3.1 daily quota reached: ...` | Daily quota; try again after 00:00 UTC. |
| `550 5.7.1 <reason>` | Rejected, e.g. `sending domain example.org is not set up for this account` or `message has no From header`. |
| `552 5.3.4 message too big` | Over 10 MB. |
| `451 4.3.0 temporary failure, try again` | Server-side problem; retry. |

```bash
# swaks example
swaks --server smtp.daak.example:587 --tls \
  --auth PLAIN --auth-user any --auth-password "$DAAK_API_KEY" \
  --from billing@mail.example.com --to ann@example.net \
  --header "Subject: Test" --header "X-SMTPIQ-Lane: transactional" --body "Hello"
```

---

## 11. MCP (AI assistants)

`POST /mcp` is a Model Context Protocol server (Streamable HTTP, stateless, JSON replies). Assistants such as
Claude, ChatGPT, Cursor and VS Code use it to send mail and read activity. Every tool is a call into `/v1` with
the caller's credential, so quotas, rate limits, validation and idempotency are the API's own.

**With an API key** (Claude Code, Cursor, VS Code, any client that can set a header):

```bash
claude mcp add --transport http smtp-iq https://<your-host>/mcp --header "Authorization: Bearer $DAAK_API_KEY"
```

**With sign-in** (Claude.ai and ChatGPT custom connectors): add `https://<your-host>/mcp` as the connector URL.
An unauthenticated call gets `401` with `WWW-Authenticate: Bearer resource_metadata=...`, and the client runs
OAuth 2.1 on its own:

| Step | Endpoint |
|---|---|
| Discovery | `GET /.well-known/oauth-protected-resource`, `GET /.well-known/oauth-authorization-server` |
| Registration (RFC 7591) | `POST /oauth/register`: redirect URIs must be https, http on loopback, or an app scheme |
| Consent | `GET /oauth/authorize`: the user signs in to the dashboard and approves; PKCE S256 required |
| Token | `POST /oauth/token`: authorization code + verifier; codes last 5 minutes and work once |

The access token is an ordinary API key named "<client> (MCP)", listed on the API keys page. Revoke it there to
disconnect the app. Tokens don't expire, so there is no refresh token.

**Tools**: `get_account`, `send_email`, `send_batch`, `send_broadcast`, `get_broadcast`, `cancel_broadcast`,
`list_messages`, `get_message`, `get_stats`, `list_events`, `list_domains`, `add_domain`, `verify_domain`,
`list_templates`, `create_template`, `preview_template`, `list_suppressions`, `check_suppression`,
`add_suppression`, `remove_suppression`. Send tools take an optional `idempotency_key`. There are no tools for API
keys, webhooks or the team: an assistant can't mint credentials or redirect your events.

API errors come back as tool results with `isError: true` and the API's JSON body, so the assistant sees the reason
(for example an unverified domain or a reached quota).

## 12. Unsubscribe and tracking

### One-click unsubscribe

Every **bulk** message gets these headers (RFC 8058), unless you supplied your own `List-Unsubscribe`:

```
List-Unsubscribe: <https://api.daak.example/u/0193d2c45f1a7b3e9c401a2b3c4d5e6f.4f2a9c...>
List-Unsubscribe-Post: List-Unsubscribe=One-Click
```

Gmail, Yahoo and others show an "Unsubscribe" button that POSTs to that URL. A `GET` (a person opening the link)
shows a confirmation page with one button. Either way, unsubscribing:

- adds a suppression for your account with `reason: "unsubscribe"`, `scope: "bulk"` (transactional mail
  still goes through),
- records an `unsubscribed` event (once per address) that reaches your webhooks.

Transactional messages carry no unsubscribe headers. To show the same link in the body, write
`{{unsubscribe_url}}` in `text` or `html` (API sends, batches and broadcasts, both lanes; not SMTP submissions);
it is never click-tracked. If you set your own `List-Unsubscribe` header, you handle unsubscribes yourself.

### Open and click tracking

Off by default per account (the operator can turn either on for your account); override per message or
broadcast with `"track": {"opens": true, "clicks": true}`. Tracking applies to the HTML body only.

- **Opens**: a 1x1 transparent image is added just before `</body>` (or at the end). Only the first open per
  message is recorded (`opened`, `detail` = user agent). Mail providers that pre-fetch images (Apple Mail
  Privacy Protection, Gmail's image proxy) cause opens that no person made; treat open rates as a rough signal.
- **Clicks**: every `href="http(s)://..."` (in single or double quotes) is rewritten to a signed redirect on
  the Daak host (or your [tracking host](#tracking-host-optional)). `mailto:`, `tel:`, `#anchors` and the
  unsubscribe link are left alone. Every click is
  recorded (`clicked`, `detail` = `<url> | <user agent>`) and redirected with `302`. The target is inside a
  tamper-proof token, so the redirector can't be abused for other URLs.
- Opens and clicks are recorded only for messages in state `sent`.

---

## 13. Domain setup (DNS)

1. Pick a domain you control for sending, ideally a subdomain such as `mail.example.com`, so your main domain's
   reputation and DMARC policy are separate.
2. `POST /v1/domains` with the name. The response lists four records.
3. Publish them at your DNS provider:

| `purpose` | Type | Host | Value | What it does |
|---|---|---|---|---|
| `dkim` | TXT | `sqYYYYMM._domainkey.<domain>` | `v=DKIM1; k=rsa; p=<key>` | Public half of the 2048-bit RSA key Daak signs your mail with. Receivers verify the `DKIM-Signature` with it. The value is long: some DNS providers split it into several strings; that is fine. |
| `return_path` | MX (priority 10) | `bounce.<domain>` | Daak's inbound host | The envelope sender of your mail is `b-<id>-<tag>@bounce.<domain>`; bounce reports come back here, and Daak ties each to its message. |
| `return_path_spf` | TXT | `bounce.<domain>` | `v=spf1 ... -all` | Authorizes Daak's sending IPs for the envelope domain, so SPF passes and aligns (relaxed) with your `From` domain. |
| `dmarc` | TXT | `_dmarc.<domain>` | `v=DMARC1; p=none; rua=mailto:dmarc@<domain>` | Required by Gmail and Yahoo for bulk senders. Publish it only if neither the domain nor a parent has a DMARC record. Tighten `p=` to `quarantine`/`reject` once reports look clean. |

4. `POST /v1/domains/{id}/verify`. `checks` shows each result:

| Check | Passes when |
|---|---|
| `dkim` | A TXT record at the DKIM host has a `p=` value equal to the key (whitespace ignored). |
| `return_path_mx` | `bounce.<domain>` has an MX pointing at Daak's inbound host. |
| `return_path_spf` | `bounce.<domain>` has a `v=spf1` record that contains every `include:`/`ip4:` mechanism of the expected value (the `all` qualifier may differ). |
| `dmarc` | `_dmarc.<domain>` or `_dmarc` of a parent domain has a `v=DMARC1` record. |

`verified` becomes `true` once all four pass; DNS changes can take minutes to hours to be visible, so call
verify again later if needed. Sends from an unverified domain are refused:
`422 sending domain mail.example.com is not verified yet; publish its DNS records and call verify`.

Daak re-checks verified domains every 24 hours. If a record disappears the domain becomes unverified and new
sends from it are refused until it passes again (mail already queued still goes out).

Mail sent through Daak is signed by your domain (`d=<domain>`, which aligns with your `From`) and, if the
operator configured it, additionally by the operator's domain.

### Tracking host (optional)

By default the open pixel, click redirects and unsubscribe links point at Daak's own host. To have them use
a host under your domain instead (links that match the sender look more trustworthy to people and filters):

1. `PATCH /v1/domains/{id}` with `{"tracking_host": "links.mail.example.com"}`. It must be a subdomain of the
   sending domain.
2. Publish the extra record from `records`:

| `purpose` | Type | Host | Value | What it does |
|---|---|---|---|---|
| `tracking` | CNAME | your tracking host | Daak's public host | Routes link traffic to Daak. |

3. Call `POST /v1/domains/{id}/verify`. `checks.tracking` is `true` when the host resolves to the same IPv4
   addresses as Daak's public host (a CNAME or matching A records), and `tracking_verified` becomes `true`.

Once verified, mail from that domain uses `https://<tracking host>` for the open pixel, click links, and the
unsubscribe link in the body (`{{unsubscribe_url}}`) and in the `List-Unsubscribe` header. Daak gets the
HTTPS certificate for the host automatically on first use; there is nothing to upload. The tracking host never
affects sending: an unverified or broken tracking host only means links keep using Daak's own host. It is
re-checked with the other records every 24 hours. Send `{"tracking_host": null}` to stop using it.

---

## 14. Other endpoints

- `GET /healthz`: returns `ok` (no auth). For load balancers.
- `GET /metrics`: Prometheus metrics for the operator; needs the operator's metrics token.
- `/u/{token}`, `/o/{token}`, `/c/{token}`: unsubscribe, open pixel and click redirect links inside sent mail.
- **Dashboard-only** (cookie session, not API keys, not covered by the SDKs and subject to change):
  `/auth/*` (sign-up, login, logout, password reset, invitations; `POST /auth/profile {name}`; `GET /auth/config`
  also returns the SMTP submission settings `smtp {host, starttls_port, tls_port}`; the tenant in `GET /auth/me`
  includes `pause_reason`), `/v1/team` and `/v1/team/{id}` (team members
  and invitations), and `/admin/*` (operator console: tenants, broadcast reviews, IPs, queue, abuse reports).
  The `/v1` account endpoints above also accept the dashboard session cookie; cookie-authenticated writes must
  send an `X-SMTPIQ-CSRF` header.
