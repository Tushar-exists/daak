import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { describe, it } from "node:test";

import { signWebhook, verifyWebhook, WebhookVerificationError } from "../src/index.js";

// Known answer: the Standard Webhooks spec vector, which src/webhooks.rs asserts in `standard_webhooks_signature`.
const SPEC = {
  secret: "whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw",
  id: "msg_p5jXN8AQM9LWM0D4loKWxJek",
  ts: 1614265330,
  body: '{"test": 2432232314}',
  sig: "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=",
};

const SECRET = "whsec_" + Buffer.from(Array.from({ length: 32 }, (_, i) => i)).toString("base64");
const BODY = JSON.stringify({
  type: "message.bounced",
  created_at: "2026-12-18T10:15:00.123456Z",
  data: { message_id: "0193c4a2-0000-7000-8000-000000000001", to: "ann@example.net", broadcast_id: null, metadata: { order: "42" },
    smtp_code: 550, enhanced_status: "5.1.1", bounce_kind: "bad_mailbox", detail: "550 5.1.1 no such user" },
});
const TS = 1797000000;

/** Independent re-implementation of `webhooks::sign` in src/webhooks.rs, using node:crypto. */
function rustSign(secret: string, id: string, ts: number, body: string): string {
  const key = Buffer.from(secret.slice("whsec_".length), "base64");
  return "v1," + createHmac("sha256", key).update(`${id}.${ts}.`).update(body).digest("base64");
}

const headers = (sig: string, id = "evt_1042", ts: number | string = TS) => ({ "Webhook-Id": id, "Webhook-Timestamp": String(ts), "Webhook-Signature": sig });

describe("verifyWebhook", () => {
  it("matches the spec known-answer vector", async () => {
    assert.equal(await signWebhook(SPEC.secret, SPEC.id, SPEC.ts, SPEC.body), SPEC.sig);
    assert.equal(rustSign(SPEC.secret, SPEC.id, SPEC.ts, SPEC.body), SPEC.sig);
    const ev = await verifyWebhook(SPEC.body, headers(SPEC.sig, SPEC.id, SPEC.ts), SPEC.secret, { now: SPEC.ts });
    assert.deepEqual(ev, { test: 2432232314 });
  });

  it("verifies an SMTP-iq delivery from a string, bytes, or a Headers object", async () => {
    const sig = rustSign(SECRET, "evt_1042", TS, BODY);
    assert.equal(await signWebhook(SECRET, "evt_1042", TS, BODY), sig);
    const ev = await verifyWebhook(BODY, headers(sig), SECRET, { now: TS });
    assert.equal(ev.type, "message.bounced");
    assert.equal(ev.data.bounce_kind, "bad_mailbox");
    await verifyWebhook(new TextEncoder().encode(BODY), new Headers(headers(sig)), SECRET, { now: TS });
  });

  it("accepts either secret while both sign after a rotation", async () => {
    const old = "whsec_" + Buffer.alloc(32, "o").toString("base64");
    const both = `${rustSign(SECRET, "evt_7", TS, BODY)} ${rustSign(old, "evt_7", TS, BODY)}`;
    for (const s of [SECRET, old]) await verifyWebhook(BODY, headers(both, "evt_7"), s, { now: TS });
    await assert.rejects(verifyWebhook(BODY, headers(both, "evt_7"), "whsec_" + Buffer.alloc(32, "x").toString("base64"), { now: TS }), WebhookVerificationError);
  });

  it("rejects tampering and malformed headers", async () => {
    const sig = rustSign(SECRET, "evt_1042", TS, BODY);
    const bad: [string, Record<string, string>, string][] = [
      [BODY + " ", headers(sig), "tampered body"],
      [BODY, headers(sig, "evt_1043"), "different id"],
      [BODY, headers(sig.replace("v1,", "v2,")), "unknown version"],
      [BODY, headers(sig, "evt_1042", TS + 1), "different timestamp"],
      [BODY, { "webhook-id": "evt_1042", "webhook-timestamp": String(TS) }, "missing signature"],
      [BODY, headers(sig, "evt_1042", "soon"), "non-numeric timestamp"],
    ];
    for (const [body, h, why] of bad) {
      await assert.rejects(verifyWebhook(body, h, SECRET, { now: TS }), WebhookVerificationError, why);
    }
  });

  it("enforces the timestamp tolerance", async () => {
    const sig = rustSign(SECRET, "evt_1042", TS, BODY);
    await verifyWebhook(BODY, headers(sig), SECRET, { now: TS + 300 });
    await verifyWebhook(BODY, headers(sig), SECRET, { now: TS - 300 });
    for (const now of [TS + 301, TS - 301]) await assert.rejects(verifyWebhook(BODY, headers(sig), SECRET, { now }), WebhookVerificationError);
    await verifyWebhook(BODY, headers(sig), SECRET, { now: TS + 3000, tolerance: 3600 });
  });
});
