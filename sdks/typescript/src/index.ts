// Official TypeScript/JavaScript client for the Daak email API. Zero dependencies; uses global fetch.

import type {
  ApiKey,
  BatchResponse,
  Broadcast,
  BroadcastPage,
  BroadcastParams,
  CreatedApiKey,
  CreatedWebhook,
  Domain,
  Event,
  EventPage,
  EventType,
  List,
  Me,
  MessageDetail,
  MessagePage,
  MessageState,
  RequestOptions,
  SendParams,
  SendResponse,
  Stats,
  SuppressionLookup,
  SuppressionPage,
  SuppressionParams,
  Template,
  TemplateParams,
  TemplatePreview,
  Webhook,
  WebhookDelivery,
} from "./types.js";

export type * from "./types.js";
export { verifyWebhook, signWebhook, WebhookVerificationError } from "./webhooks.js";

export const VERSION = "0.1.0";
const DEFAULT_BASE_URL = "http://127.0.0.1:8080";
/** Longest Retry-After we sleep through; longer waits are raised to the caller. */
const MAX_RETRY_AFTER_S = 60;

// ---------- errors ----------

export class SmtpIqError extends Error {
  /** HTTP status; undefined for connection errors. */
  readonly status?: number;
  readonly body?: unknown;
  readonly headers: Headers;
  constructor(message: string, status?: number, body?: unknown, headers?: Headers) {
    super(message);
    this.name = new.target.name;
    this.status = status;
    this.body = body;
    this.headers = headers ?? new Headers();
  }
}
/** No HTTP answer: DNS failure, refused connection, timeout. */
export class APIConnectionError extends SmtpIqError {}
/** 401: missing, malformed or revoked API key. */
export class AuthenticationError extends SmtpIqError {}
/** 403: account paused or still under review. */
export class PermissionDeniedError extends SmtpIqError {}
/** 400/415/422: invalid request; `message` says what to fix. */
export class ValidationError extends SmtpIqError {}
/** 404: no such resource in this account. */
export class NotFoundError extends SmtpIqError {}
/** 409: duplicate, Idempotency-Key reused with a different body, or a blocked delete. */
export class ConflictError extends SmtpIqError {}
/** 429: request rate limit (`retryAfter` set) or daily quota (`retryAfter` null; resets 00:00 UTC). */
export class RateLimitError extends SmtpIqError {
  get retryAfter(): number | null {
    return parseRetryAfter(this.headers);
  }
}

const BY_STATUS: Record<number, typeof SmtpIqError> = {
  400: ValidationError,
  401: AuthenticationError,
  403: PermissionDeniedError,
  404: NotFoundError,
  409: ConflictError,
  415: ValidationError,
  422: ValidationError,
  429: RateLimitError,
};

function parseRetryAfter(h: Headers): number | null {
  const v = h.get("retry-after");
  if (v === null) return null;
  const n = Number(v);
  return Number.isFinite(n) ? Math.max(0, n) : null;
}

// ---------- helpers ----------

/** Builds an attachment from raw bytes. Give `contentId` to reference it inline as `cid:<contentId>`. */
export function attachment(
  filename: string,
  data: Uint8Array,
  opts: { contentType?: string; contentId?: string } = {},
): import("./types.js").Attachment {
  let bin = "";
  for (let i = 0; i < data.length; i += 0x8000) bin += String.fromCharCode(...data.subarray(i, i + 0x8000));
  const out: import("./types.js").Attachment = { filename, content: btoa(bin) };
  if (opts.contentType !== undefined) out.content_type = opts.contentType;
  if (opts.contentId !== undefined) out.content_id = opts.contentId;
  return out;
}

type QueryValue = string | number | Date | undefined | null;

function query(params: Record<string, QueryValue>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(params)) {
    if (v === undefined || v === null) continue;
    q.append(k, v instanceof Date ? v.toISOString() : String(v));
  }
  const s = q.toString();
  return s ? `?${s}` : "";
}

const seg = (v: string) => encodeURIComponent(v).replace(/%40/g, "@");

function jsonable<T extends { send_at?: string | Date }>(p: T): T {
  return p.send_at instanceof Date ? { ...p, send_at: p.send_at.toISOString() } : p;
}

async function randomUUID(): Promise<string> {
  const c = (globalThis as { crypto?: Crypto }).crypto;
  if (c?.randomUUID) return c.randomUUID();
  const mod = "node:crypto"; // Node 18 without the global
  return ((await import(mod)) as { randomUUID: () => string }).randomUUID();
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

// ---------- client ----------

export interface ClientOptions {
  /** An `sq_...` key. Defaults to process.env.SMTPIQ_API_KEY where `process` exists. */
  apiKey?: string;
  /** Defaults to SMTPIQ_BASE_URL, else http://127.0.0.1:8080. */
  baseUrl?: string;
  /** Milliseconds per HTTP attempt. Default 30000. */
  timeout?: number;
  /** Extra attempts on 429 with Retry-After, 5xx and connection errors, for requests safe to repeat. Default 2. */
  maxRetries?: number;
  /** Custom fetch (tests, proxies). Defaults to globalThis.fetch. */
  fetch?: typeof fetch;
}

interface CallOptions {
  body?: unknown;
  idempotencyKey?: string;
  retry?: boolean;
  signal?: AbortSignal;
}

function env(name: string): string | undefined {
  const p = (globalThis as { process?: { env?: Record<string, string | undefined> } }).process;
  return p?.env?.[name] || undefined;
}

export class Client {
  readonly baseUrl: string;
  readonly timeout: number;
  readonly maxRetries: number;
  readonly #apiKey: string;
  readonly #fetch: typeof fetch;

  readonly messages = new Messages(this);
  readonly broadcasts = new Broadcasts(this);
  readonly events = new Events(this);
  readonly stats = new StatsResource(this);
  readonly templates = new Templates(this);
  readonly domains = new Domains(this);
  readonly apiKeys = new ApiKeys(this);
  readonly suppressions = new Suppressions(this);
  readonly webhooks = new Webhooks(this);

  constructor(opts: ClientOptions = {}) {
    const key = opts.apiKey ?? env("SMTPIQ_API_KEY");
    if (!key) throw new SmtpIqError("no API key: pass apiKey or set SMTPIQ_API_KEY");
    this.#apiKey = key;
    this.baseUrl = (opts.baseUrl ?? env("SMTPIQ_BASE_URL") ?? DEFAULT_BASE_URL).replace(/\/+$/, "");
    this.timeout = opts.timeout ?? 30_000;
    this.maxRetries = Math.max(0, opts.maxRetries ?? 2);
    const f = opts.fetch ?? globalThis.fetch;
    if (!f) throw new SmtpIqError("no fetch available: use Node 18+ or pass options.fetch");
    this.#fetch = f.bind(globalThis);
  }

  /** GET /v1/me: the account this key belongs to, with today's event counts. */
  me(): Promise<Me> {
    return this.request("GET", "/v1/me");
  }

  /** Sends one API call with retries; resolves to the decoded JSON (undefined for 204). */
  async request<T>(method: string, path: string, opts: CallOptions = {}): Promise<T> {
    const retry = opts.retry ?? (method === "GET" || method === "PUT" || method === "DELETE" || opts.idempotencyKey !== undefined);
    const headers: Record<string, string> = {
      Authorization: `Bearer ${this.#apiKey}`,
      Accept: "application/json",
    };
    if (typeof (globalThis as { window?: unknown }).window === "undefined") headers["User-Agent"] = `smtpiq-js/${VERSION}`;
    let body: string | undefined;
    if (opts.body !== undefined) {
      body = JSON.stringify(opts.body);
      headers["Content-Type"] = "application/json";
    }
    if (opts.idempotencyKey !== undefined) headers["Idempotency-Key"] = opts.idempotencyKey;
    for (let attempt = 0; ; attempt++) {
      try {
        return (await this.#once(method, path, headers, body, opts.signal)) as T;
      } catch (e) {
        const wait = retry && attempt < this.maxRetries && e instanceof SmtpIqError ? retryDelay(e, attempt) : null;
        if (wait === null || opts.signal?.aborted) throw e;
        await sleep(wait);
      }
    }
  }

  async #once(method: string, path: string, headers: Record<string, string>, body: string | undefined, signal?: AbortSignal): Promise<unknown> {
    const ctl = new AbortController();
    const timer = setTimeout(() => ctl.abort(), this.timeout);
    const onAbort = () => ctl.abort();
    signal?.addEventListener("abort", onAbort);
    let resp: Response;
    let text: string;
    try {
      resp = await this.#fetch(this.baseUrl + path, { method, headers, body, signal: ctl.signal });
      text = await resp.text();
    } catch (e) {
      if (signal?.aborted) throw e;
      const why = ctl.signal.aborted ? "timed out" : e instanceof Error ? (e.cause instanceof Error ? e.cause.message : e.message) : String(e);
      throw new APIConnectionError(`connection error: ${why}`);
    } finally {
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
    }
    let parsed: unknown;
    try {
      parsed = text ? JSON.parse(text) : undefined;
    } catch {
      parsed = undefined;
    }
    if (resp.ok) return parsed;
    const err = (parsed as { error?: unknown } | undefined)?.error;
    // Daak always answers JSON; a proxy in front of it may not.
    const msg = typeof err === "string" ? err : text.trim() || `HTTP ${resp.status}`;
    const Cls = BY_STATUS[resp.status] ?? SmtpIqError;
    throw new Cls(msg, resp.status, parsed ?? text, resp.headers);
  }
}

function retryDelay(e: SmtpIqError, attempt: number): number | null {
  const backoff = Math.min(8000, 500 * 2 ** attempt) * (0.75 + Math.random() * 0.25);
  if (e instanceof APIConnectionError || (e.status !== undefined && e.status >= 500)) return backoff;
  if (e instanceof RateLimitError) {
    // Daily quota 429s carry no Retry-After: retrying would not help until 00:00 UTC.
    const ra = e.retryAfter;
    return ra !== null && ra <= MAX_RETRY_AFTER_S ? ra * 1000 : null;
  }
  return null;
}

abstract class Resource {
  constructor(protected readonly c: Client) {}
}

class Messages extends Resource {
  /** POST /v1/messages: one message to 1-50 recipients across to/cc/bcc. */
  async send(params: SendParams, opts: RequestOptions = {}): Promise<SendResponse> {
    const idempotencyKey = opts.idempotencyKey ?? (await randomUUID());
    return this.c.request("POST", "/v1/messages", { body: jsonable(params), idempotencyKey, signal: opts.signal });
  }
  /** POST /v1/messages/batch: 1-500 different messages, all accepted or none. */
  async batch(messages: SendParams[], opts: RequestOptions = {}): Promise<BatchResponse> {
    const idempotencyKey = opts.idempotencyKey ?? (await randomUUID());
    return this.c.request("POST", "/v1/messages/batch", { body: { messages: messages.map(jsonable) }, idempotencyKey, signal: opts.signal });
  }
  /** GET /v1/messages/{id}: the message and its event trail. */
  get(id: string): Promise<MessageDetail> {
    return this.c.request("GET", `/v1/messages/${seg(id)}`);
  }
  /** GET /v1/messages: newest first; pass `next_before` as `before` for the next page. */
  list(
    q: { state?: MessageState; to?: string; q?: string; broadcast_id?: string; since?: string | Date; until?: string | Date; before?: string; limit?: number } = {},
  ): Promise<MessagePage> {
    return this.c.request("GET", "/v1/messages" + query(q));
  }
}

class Broadcasts extends Resource {
  /** POST /v1/broadcasts: one content, 1-100,000 recipients with their own vars. */
  async create(params: BroadcastParams, opts: RequestOptions = {}): Promise<Broadcast> {
    const idempotencyKey = opts.idempotencyKey ?? (await randomUUID());
    return this.c.request("POST", "/v1/broadcasts", { body: jsonable(params), idempotencyKey, signal: opts.signal });
  }
  get(id: string): Promise<Broadcast> {
    return this.c.request("GET", `/v1/broadcasts/${seg(id)}`);
  }
  list(q: { before?: string | Date; limit?: number } = {}): Promise<BroadcastPage> {
    return this.c.request("GET", "/v1/broadcasts" + query(q));
  }
  /** DELETE /v1/broadcasts/{id}: cancels every message not yet handed to a receiving server. */
  cancel(id: string): Promise<Broadcast> {
    return this.c.request("DELETE", `/v1/broadcasts/${seg(id)}`);
  }
}

class Events extends Resource {
  /** GET /v1/events: events with id > `after`, oldest first; resume from `next_after`. */
  list(q: { after?: number; type?: EventType; limit?: number } = {}): Promise<EventPage> {
    return this.c.request("GET", "/v1/events" + query(q));
  }
  /** Every event after `after`, following the cursor until caught up. Store the last event's `id` to resume. */
  async *iter(q: { after?: number; type?: EventType; limit?: number } = {}): AsyncGenerator<Event, void, undefined> {
    let after = q.after;
    for (;;) {
      const page = await this.list({ ...q, after });
      if (page.data.length === 0) return;
      yield* page.data;
      after = page.next_after ?? undefined;
    }
  }
}

class StatsResource extends Resource {
  /** GET /v1/stats: per-UTC-day event counts for the last `days` (1-90, default 30), totals and rates. */
  get(q: { days?: number } = {}): Promise<Stats> {
    return this.c.request("GET", "/v1/stats" + query(q));
  }
}

class Templates extends Resource {
  create(t: TemplateParams): Promise<Template> {
    return this.c.request("POST", "/v1/templates", { body: t });
  }
  list(): Promise<List<Template>> {
    return this.c.request("GET", "/v1/templates");
  }
  get(id: string): Promise<Template> {
    return this.c.request("GET", `/v1/templates/${seg(id)}`);
  }
  /** PUT: replaces the whole template; omitted text/html become null. */
  update(id: string, t: TemplateParams): Promise<Template> {
    return this.c.request("PUT", `/v1/templates/${seg(id)}`, { body: t });
  }
  async delete(id: string): Promise<void> {
    await this.c.request("DELETE", `/v1/templates/${seg(id)}`);
  }
  /** Renders with `vars` exactly as delivery would (without tracking). */
  preview(id: string, vars: Record<string, unknown> = {}): Promise<TemplatePreview> {
    return this.c.request("POST", `/v1/templates/${seg(id)}/preview`, { body: { vars }, retry: true });
  }
  /** Renders unsaved content with `vars`. */
  previewDraft(d: { subject: string; text?: string | null; html?: string | null; vars?: Record<string, unknown> }): Promise<TemplatePreview> {
    return this.c.request("POST", "/v1/templates/preview", { body: d, retry: true });
  }
}

class Domains extends Resource {
  /** Registers a sending domain and returns the DNS records to publish. */
  create(name: string): Promise<Domain> {
    return this.c.request("POST", "/v1/domains", { body: { name } });
  }
  list(): Promise<List<Domain>> {
    return this.c.request("GET", "/v1/domains");
  }
  get(id: string): Promise<Domain> {
    return this.c.request("GET", `/v1/domains/${seg(id)}`);
  }
  /** Checks the DNS records now; `verified` turns true when all pass. */
  verify(id: string): Promise<Domain> {
    return this.c.request("POST", `/v1/domains/${seg(id)}/verify`, { retry: true });
  }
  /** Sets the tracking host (a subdomain of the domain) or `null` to remove it; re-runs DNS checks. */
  update(id: string, p: { tracking_host: string | null }): Promise<Domain> {
    return this.c.request("PATCH", `/v1/domains/${seg(id)}`, { body: p, retry: true });
  }
  async delete(id: string): Promise<void> {
    await this.c.request("DELETE", `/v1/domains/${seg(id)}`);
  }
}

class ApiKeys extends Resource {
  /** The `key` is shown once. */
  create(): Promise<CreatedApiKey> {
    return this.c.request("POST", "/v1/api-keys");
  }
  list(): Promise<List<ApiKey>> {
    return this.c.request("GET", "/v1/api-keys");
  }
  async revoke(id: string): Promise<void> {
    await this.c.request("DELETE", `/v1/api-keys/${seg(id)}`);
  }
}

class Suppressions extends Resource {
  /** Upsert: reason defaults to manual, scope to all. */
  async add(p: SuppressionParams): Promise<void> {
    await this.c.request("POST", "/v1/suppressions", { body: p, retry: true });
  }
  list(q: { before?: string | Date; limit?: number } = {}): Promise<SuppressionPage> {
    return this.c.request("GET", "/v1/suppressions" + query(q));
  }
  /** Every entry blocking this address, global ones included. */
  get(email: string): Promise<SuppressionLookup> {
    return this.c.request("GET", `/v1/suppressions/${seg(email)}`);
  }
  async delete(email: string): Promise<void> {
    await this.c.request("DELETE", `/v1/suppressions/${seg(email)}`);
  }
}

class Webhooks extends Resource {
  /** `events` empty or omitted = every event. The `secret` is shown once. */
  create(p: { url: string; events?: EventType[] }): Promise<CreatedWebhook> {
    return this.c.request("POST", "/v1/webhooks", { body: { url: p.url, events: p.events ?? [] } });
  }
  list(): Promise<List<Webhook>> {
    return this.c.request("GET", "/v1/webhooks");
  }
  /** PATCH: change only what you pass. `enabled: true` re-enables a disabled endpoint (missed events are not replayed). */
  update(id: string, p: { url?: string; events?: EventType[]; enabled?: boolean }): Promise<Webhook> {
    return this.c.request("PATCH", `/v1/webhooks/${seg(id)}`, { body: p, retry: true });
  }
  async delete(id: string): Promise<void> {
    await this.c.request("DELETE", `/v1/webhooks/${seg(id)}`);
  }
  /** New secret; the old one keeps signing alongside for 24 hours. */
  rotate(id: string): Promise<{ id: string; secret: string }> {
    return this.c.request("POST", `/v1/webhooks/${seg(id)}/rotate`);
  }
  /** Sends a signed `webhook.test` event now. */
  test(id: string): Promise<{ delivered: boolean; error: string | null }> {
    return this.c.request("POST", `/v1/webhooks/${seg(id)}/test`);
  }
  /** The latest 100 delivery attempts to this endpoint. */
  deliveries(id: string): Promise<List<WebhookDelivery>> {
    return this.c.request("GET", `/v1/webhooks/${seg(id)}/deliveries`);
  }
}
