import assert from "node:assert/strict";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { after, before, beforeEach, describe, it } from "node:test";

import {
  APIConnectionError,
  AuthenticationError,
  Client,
  ConflictError,
  NotFoundError,
  PermissionDeniedError,
  RateLimitError,
  SmtpIqError,
  ValidationError,
  attachment,
} from "../src/index.js";

interface Recorded {
  method: string;
  path: string;
  headers: IncomingMessage["headers"];
  body: unknown;
}
type Reply = { status: number; body?: unknown; headers?: Record<string, string> };

let server: Server;
let url: string;
let replies: Reply[] = [];
let requests: Recorded[] = [];

const reply = (status: number, body?: unknown, headers?: Record<string, string>) => replies.push({ status, body, headers });

before(async () => {
  server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => {
      const raw = Buffer.concat(chunks).toString();
      requests.push({ method: req.method!, path: req.url!, headers: req.headers, body: raw ? JSON.parse(raw) : undefined });
      const r = replies.shift() ?? { status: 200, body: {} };
      const text = r.body === undefined ? "" : typeof r.body === "string" ? r.body : JSON.stringify(r.body);
      res.writeHead(r.status, { "content-type": typeof r.body === "string" ? "text/plain" : "application/json", ...r.headers });
      res.end(text);
    });
  });
  await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});

after(() => new Promise<void>((r) => server.close(() => r())));

beforeEach(() => {
  replies = [];
  requests = [];
});

const client = (o: { maxRetries?: number } = {}) => new Client({ apiKey: "sq_test", baseUrl: url + "/", maxRetries: o.maxRetries ?? 2 });
const SEND_OK = {
  id: "m1",
  state: "queued",
  lane: "bulk",
  detail: null,
  messages: [{ id: "m1", to: "ann@example.net", state: "queued", detail: null }],
};
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

describe("requests", () => {
  it("sends a message with auth, JSON body and a generated idempotency key", async () => {
    reply(202, SEND_OK);
    const r = await client().messages.send({
      from: "Acme <hi@example.com>",
      to: "ann@example.net",
      subject: "Hi {{name}}",
      text: "Hello",
      vars: { name: "Ann" },
      send_at: new Date("2026-12-20T09:30:00Z"),
    });
    assert.equal(r.state, "queued");
    const q = requests[0];
    assert.equal(q.method, "POST");
    assert.equal(q.path, "/v1/messages");
    assert.equal(q.headers.authorization, "Bearer sq_test");
    assert.equal(q.headers["content-type"], "application/json");
    assert.match(String(q.headers["idempotency-key"]), UUID);
    assert.deepEqual((q.body as Record<string, unknown>).send_at, "2026-12-20T09:30:00.000Z");
    assert.equal((q.body as Record<string, unknown>).from, "Acme <hi@example.com>");
  });

  it("passes an explicit idempotency key", async () => {
    reply(200, SEND_OK);
    await client().messages.send({ from: "a@example.com", to: "b@example.net", subject: "S", text: "t" }, { idempotencyKey: "order-42" });
    assert.equal(requests[0].headers["idempotency-key"], "order-42");
  });

  it("routes every resource method", async () => {
    const c = client();
    const calls: [() => Promise<unknown>, string, string, unknown][] = [
      [() => c.me(), "GET", "/v1/me", undefined],
      [() => c.messages.get("m1"), "GET", "/v1/messages/m1", undefined],
      [() => c.messages.list({ state: "bounced", to: "a+b@example.net", limit: 10 }), "GET", "/v1/messages?state=bounced&to=a%2Bb%40example.net&limit=10", undefined],
      [() => c.messages.batch([{ from: "a@example.com", to: "b@example.net", subject: "S", text: "t" }]), "POST", "/v1/messages/batch",
        { messages: [{ from: "a@example.com", to: "b@example.net", subject: "S", text: "t" }] }],
      [() => c.broadcasts.create({ from: "a@example.com", subject: "S", text: "t", recipients: [{ to: "c@example.net", vars: { n: 1 } }] }), "POST",
        "/v1/broadcasts", { from: "a@example.com", subject: "S", text: "t", recipients: [{ to: "c@example.net", vars: { n: 1 } }] }],
      [() => c.broadcasts.get("b1"), "GET", "/v1/broadcasts/b1", undefined],
      [() => c.broadcasts.list({ limit: 5 }), "GET", "/v1/broadcasts?limit=5", undefined],
      [() => c.broadcasts.cancel("b1"), "DELETE", "/v1/broadcasts/b1", undefined],
      [() => c.events.list({ after: 7, type: "bounced" }), "GET", "/v1/events?after=7&type=bounced", undefined],
      [() => c.stats.get({ days: 7 }), "GET", "/v1/stats?days=7", undefined],
      [() => c.templates.create({ name: "n", subject: "s", text: "t" }), "POST", "/v1/templates", { name: "n", subject: "s", text: "t" }],
      [() => c.templates.list(), "GET", "/v1/templates", undefined],
      [() => c.templates.get("t1"), "GET", "/v1/templates/t1", undefined],
      [() => c.templates.update("t1", { name: "n", subject: "s", html: "<b>x</b>" }), "PUT", "/v1/templates/t1", { name: "n", subject: "s", html: "<b>x</b>" }],
      [() => c.templates.preview("t1", { name: "Ann" }), "POST", "/v1/templates/t1/preview", { vars: { name: "Ann" } }],
      [() => c.templates.delete("t1"), "DELETE", "/v1/templates/t1", undefined],
      [() => c.templates.previewDraft({ subject: "Hi {{n}}", vars: { n: 1 } }), "POST", "/v1/templates/preview", { subject: "Hi {{n}}", vars: { n: 1 } }],
      [() => c.messages.list({ q: "ann" }), "GET", "/v1/messages?q=ann", undefined],
      [() => c.domains.create("mail.example.com"), "POST", "/v1/domains", { name: "mail.example.com" }],
      [() => c.domains.list(), "GET", "/v1/domains", undefined],
      [() => c.domains.get("d1"), "GET", "/v1/domains/d1", undefined],
      [() => c.domains.verify("d1"), "POST", "/v1/domains/d1/verify", undefined],
      [() => c.domains.delete("d1"), "DELETE", "/v1/domains/d1", undefined],
      [() => c.domains.update("d1", { tracking_host: "links.example.com" }), "PATCH", "/v1/domains/d1", { tracking_host: "links.example.com" }],
      [() => c.domains.update("d1", { tracking_host: null }), "PATCH", "/v1/domains/d1", { tracking_host: null }],
      [() => c.apiKeys.create(), "POST", "/v1/api-keys", undefined],
      [() => c.apiKeys.list(), "GET", "/v1/api-keys", undefined],
      [() => c.apiKeys.revoke("k1"), "DELETE", "/v1/api-keys/k1", undefined],
      [() => c.suppressions.add({ email: "a@example.net", scope: "bulk" }), "POST", "/v1/suppressions", { email: "a@example.net", scope: "bulk" }],
      [() => c.suppressions.list({ limit: 2 }), "GET", "/v1/suppressions?limit=2", undefined],
      [() => c.suppressions.get("a+b@example.net"), "GET", "/v1/suppressions/a%2Bb@example.net", undefined],
      [() => c.suppressions.delete("a@example.net"), "DELETE", "/v1/suppressions/a@example.net", undefined],
      [() => c.webhooks.create({ url: "https://hooks.example.com/sq", events: ["sent"] }), "POST", "/v1/webhooks",
        { url: "https://hooks.example.com/sq", events: ["sent"] }],
      [() => c.webhooks.list(), "GET", "/v1/webhooks", undefined],
      [() => c.webhooks.update("w1", { enabled: true, events: [] }), "PATCH", "/v1/webhooks/w1", { enabled: true, events: [] }],
      [() => c.webhooks.rotate("w1"), "POST", "/v1/webhooks/w1/rotate", undefined],
      [() => c.webhooks.test("w1"), "POST", "/v1/webhooks/w1/test", undefined],
      [() => c.webhooks.deliveries("w1"), "GET", "/v1/webhooks/w1/deliveries", undefined],
      [() => c.webhooks.delete("w1"), "DELETE", "/v1/webhooks/w1", undefined],
    ];
    for (const [fn, method, path, body] of calls) {
      reply(200, {});
      await fn();
      const r = requests.at(-1)!;
      assert.deepEqual([r.method, r.path, r.body], [method, path, body], path);
    }
  });

  it("returns undefined for 204", async () => {
    reply(204);
    assert.equal(await client().templates.delete("t1"), undefined);
  });
});

describe("retries", () => {
  it("retries sends on 5xx with the same idempotency key", async () => {
    reply(503, { error: "internal error" });
    reply(500, "oops");
    reply(202, SEND_OK);
    await client().messages.send({ from: "a@example.com", to: "b@example.net", subject: "S", text: "t" });
    const keys = new Set(requests.map((r) => r.headers["idempotency-key"]));
    assert.equal(requests.length, 3);
    assert.equal(keys.size, 1);
  });

  it("honours Retry-After on a rate-limit 429", async () => {
    reply(429, { error: "rate limit: 50 requests per second" }, { "retry-after": "1" });
    reply(200, { data: [], next_before: null });
    const t0 = Date.now();
    await client().messages.list();
    assert.equal(requests.length, 2);
    assert.ok(Date.now() - t0 >= 950, "waited for Retry-After");
  });

  it("does not retry a daily-quota 429", async () => {
    reply(429, { error: "daily quota reached: 1000 of 1000 used today, this request needs 1" });
    await assert.rejects(client().messages.send({ from: "a@example.com", to: "b@example.net", subject: "S", text: "t" }), (e: unknown) => {
      assert.ok(e instanceof RateLimitError);
      assert.equal(e.status, 429);
      assert.equal(e.retryAfter, null);
      return true;
    });
    assert.equal(requests.length, 1);
  });

  it("does not retry non-idempotent POSTs", async () => {
    reply(500, { error: "internal error" });
    await assert.rejects(client().templates.create({ name: "n", subject: "s", text: "t" }), SmtpIqError);
    assert.equal(requests.length, 1);
  });

  it("gives up after maxRetries", async () => {
    reply(502, { error: "DNS lookup failed" });
    reply(502, { error: "DNS lookup failed" });
    await assert.rejects(client({ maxRetries: 1 }).domains.get("d1"), (e: unknown) => e instanceof SmtpIqError && e.status === 502);
    assert.equal(requests.length, 2);
  });

  it("raises APIConnectionError when nothing answers", async () => {
    const dead = createServer();
    await new Promise<void>((r) => dead.listen(0, "127.0.0.1", r));
    const port = (dead.address() as AddressInfo).port;
    await new Promise<void>((r) => dead.close(() => r()));
    const c = new Client({ apiKey: "sq_test", baseUrl: `http://127.0.0.1:${port}`, maxRetries: 0 });
    await assert.rejects(c.me(), (e: unknown) => e instanceof APIConnectionError && e.status === undefined);
  });
});

describe("errors", () => {
  it("maps statuses to typed errors with the server's message", async () => {
    const cases: [number, unknown, new (...a: never[]) => SmtpIqError, string][] = [
      [401, { error: "missing or invalid API key" }, AuthenticationError, "missing or invalid API key"],
      [403, { error: "account paused; contact support" }, PermissionDeniedError, "account paused; contact support"],
      [404, { error: "template not found" }, NotFoundError, "template not found"],
      [409, { error: "Idempotency-Key reused with a different request" }, ConflictError, "Idempotency-Key reused with a different request"],
      [422, { error: "`subject` is required" }, ValidationError, "`subject` is required"],
      [400, "Invalid URL: UUID parsing failed", ValidationError, "Invalid URL: UUID parsing failed"],
    ];
    for (const [status, body, Cls, msg] of cases) {
      reply(status, body);
      await assert.rejects(client().templates.get("t1"), (e: unknown) => {
        assert.ok(e instanceof Cls, `${status}`);
        assert.ok(e instanceof SmtpIqError);
        assert.equal(e.status, status);
        assert.equal(e.message, msg);
        return true;
      });
    }
  });

  it("needs an API key", () => {
    const saved = process.env.SMTPIQ_API_KEY;
    delete process.env.SMTPIQ_API_KEY;
    try {
      assert.throws(() => new Client({ baseUrl: url }), SmtpIqError);
    } finally {
      if (saved !== undefined) process.env.SMTPIQ_API_KEY = saved;
    }
  });
});

describe("events cursor", () => {
  it("follows next_after until caught up", async () => {
    const ev = (id: number) => ({ id, message_id: "m", type: "sent", to: "a@example.net", metadata: {}, smtp_code: 250,
      enhanced_code: "2.0.0", bounce_kind: null, detail: "250 ok", at: "2026-12-18T10:00:00Z" });
    reply(200, { data: [ev(11), ev(12)], next_after: 12 });
    reply(200, { data: [ev(13)], next_after: 13 });
    reply(200, { data: [], next_after: 13 });
    const ids: number[] = [];
    for await (const e of client().events.iter({ after: 10, limit: 2 })) ids.push(e.id);
    assert.deepEqual(ids, [11, 12, 13]);
    assert.deepEqual(requests.map((r) => r.path), ["/v1/events?after=10&limit=2", "/v1/events?after=12&limit=2", "/v1/events?after=13&limit=2"]);
  });
});

describe("helpers", () => {
  it("builds base64 attachments", () => {
    assert.deepEqual(attachment("logo.png", new Uint8Array([0x89, 0x50, 0x4e, 0x47]), { contentId: "logo" }), {
      filename: "logo.png",
      content: "iVBORw==",
      content_id: "logo",
    });
  });
});
