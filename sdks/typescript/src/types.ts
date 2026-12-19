// Request and response shapes of the Daak /v1 API.

export type Lane = "transactional" | "bulk";

export type MessageState =
  | "queued"
  | "sending"
  | "deferred"
  | "sent"
  | "bounced"
  | "dropped"
  | "expired"
  | "cancelled"
  | "held";

export type EventType =
  | "queued"
  | "sent"
  | "deferred"
  | "bounced"
  | "dropped"
  | "expired"
  | "cancelled"
  | "unsubscribed"
  | "complained"
  | "opened"
  | "clicked";

export type BounceKind = "bad_mailbox" | "mailbox_full" | "policy" | "other";

// ---------- requests ----------

export interface Attachment {
  filename: string;
  /** Base64 (standard alphabet, padded). */
  content: string;
  /** Guessed from the filename extension when omitted. */
  content_type?: string;
  /** Makes the part inline; reference it as `<img src="cid:...">`. */
  content_id?: string;
}

export interface MessageContent {
  /** "a@example.com" or "Name <a@example.com>"; the domain must be a verified domain of the account. */
  from: string;
  /** Required unless template_id is given. */
  subject?: string;
  text?: string;
  html?: string;
  /** Use a stored template instead of subject/text/html. */
  template_id?: string;
  reply_to?: string | string[];
  headers?: Record<string, string>;
  attachments?: Attachment[];
  lane?: Lane;
  metadata?: Record<string, unknown>;
  /** RFC 3339 time (or Date), at most 30 days ahead. */
  send_at?: string | Date;
  track?: { opens?: boolean; clicks?: boolean };
}

export interface SendParams extends MessageContent {
  to: string | string[];
  cc?: string | string[];
  bcc?: string | string[];
  vars?: Record<string, unknown>;
}

export interface BroadcastParams extends MessageContent {
  recipients: { to: string; vars?: Record<string, unknown> }[];
}

export interface RequestOptions {
  /** Defaults to a random UUID, reused across this call's retries. */
  idempotencyKey?: string;
  signal?: AbortSignal;
}

// ---------- responses ----------

export interface QueuedRow {
  id: string;
  to: string;
  state: "queued" | "dropped";
  detail: string | null;
}

export interface SendResponse {
  id: string;
  state: "queued" | "dropped";
  lane: Lane;
  detail: string | null;
  messages: QueuedRow[];
}

export interface BatchResponse {
  data: (QueuedRow & { index: number })[];
}

export interface Message {
  id: string;
  to: string;
  from: string;
  subject: string | null;
  state: MessageState;
  lane: Lane;
  broadcast_id: string | null;
  attempts: number;
  last_reply: string | null;
  metadata: Record<string, unknown>;
  source: "api" | "broadcast" | "smtp";
  created_at: string;
  updated_at: string;
}

export interface MessageEvent {
  id: number;
  type: EventType;
  smtp_code: number | null;
  enhanced_code: string | null;
  bounce_kind: BounceKind | null;
  detail: string | null;
  at: string;
}

export interface MessageDetail extends Message {
  events: MessageEvent[];
}

export interface MessagePage {
  data: Message[];
  next_before: string | null;
}

export interface Event extends MessageEvent {
  message_id: string;
  to: string | null;
  metadata: Record<string, unknown> | null;
}

export interface EventPage {
  data: Event[];
  next_after: number | null;
}

export interface Broadcast {
  id: string;
  subject: string;
  from: string;
  total: number;
  send_at: string;
  cancelled_at: string | null;
  created_at: string;
  /** Counts of this broadcast's messages by state. */
  counts: Partial<Record<MessageState, number>>;
  /** null when no operator review is needed. */
  review_state: "pending" | "approved" | "rejected" | null;
}

export interface BroadcastPage {
  data: Broadcast[];
  next_before: string | null;
}

export interface Stats {
  /** Event counts per day, plus `accepted`: recipients counted against the daily quota. */
  days: ({ day: string; accepted?: number } & Partial<Record<EventType, number>>)[];
  totals: { accepted?: number } & Partial<Record<EventType, number>>;
  rates: {
    delivery: number | null;
    bounce: number | null;
    complaint: number | null;
    open: number | null;
    click: number | null;
    unsubscribe: number | null;
  };
}

export interface Template {
  id: string;
  name: string;
  subject: string;
  text: string | null;
  html: string | null;
  created_at: string;
  updated_at: string;
}

export interface TemplateParams {
  name: string;
  subject: string;
  text?: string | null;
  html?: string | null;
}

export interface TemplatePreview {
  subject: string;
  text: string | null;
  html: string | null;
}

export interface DnsRecord {
  purpose: "dkim" | "return_path" | "return_path_spf" | "dmarc" | "tracking";
  type: "TXT" | "MX" | "CNAME";
  host: string;
  value: string;
  priority?: number;
  note?: string;
}

export interface Domain {
  id: string;
  name: string;
  verified: boolean;
  verified_at: string | null;
  /** Empty until the first check. */
  checks: Partial<{ dkim: boolean; return_path_mx: boolean; return_path_spf: boolean; dmarc: boolean; tracking: boolean }>;
  last_checked_at: string | null;
  records: DnsRecord[];
  /** Host for open/click/unsubscribe links, e.g. links.mail.example.com. */
  tracking_host: string | null;
  tracking_verified: boolean;
}

export interface ApiKey {
  id: string;
  prefix: string;
  created_at: string;
  revoked_at: string | null;
}

export interface CreatedApiKey {
  id: string;
  prefix: string;
  /** Shown once. */
  key: string;
}

export interface Suppression {
  email: string;
  reason: string;
  scope: "all" | "bulk";
  created_at: string;
}

export interface SuppressionPage {
  data: Suppression[];
  next_before: string | null;
}

export interface SuppressionLookup {
  email: string;
  suppressed: boolean;
  entries: { global: boolean; reason: string; scope: "all" | "bulk"; created_at: string }[];
}

export interface SuppressionParams {
  email: string;
  reason?: "manual" | "unsubscribe" | "complaint";
  scope?: "all" | "bulk";
}

export interface Webhook {
  id: string;
  url: string;
  events: EventType[];
  failing_since: string | null;
  disabled_at: string | null;
}

export interface CreatedWebhook {
  id: string;
  url: string;
  events: EventType[];
  /** "whsec_..."; shown once. */
  secret: string;
}

export interface WebhookDelivery {
  id: number;
  event_id: number;
  event_type: EventType;
  status: "pending" | "delivered" | "failed";
  attempts: number;
  last_error: string | null;
  next_try_at: string;
  created_at: string;
}

export interface Me {
  id: string;
  name: string;
  status: "active" | "pending" | "paused";
  pool: string;
  transactional_allowed: boolean;
  today: Partial<Record<EventType, number>>;
}

export interface List<T> {
  data: T[];
}

/** The body Daak POSTs to a webhook endpoint. */
export interface WebhookEvent {
  type: `message.${EventType}` | "webhook.test";
  created_at: string;
  data: {
    message_id?: string;
    to?: string;
    broadcast_id?: string | null;
    metadata?: Record<string, unknown>;
    smtp_code?: number | null;
    enhanced_status?: string | null;
    bounce_kind?: BounceKind | null;
    detail?: string | null;
  };
}
