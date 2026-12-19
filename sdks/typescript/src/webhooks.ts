// Webhook signature verification (Standard Webhooks), matching Daak's signer. Web Crypto only, so it
// runs on Node 18+, Deno, Bun, Cloudflare Workers and other edge runtimes.
//
// Signed content: "{webhook-id}.{webhook-timestamp}.{raw body}", HMAC-SHA256 keyed with the base64-decoded
// part of the "whsec_..." secret. `webhook-signature` holds space-separated "v1,<base64>" entries
// (two for 24 hours after a secret rotation).

import type { WebhookEvent } from "./types.js";

export class WebhookVerificationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "WebhookVerificationError";
  }
}

export type HeaderSource = Headers | Record<string, string | string[] | undefined>;

export interface VerifyOptions {
  /** Allowed clock difference in seconds, both directions. Default 300. */
  tolerance?: number;
  /** Override "now" (seconds since epoch); for tests. */
  now?: number;
}

const enc = new TextEncoder();

async function subtle(): Promise<SubtleCrypto> {
  const c = (globalThis as { crypto?: Crypto }).crypto;
  if (c?.subtle) return c.subtle;
  const mod = "node:crypto"; // Node 18 without the global
  return ((await import(mod)) as { webcrypto: Crypto }).webcrypto.subtle;
}

function b64decode(s: string): Uint8Array {
  const bin = atob(s);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function b64encode(b: Uint8Array): string {
  let bin = "";
  for (const x of b) bin += String.fromCharCode(x);
  return btoa(bin);
}

function header(h: HeaderSource, name: string): string | undefined {
  if (typeof (h as Headers).get === "function") return (h as Headers).get(name) ?? undefined;
  for (const [k, v] of Object.entries(h as Record<string, string | string[] | undefined>)) {
    if (k.toLowerCase() === name) return Array.isArray(v) ? v.join(" ") : v;
  }
  return undefined;
}

async function hmacKey(secret: string, usage: "sign" | "verify"): Promise<CryptoKey> {
  let raw: Uint8Array;
  try {
    raw = b64decode(secret.startsWith("whsec_") ? secret.slice(6) : secret);
  } catch {
    throw new WebhookVerificationError("secret is not a valid whsec_ secret");
  }
  return (await subtle()).importKey("raw", raw as BufferSource, { name: "HMAC", hash: "SHA-256" }, false, [usage]);
}

function signedContent(msgId: string, timestamp: number | string, body: Uint8Array): Uint8Array {
  const prefix = enc.encode(`${msgId}.${timestamp}.`);
  const out = new Uint8Array(prefix.length + body.length);
  out.set(prefix);
  out.set(body, prefix.length);
  return out;
}

const bytes = (p: string | Uint8Array) => (typeof p === "string" ? enc.encode(p) : p);

/** The "v1,<base64>" signature Daak sends for this id, timestamp and body (useful in tests). */
export async function signWebhook(secret: string, msgId: string, timestamp: number, payload: string | Uint8Array): Promise<string> {
  const key = await hmacKey(secret, "sign");
  const mac = await (await subtle()).sign("HMAC", key, signedContent(msgId, timestamp, bytes(payload)) as BufferSource);
  return `v1,${b64encode(new Uint8Array(mac))}`;
}

/**
 * Checks the signature and timestamp, then returns the parsed event. Throws WebhookVerificationError otherwise.
 * Pass the raw body exactly as received (e.g. `await request.text()`), never re-serialized JSON.
 */
export async function verifyWebhook(payload: string | Uint8Array, headers: HeaderSource, secret: string, opts: VerifyOptions = {}): Promise<WebhookEvent> {
  const msgId = header(headers, "webhook-id");
  const ts = header(headers, "webhook-timestamp");
  const sigs = header(headers, "webhook-signature");
  if (!msgId || !ts || !sigs) throw new WebhookVerificationError("missing webhook-id, webhook-timestamp or webhook-signature header");
  if (!/^\d+$/.test(ts)) throw new WebhookVerificationError("invalid webhook-timestamp");
  const now = opts.now ?? Date.now() / 1000;
  if (Math.abs(now - Number(ts)) > (opts.tolerance ?? 300)) throw new WebhookVerificationError("webhook-timestamp outside the tolerance window");
  const body = bytes(payload);
  const key = await hmacKey(secret, "verify");
  const data = signedContent(msgId, ts, body) as BufferSource;
  const s = await subtle();
  for (const entry of sigs.split(" ")) {
    const comma = entry.indexOf(",");
    if (comma < 0 || entry.slice(0, comma) !== "v1") continue;
    let sig: Uint8Array;
    try {
      sig = b64decode(entry.slice(comma + 1));
    } catch {
      continue;
    }
    // subtle.verify compares in constant time.
    if (await s.verify("HMAC", key, sig as BufferSource, data)) {
      try {
        return JSON.parse(new TextDecoder().decode(body)) as WebhookEvent;
      } catch {
        throw new WebhookVerificationError("payload is not JSON");
      }
    }
  }
  throw new WebhookVerificationError("no matching signature");
}
