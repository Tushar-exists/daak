# smtpiq (Python)

Official Python client for the Daak email API. Python 3.9+, no dependencies (standard library only).
The full API reference is in [`docs/API.md`](../../docs/API.md).

```bash
pip install ./sdks/python        # from this repository
```

## Send

```python
import smtpiq

client = smtpiq.Client(api_key="sq_...", base_url="https://api.smtpiq.example")
# or set SMTPIQ_API_KEY / SMTPIQ_BASE_URL and call smtpiq.Client()

resp = client.messages.send({
    "from": "Acme <billing@mail.example.com>",
    "to": "ann@example.net",
    "subject": "Your invoice {{number}}",
    "html": "<p>Hi {{name}}, your invoice is attached.</p>",
    "vars": {"name": "Ann", "number": "INV-1042"},
    "attachments": [smtpiq.attachment("invoice.pdf", open("invoice.pdf", "rb").read())],
    "lane": "transactional",
    "metadata": {"order_id": "1042"},
})
print(resp["id"], resp["state"])   # "queued", or "dropped" if the address is suppressed
```

Request bodies are plain dicts with the API's own field names (`"from"`, `"to"`, ...), so anything in the
reference works unchanged. `send_at` also accepts a `datetime` (naive datetimes are taken as UTC).

## Idempotency and retries

`messages.send`, `messages.batch` and `broadcasts.create` always send an `Idempotency-Key`. If you don't pass
one, a random UUID is generated per call and reused for that call's retries, so a retry never sends twice.
Pass your own (`idempotency_key="order-1042-receipt"`) to make the send safe to repeat across processes too.

The client retries (default `max_retries=2`, exponential backoff with jitter) on:

- connection errors and `5xx`,
- `429` that carries `Retry-After` (the per-key request rate limit), waiting the given seconds (up to 60).

It does **not** retry a `429` without `Retry-After` (the daily quota: it resets at 00:00 UTC), any other `4xx`,
or POSTs that are unsafe to repeat (creating templates, domains, API keys, webhooks; rotating or testing a webhook).

## Errors

All errors derive from `smtpiq.SmtpIqError` (`.status`, `.message`, `.body`, `.headers`):

| Class | When |
|---|---|
| `AuthenticationError` | 401, bad or revoked key |
| `PermissionDeniedError` | 403, account paused or under review |
| `ValidationError` | 400, 415, 422 |
| `NotFoundError` | 404 |
| `ConflictError` | 409, duplicates, idempotency key reused with another body, blocked deletes |
| `RateLimitError` | 429; `.retry_after` is seconds, or `None` for the daily quota |
| `APIConnectionError` | no HTTP answer (`.status` is `None`) |

```python
try:
    client.messages.send({...})
except smtpiq.ValidationError as e:
    print("fix the request:", e.message)
except smtpiq.RateLimitError as e:
    print("slow down" if e.retry_after else "daily quota reached")
```

## Reconcile with the event feed

```python
cursor = load_cursor()                     # last event id you processed, or None
for event in client.iter_events(after=cursor):
    handle(event)                          # event["type"], event["message_id"], event["metadata"], ...
    save_cursor(event["id"])
```

`iter_events` follows `next_after` until it is caught up, then stops. Run it on a schedule.

## Verify webhooks

```python
from smtpiq import webhooks, WebhookVerificationError

# Flask example: use the raw body bytes, not re-serialized JSON.
@app.post("/smtpiq/webhooks")
def receive():
    try:
        event = webhooks.verify(request.get_data(), request.headers, secret=os.environ["SMTPIQ_WEBHOOK_SECRET"])
    except WebhookVerificationError:
        return "", 400
    if already_processed(request.headers["webhook-id"]):   # deliveries are at-least-once
        return "", 200
    handle(event)                                          # event["type"] == "message.bounced", ...
    return "", 200
```

`verify` checks the `whsec_` HMAC-SHA256 signature (any of the space-separated `v1,` entries, so it keeps
working during the 24 hours after a secret rotation) and that `webhook-timestamp` is within `tolerance`
seconds (default 300) of now.

## Everything else

```python
client.me()
client.messages.get(id); client.messages.list(state="bounced", q="example.net", limit=100, before=...)
client.messages.batch([{...}, {...}])
client.broadcasts.create({"from": ..., "subject": ..., "html": ..., "recipients": [{"to": ..., "vars": {...}}]})
client.broadcasts.get(id); client.broadcasts.list(); client.broadcasts.cancel(id)
client.events.list(after=0, type="bounced", limit=1000)
client.stats.get(days=30)
client.templates.create(name=..., subject=..., html=...); .list(); .get(id); .update(id, ...); .delete(id); .preview(id, {...}); .preview_draft(subject=..., html=..., vars={...})
client.domains.create("mail.example.com"); .list(); .get(id); .verify(id); .update(id, tracking_host="links.mail.example.com"); .delete(id)
client.api_keys.create(); .list(); .revoke(id)
client.suppressions.add("a@example.net", scope="bulk"); .list(); .get(email); .delete(email)
client.webhooks.create(url, ["bounced", "complained"]); .list(); .update(id, enabled=True); .delete(id); .rotate(id); .test(id); .deliveries(id)
```

## Tests

```bash
cd sdks/python && python3 -m unittest discover
```

Tests run against a local `http.server` mock; no network access.
