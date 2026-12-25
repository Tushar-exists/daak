// A stand-in for the Rust API, so the dashboard can be opened and reviewed without Postgres or a mail server.
// `npm run mock` in one terminal, `npm run dev` in another. Example data only; nothing is stored or sent.
// MOCK=empty shows a brand-new account, MOCK=pending one that is under review,
// MOCK=customer hides the operator console, MOCK=signedout shows the sign-in page.
import { createServer } from "node:http"

const MODE = process.env.MOCK ?? ""
const empty = MODE === "empty"
const DAY = 86_400_000
const now = Date.now()
const iso = (msAgo) => new Date(now - msAgo).toISOString()
let seed = 7
const rnd = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646
const uuid = (n) => `01a2f7c3-${(4096 + n).toString(16)}-7c1e-9b42-${(0x5a10f3c20000 + n * 7919).toString(16)}`

const tenant = {
  id: uuid(1), name: "Acme Store", status: MODE === "pending" ? "pending" : "active", pool: "shared", transactional_allowed: true,
  daily_quota: 10000, used_today: empty ? 0 : 6214, track_opens: true, track_clicks: true, review_broadcasts: false, pause_reason: null,
}
const me = { user: { id: uuid(2), email: "owner@acme.example", name: "Asha Rao", role: "owner", is_operator: MODE !== "customer", email_verified: true }, tenant }

const series = Array.from({ length: 90 }, (_, i) => {
  const ago = 89 - i
  const d = new Date(now - ago * DAY)
  const weekend = [0, 6].includes(d.getUTCDay())
  const sent = empty ? 0 : Math.round((3200 + i * 34) * (weekend ? 0.62 : 1) * (0.88 + rnd() * 0.24) * (ago === 0 ? 0.7 : 1))
  const bounced = Math.round(sent * (0.006 + rnd() * 0.007 + (ago === 11 ? 0.034 : 0)))
  const complained = Math.round(sent * 0.0003 * rnd())
  return {
    day: d.toISOString().slice(0, 10), sent, bounced, complained, accepted: empty ? 0 : sent + bounced + 12, deferred: Math.round(sent * 0.02 * rnd()),
    dropped: Math.round(sent * 0.002), opened: Math.round(sent * (0.38 + rnd() * 0.08)), clicked: Math.round(sent * (0.06 + rnd() * 0.03)),
  }
})
function stats(days) {
  const part = series.slice(-days)
  const totals = {}
  for (const d of part) for (const [k, v] of Object.entries(d)) if (k !== "day") totals[k] = (totals[k] ?? 0) + v
  const r = (a, b) => (b ? Math.round((a / b) * 10000) / 10000 : null)
  const tried = totals.sent + totals.bounced
  return { days: part, totals, rates: { delivery: r(totals.sent, tried), bounce: r(totals.bounced, tried), complaint: r(totals.complained, totals.sent), open: r(totals.opened, totals.sent), click: r(totals.clicked, totals.sent), unsubscribe: 0.0011 } }
}

const people = ["sam.okafor@example.com", "priya.n@example.org", "lena.fischer@example.net", "j.martins@example.com", "accounts@northwind.example", "dev.kapoor@example.in", "noor@example.org", "t.nguyen@example.com", "hello@brightside.example", "old.address@example.net"]
const kinds = [["Your order #10482 has shipped", "transactional"], ["Reset your password", "transactional"], ["Invoice INV-2041 for December", "transactional"], ["What's new this month", "bulk"], ["Your sign-in code", "transactional"]]
const states = ["sent", "sent", "sent", "deferred", "sent", "sent", "bounced", "sent", "sent", "sending", "sent", "dropped"]
const reply = { sent: "250 2.0.0 OK  1766139121 d9443c01a7336-2a0f", deferred: "450 4.2.1 The user you are trying to contact is receiving mail too quickly", bounced: "550 5.1.1 The email account that you tried to reach does not exist", sending: null, dropped: null }
const messages = empty ? [] : Array.from({ length: 64 }, (_, i) => {
  const state = states[i % states.length]
  const [subject, lane] = kinds[i % kinds.length]
  const at = i * i * 21_000 + i * 47_000 + 19_000
  return { id: uuid(100 + i), to: people[(i * 3) % people.length], from: "Acme <orders@mail.acme.example>", subject, state, lane, broadcast_id: lane === "bulk" ? uuid(900) : null, attempts: state === "deferred" ? 2 : 1, last_reply: reply[state], metadata: { order_id: 10482 - i }, source: i % 4 ? "api" : "smtp", test: i === 7, created_at: iso(at + 900), updated_at: iso(at) }
})
function detail(m) {
  const t0 = new Date(m.created_at).getTime()
  const ev = (id, type, ms, x = {}) => ({ id, type, smtp_code: null, enhanced_code: null, bounce_kind: null, detail: null, at: new Date(t0 + ms).toISOString(), ...x })
  const events = [ev(1, "queued", 0)]
  if (m.state === "sent") events.push(ev(2, "sent", 704, { smtp_code: 250, enhanced_code: "2.0.0", detail: m.last_reply }), ev(3, "opened", 412_000))
  if (m.state === "deferred") events.push(ev(2, "deferred", 651, { smtp_code: 450, enhanced_code: "4.2.1", detail: m.last_reply }), ev(3, "deferred", 301_000, { smtp_code: 450, enhanced_code: "4.2.1", detail: m.last_reply }))
  if (m.state === "bounced") events.push(ev(2, "bounced", 588, { smtp_code: 550, enhanced_code: "5.1.1", bounce_kind: "hard", detail: m.last_reply }))
  if (m.state === "dropped") events.push(ev(2, "dropped", 4, { detail: "recipient is on the suppression list (hard bounce)" }))
  return { ...m, events }
}

const broadcasts = empty ? [] : [
  { id: uuid(900), subject: "What's new this month", from: "Acme <news@mail.acme.example>", total: 18420, send_at: iso(1_900_000), cancelled_at: null, created_at: iso(2_000_000), review_state: null, counts: { sent: 13110, queued: 4902, deferred: 211, bounced: 148, dropped: 49 } },
  { id: uuid(901), subject: "Winter sale starts tonight", from: "Acme <news@mail.acme.example>", total: 17904, send_at: iso(9 * DAY), cancelled_at: null, created_at: iso(9 * DAY + 4e6), review_state: null, counts: { sent: 17622, bounced: 201, dropped: 61, expired: 20 } },
  { id: uuid(902), subject: "Scheduled maintenance on Sunday", from: "Acme <status@mail.acme.example>", total: 2210, send_at: iso(21 * DAY), cancelled_at: iso(21 * DAY), created_at: iso(22 * DAY), review_state: null, counts: { sent: 804, cancelled: 1406 } },
]
const domain = (i, name, ok, checks) => ({
  id: uuid(i), name, verified: ok, verified_at: ok ? iso(40 * DAY) : null, checks, last_checked_at: iso(ok ? 6 * 3.6e6 : 14 * 6e4), tracking_host: ok ? `links.${name}` : null, tracking_verified: ok,
  records: [
    { purpose: "dkim", type: "TXT", host: `dk1._domainkey.${name}`, value: "v=DKIM1; k=rsa; p=MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAexample" },
    { purpose: "return_path", type: "MX", host: `bounce.${name}`, value: "mx.daak.example", priority: 10 },
    { purpose: "return_path_spf", type: "TXT", host: `bounce.${name}`, value: "v=spf1 include:spf.daak.example -all" },
    { purpose: "dmarc", type: "TXT", host: `_dmarc.${name}`, value: "v=DMARC1; p=none", note: "only if you don't already have a DMARC record" },
    ...(ok ? [{ purpose: "tracking", type: "CNAME", host: `links.${name}`, value: "links.daak.example" }] : []),
  ],
})
const domains = empty ? [] : [domain(50, "mail.acme.example", true, { dkim: true, return_path_mx: true, return_path_spf: true, dmarc: true, tracking: true }), domain(51, "updates.acme.example", false, { dkim: true, return_path_mx: true, return_path_spf: false, dmarc: false })]
const keys = empty ? [] : [{ id: uuid(60), prefix: "sq_3f9c0d", name: "Production", test: false, created_at: iso(71 * DAY), revoked_at: null }, { id: uuid(61), prefix: "sq_test_b1", name: "Local development", test: true, created_at: iso(64 * DAY), revoked_at: null }, { id: uuid(62), prefix: "sq_77ae01", name: "Old worker", test: false, created_at: iso(80 * DAY), revoked_at: iso(12 * DAY) }]
const hooks = empty ? [] : [{ id: uuid(70), url: "https://api.acme.example/hooks/daak", events: [], failing_since: null, disabled_at: null }, { id: uuid(71), url: "https://staging.acme.example/hooks/daak", events: ["bounced", "complained"], failing_since: iso(3 * 3.6e6), disabled_at: null }]
const suppressions = empty ? [] : people.slice(5).map((email, i) => ({ email, reason: ["bounced", "unsubscribed", "complained", "manual", "bounced"][i], scope: i === 1 ? "bulk" : "all", created_at: iso((i + 1) * 2.4 * DAY) }))
const templates = empty ? [] : [{ id: uuid(80), name: "Order shipped", subject: "Your order #{{order_id}} has shipped", text: "Hi {{first_name}}, it is on its way.", html: "<p>Hi {{first_name}}, it is on its way.</p>", created_at: iso(50 * DAY), updated_at: iso(3 * DAY) }, { id: uuid(81), name: "Password reset", subject: "Reset your password", text: "Use this link: {{link}}", html: null, created_at: iso(50 * DAY), updated_at: iso(19 * DAY) }]
const team = [{ id: uuid(2), email: "owner@acme.example", name: "Asha Rao", role: "owner", status: "active", created_at: iso(90 * DAY), last_login_at: iso(6e5) }, { id: uuid(3), email: "ravi@acme.example", name: "Ravi Menon", role: "member", status: "active", created_at: iso(44 * DAY), last_login_at: iso(2 * DAY) }, { id: uuid(4), email: "new@acme.example", name: null, role: "member", status: "invited", created_at: iso(DAY), last_login_at: null }]
const plans = [["free", "Free", 0, 100], ["starter", "Starter", 799, 2000], ["growth", "Growth", 2499, 10000], ["scale", "Scale", 7999, 50000]].map(([id, name, price_inr, daily_quota]) => ({ id, name, price_inr, daily_quota, available: true }))
const deliveries = Array.from({ length: 8 }, (_, i) => ({ id: 400 - i, event_id: 9000 - i, event_type: ["sent", "sent", "bounced", "opened"][i % 4], status: i === 2 ? "failed" : "delivered", attempts: i === 2 ? 4 : 1, last_error: i === 2 ? "HTTP 502 from endpoint" : null, next_try_at: iso(-3e5), created_at: iso(i * 5e5 + 4e4) }))
const opOverview = { tenants: { active: 14, pending: 2, paused: 1, rejected: 3 }, queue: { queued: 5120, sending: 64, deferred: 388, held: 0 }, oldest_due_seconds: 42, last_24h: { sent: 91240, bounced: 702, complained: 9, deferred: 1804, dropped: 211 }, pending_reviews: 1, open_abuse_reports: 0, paused_ip_sites: 2, active_ips: 4 }

const list = (data, next_before = null) => ({ data, next_before })
function route(method, path, q) {
  if (method !== "GET") return path.endsWith("/verify") ? domains.find((d) => path.includes(d.id)) : path === "/auth/login" ? me : {}
  if (path === "/auth/me") return MODE === "signedout" ? null : me
  if (path === "/auth/config") return { signup_open: true, password_reset: true, smtp: { host: "smtp.daak.example", starttls_port: 587, tls_port: 465 } }
  if (path === "/v1/stats") return stats(Math.min(90, Number(q.get("days") ?? 30)))
  if (path === "/v1/messages") {
    const s = q.get("state"), t = q.get("q"), b = q.get("broadcast_id")
    return list(messages.filter((m) => (!s || m.state === s) && (!t || m.to.includes(t)) && (!b || m.broadcast_id === b)).slice(0, Number(q.get("limit") ?? 50)))
  }
  const id = path.split("/")[3]
  if (path.startsWith("/v1/messages/")) { const m = messages.find((x) => x.id === id); return m ? detail(m) : undefined }
  if (path === "/v1/broadcasts") return list(broadcasts)
  if (path.startsWith("/v1/broadcasts/")) return broadcasts.find((b) => b.id === id)
  if (path === "/v1/domains") return list(domains)
  if (path.startsWith("/v1/domains/")) return domains.find((d) => d.id === id)
  if (path === "/v1/templates") return list(templates)
  if (path.startsWith("/v1/templates/")) return templates.find((t) => t.id === id)
  if (path === "/v1/api-keys") return list(keys)
  if (path === "/v1/webhooks") return list(hooks)
  if (path.startsWith("/v1/webhooks/")) return list(deliveries)
  if (path === "/v1/suppressions") return list(suppressions)
  if (path === "/v1/team") return list(team)
  if (path === "/v1/billing") return { enabled: true, plan: "growth", status: "active", daily_quota: 10000, plans }
  if (path === "/admin/overview") return opOverview
  if (path === "/admin/queue") return { by_site: [{ site: "google.com", queued: 3010, deferred: 212, oldest_seconds: 42 }, { site: "outlook.com", queued: 1702, deferred: 176, oldest_seconds: 310 }], by_tenant: [{ tenant_id: uuid(1), name: "Acme Store", queued: 4712, deferred: 388, held: 0 }] }
  if (path.startsWith("/admin/")) return list([])
}

createServer((req, res) => {
  const u = new URL(req.url, "http://x")
  const body = route(req.method, u.pathname, u.searchParams)
  const code = body === null ? 401 : body === undefined ? 404 : 200
  res.writeHead(code, { "Content-Type": "application/json" })
  res.end(JSON.stringify(code === 200 ? body : { error: code === 401 ? "not signed in" : "not found" }))
}).listen(Number(process.env.PORT ?? 8090), "127.0.0.1", () => console.log("mock API on http://127.0.0.1:" + (process.env.PORT ?? 8090)))
