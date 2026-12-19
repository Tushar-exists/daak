# smtpiq (TypeScript / JavaScript)

Official client for the Daak email API. Zero runtime dependencies; uses the global `fetch`, so it runs on
Node 18+, Deno, Bun and edge runtimes (Cloudflare Workers, Vercel Edge). ESM with type declarations.
The full API reference is in [`docs/API.md`](../../docs/API.md).

```bash
cd sdks/typescript && npm install && npm run build   # then depend on this folder
```

## Send

```ts
import { Client, attachment } from "smtpiq";

const client = new Client({ apiKey: "sq_...", baseUrl: "https://api.smtpiq.example" });
// or set SMTPIQ_API_KEY / SMTPIQ_BASE_URL (Node) and call new Client()

const resp = await client.messages.send({
  from: "Acme <billing@mail.example.com>",
  to: "ann@example.net",
  subject: "Your invoice {{number}}",
  html: "<p>Hi {{name}}, your invoice is attached.</p>",
  vars: { name: "Ann", number: "INV-1042" },
  attachments: [attachment("invoice.pdf", pdfBytes)],
  lane: "transactional",
  metadata: { order_id: "1042" },
});
console.log(resp.id, resp.state); // "queued", or "dropped" if the address is suppressed
```

Field names are the API's own (`from`, `to`, `send_at`, ...). `send_at` also accepts a `Date`.

## Idempotency and retries

`messages.send`, `messages.batch` and `broadcasts.create` always send an `Idempotency-Key`: yours
(`{ idempotencyKey: "order-1042-receipt" }`) or a random UUID generated per call and reused for that call's
retries, so a retry never sends twice.

Retries (default `maxRetries: 2`, exponential backoff with jitter) happen on connection errors, `5xx`, and
`429` with `Retry-After` (the per-key rate limit; waits up to 60 s). A `429` without `Retry-After` is the daily
quota and is thrown at once. POSTs that are unsafe to repeat (creating templates, domains, keys, webhooks;
rotating or testing a webhook) are never retried.

## Errors

Every error extends `SmtpIqError` (`status`, `message`, `body`, `headers`): `AuthenticationError` (401),
`PermissionDeniedError` (403), `ValidationError` (400/415/422), `NotFoundError` (404), `ConflictError` (409),
`RateLimitError` (429, `retryAfter` in seconds or `null` for the daily quota) and `APIConnectionError`
(no HTTP answer; `status` undefined).

```ts
try {
  await client.messages.send({ ... });
} catch (e) {
  if (e instanceof ValidationError) console.error("fix the request:", e.message);
  else throw e;
}
```

## Reconcile with the event feed

```ts
let cursor = await loadCursor(); // last processed event id, or undefined
for await (const event of client.events.iter({ after: cursor })) {
  await handle(event);
  await saveCursor(event.id);
}
```

## Verify webhooks

`verifyWebhook` uses Web Crypto (`crypto.subtle`), so it works on edge runtimes.

```ts
import { verifyWebhook, WebhookVerificationError } from "smtpiq";

export default {
  async fetch(request: Request, env: { SMTPIQ_WEBHOOK_SECRET: string }) {
    const body = await request.text(); // the raw body, never re-serialized JSON
    try {
      const event = await verifyWebhook(body, request.headers, env.SMTPIQ_WEBHOOK_SECRET);
      // dedupe on request.headers.get("webhook-id"): deliveries are at-least-once
      await handle(event); // event.type === "message.bounced", event.data.bounce_kind, ...
      return new Response(null, { status: 200 });
    } catch (e) {
      if (e instanceof WebhookVerificationError) return new Response(null, { status: 400 });
      throw e;
    }
  },
};
```

In Express, read the body with `express.raw({ type: "application/json" })` and pass `req.body` (a Buffer)
and `req.headers`.

## Everything else

```ts
client.me();
client.messages.get(id); client.messages.list({ state: "bounced", q: "example.net", limit: 100, before });
client.messages.batch([{ ... }, { ... }]);
client.broadcasts.create({ from, subject, html, recipients: [{ to, vars }] });
client.broadcasts.get(id); client.broadcasts.list(); client.broadcasts.cancel(id);
client.events.list({ after: 0, type: "bounced", limit: 1000 });
client.stats.get({ days: 30 });
client.templates.create({ name, subject, html }); .list(); .get(id); .update(id, {...}); .delete(id); .preview(id, vars); .previewDraft({ subject, html, vars });
client.domains.create("mail.example.com"); .list(); .get(id); .verify(id); .update(id, { tracking_host: "links.mail.example.com" }); .delete(id);
client.apiKeys.create(); .list(); .revoke(id);
client.suppressions.add({ email, scope: "bulk" }); .list(); .get(email); .delete(email);
client.webhooks.create({ url, events: ["bounced", "complained"] }); .list(); .update(id, { enabled: true }); .delete(id); .rotate(id); .test(id); .deliveries(id);
```

## Tests

```bash
npm install && npm run build && npm test
```

Tests compile with `tsc` and run under `node --test` against a local `node:http` mock; no network access.
