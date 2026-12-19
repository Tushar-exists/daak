import { useMutation, useQuery, useQueryClient, type QueryKey } from "@tanstack/react-query"

export class ApiError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

/** Same-origin JSON call. The session cookie authenticates; every write carries the CSRF header. */
export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {}
  if (method !== "GET") headers["X-SMTPIQ-CSRF"] = "1"
  if (body !== undefined) headers["Content-Type"] = "application/json"
  const res = await fetch(path, {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (res.status === 204) return undefined as T
  const text = await res.text()
  let data: unknown = null
  try {
    data = text ? JSON.parse(text) : null
  } catch {
    // non-JSON body (proxy error page etc.)
  }
  if (!res.ok) {
    const msg = (data as { error?: string } | null)?.error ?? `Request failed (${res.status})`
    throw new ApiError(res.status, msg.charAt(0).toUpperCase() + msg.slice(1))
  }
  return data as T
}

export const get = <T,>(path: string) => api<T>("GET", path)

export function useApi<T>(key: QueryKey, path: string | null, opts: { refetchInterval?: number } = {}) {
  return useQuery<T, ApiError>({
    queryKey: key,
    queryFn: () => get<T>(path!),
    enabled: path !== null,
    refetchInterval: opts.refetchInterval,
  })
}

/** A write that refreshes the given query keys when it succeeds. */
export function useWrite<TVars = void, TRes = unknown>(
  fn: (v: TVars) => Promise<TRes>,
  invalidate: QueryKey[] = [],
) {
  const qc = useQueryClient()
  return useMutation<TRes, ApiError, TVars>({
    mutationFn: fn,
    onSuccess: () => invalidate.forEach((k) => qc.invalidateQueries({ queryKey: k })),
  })
}

// ---------- types (field names as the backend sends them) ----------

export type Tenant = {
  id: string
  name: string
  status: "active" | "pending" | "paused" | "rejected"
  pool: string
  transactional_allowed: boolean
  daily_quota: number
  used_today: number
  track_opens: boolean
  track_clicks: boolean
  review_broadcasts: boolean
  pause_reason: string | null
}

export type Me = {
  user: {
    id: string
    email: string
    name: string | null
    role: "owner" | "member"
    is_operator: boolean
    email_verified: boolean
  }
  tenant: Tenant | null
}

export type Billing = {
  enabled: boolean
  plan: string
  status: "created" | "active" | "past_due" | "cancelled" | null
  daily_quota: number
  plans: Array<{ id: string; name: string; price_inr: number; daily_quota: number; available: boolean }>
}

export type Message = {
  id: string
  to: string
  from: string
  subject: string | null
  state: string
  lane: string
  broadcast_id: string | null
  attempts: number
  last_reply: string | null
  metadata: unknown
  source: string
  test: boolean
  created_at: string
  updated_at: string
}

export type MessageEvent = {
  id: number
  type: string
  smtp_code: number | null
  enhanced_code: string | null
  bounce_kind: string | null
  detail: string | null
  at: string
}

export type Page<T> = { data: T[]; next_before?: string | null }

export type Stats = {
  days: Array<Record<string, number | string> & { day: string }>
  totals: Record<string, number>
  rates: Record<"delivery" | "bounce" | "complaint" | "open" | "click" | "unsubscribe", number | null>
}

export type Broadcast = {
  id: string
  subject: string
  from: string
  total: number
  send_at: string
  cancelled_at: string | null
  created_at: string
  review_state?: string | null
  counts: Record<string, number>
}

export type Template = {
  id: string
  name: string
  subject: string
  text: string | null
  html: string | null
  created_at: string
  updated_at: string
}

export type DnsRecord = { purpose: string; type: string; host: string; value: string; priority?: number; note?: string }

export type Domain = {
  id: string
  name: string
  verified: boolean
  verified_at: string | null
  checks: Record<string, boolean>
  last_checked_at: string | null
  records: DnsRecord[]
  tracking_host: string | null
  tracking_verified: boolean
}

export type ApiKey = { id: string; prefix: string; name: string | null; test: boolean; created_at: string; revoked_at: string | null }

export type Webhook = { id: string; url: string; events: string[]; failing_since: string | null; disabled_at: string | null }

export type WebhookDelivery = {
  id: number
  event_id: number
  event_type: string
  status: string
  attempts: number
  last_error: string | null
  next_try_at: string
  created_at: string
}

export type Suppression = { email: string; reason: string; scope: string; created_at: string }

export type TeamMember = {
  id: string
  email: string
  name: string | null
  role: string
  status: "active" | "invited"
  created_at: string
  last_login_at: string | null
}

export const EVENT_TYPES = [
  "queued", "sent", "deferred", "bounced", "dropped", "expired", "cancelled", "unsubscribed", "complained", "opened", "clicked",
] as const

export const MESSAGE_STATES = ["queued", "sending", "deferred", "sent", "bounced", "dropped", "expired", "cancelled", "held"] as const
