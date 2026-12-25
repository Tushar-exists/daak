import { useState } from "react"
import { Link } from "react-router"
import { ArrowRight, Circle, CircleCheck, Clock, PauseCircle } from "lucide-react"
import { PageHeader, Panel, TestBadge, toneDot } from "@/components/common"
import { DeliveryChart, METRICS, type MetricId } from "@/components/delivery-chart"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useApi, type ApiKey, type Domain, type Message, type Page, type Stats, type Tenant, type Webhook } from "@/lib/api"
import { ago, dateTime, label, num, pct } from "@/lib/format"
import { useMe } from "@/lib/me"
import { cn } from "@/lib/utils"

export function StatusBanner({ tenant }: { tenant: Tenant }) {
  if (tenant.status === "active") return null
  const pending = tenant.status === "pending"
  const Icon = pending ? Clock : PauseCircle
  const title = pending ? "Your account is under review" : tenant.status === "rejected" ? "Your account was not approved" : "Sending is paused"
  const body = pending
    ? "Sending opens once an operator approves the account, usually within a business day. Meanwhile you can add a domain, create API keys and build templates."
    : "API and SMTP sends are refused while the account is paused. Your data stays available. Contact support to resume."
  return (
    <div
      role="status"
      className={`mb-6 flex gap-3 rounded-xl border p-4 text-sm rise ${pending ? "border-warn/30 bg-warn/5" : "border-bad/30 bg-bad/5"}`}
    >
      <Icon className={`mt-0.5 size-4 shrink-0 ${pending ? "text-warn" : "text-bad"}`} />
      <div>
        <p className="font-medium">{title}</p>
        <p className="mt-0.5 text-muted-foreground">{body}</p>
        {!pending && tenant.pause_reason && <p className="mt-1.5 text-muted-foreground"><span className="font-medium text-foreground">Reason:</span> {tenant.pause_reason}</p>}
      </div>
    </div>
  )
}

function GetStarted() {
  const domains = useApi<Page<Domain>>(["domains"], "/v1/domains")
  const keys = useApi<Page<ApiKey>>(["api-keys"], "/v1/api-keys")
  const msgs = useApi<Page<Message>>(["messages", "any"], "/v1/messages?limit=1")
  if (!domains.data || !keys.data || !msgs.data) return null
  const steps = [
    { done: domains.data.data.some((d) => d.verified), label: "Verify a sending domain", hint: "Publish DKIM, SPF and DMARC records.", to: "/domains" },
    { done: keys.data.data.some((k) => !k.revoked_at), label: "Create an API key", hint: "Authenticates HTTP and SMTP sends.", to: "/api-keys" },
    { done: msgs.data.data.length > 0, label: "Send your first message", hint: "Copy a snippet from the quickstart.", to: "/quickstart" },
  ]
  if (steps.every((s) => s.done)) return null
  const done = steps.filter((s) => s.done).length
  return (
    <Panel title="Get started" actions={<span className="text-xs text-muted-foreground tabular-nums">{done} of {steps.length} done</span>} className="mb-6 rise">
      <ul className="divide-y">
        {steps.map((s) => (
          <li key={s.label}>
            <Link to={s.to} className="group flex items-center gap-3 px-4 py-3 transition-colors hover:bg-muted/50">
              {s.done ? <CircleCheck className="size-4 text-good" /> : <Circle className="size-4 text-muted-foreground" />}
              <div className="min-w-0 flex-1">
                <p className={`text-sm ${s.done ? "text-muted-foreground line-through" : "font-medium"}`}>{s.label}</p>
                <p className="truncate text-xs text-muted-foreground">{s.hint}</p>
              </div>
              {!s.done && <ArrowRight className="size-4 text-muted-foreground transition-transform group-hover:translate-x-0.5" />}
            </Link>
          </li>
        ))}
      </ul>
    </Panel>
  )
}

type Issue = { tone: "bad" | "warn"; text: string; hint: string; to: string; action: string }

/** Only what someone should act on, worst first. Renders nothing when all is well. */
function Attention({ stats, tenant }: { stats: Stats; tenant: Tenant }) {
  const domains = useApi<Page<Domain>>(["domains"], "/v1/domains").data?.data ?? []
  const hooks = useApi<Page<Webhook>>(["webhooks"], "/v1/webhooks").data?.data ?? []
  const today = stats.days.slice(-1)
  const issues: Issue[] = []
  for (const id of ["bounce", "complaint"] as const) {
    const m = METRICS[id]
    const v = m.of(today)
    // Daak only judges accounts past a minimum volume, so a couple of early bounces isn't news.
    if (v !== null && Number(today[0]?.sent ?? 0) >= 100 && v > m.limit! * 0.5)
      issues.push({
        tone: v > m.limit! ? "bad" : "warn",
        text: `${id === "bounce" ? "Bounces are" : "Spam complaints are"} at ${m.format(v)} today`,
        hint: `Daak pauses sending above ${pct(m.limit, id === "bounce" ? 0 : 1)}.`,
        to: "/messages?state=bounced", action: "See bounces",
      })
  }
  for (const h of hooks.filter((x) => x.failing_since || x.disabled_at))
    issues.push({ tone: h.disabled_at ? "bad" : "warn", text: `${new URL(h.url).host} isn't accepting events`, hint: h.disabled_at ? "The endpoint is disabled." : `It started failing ${ago(h.failing_since)}. Daak keeps retrying.`, to: "/webhooks", action: "Check endpoint" })
  for (const d of domains.filter((x) => !x.verified)) {
    const missing = 4 - ["dkim", "return_path_mx", "return_path_spf", "dmarc"].filter((k) => d.checks?.[k]).length
    issues.push({ tone: "warn", text: `${d.name} can't send yet`, hint: `${missing} of 4 DNS records ${missing === 1 ? "is" : "are"} missing.`, to: `/domains/${d.id}`, action: "Finish setup" })
  }
  if (tenant.daily_quota && tenant.used_today / tenant.daily_quota >= 0.9)
    issues.push({ tone: "warn", text: `${pct(tenant.used_today / tenant.daily_quota, 0)} of today's limit is used`, hint: "Sends over the limit are refused until midnight UTC.", to: "/settings", action: "See plans" })
  if (!issues.length) return null
  return (
    <ul className="surface mb-4 divide-y rise">
      {issues.map((x) => (
        <li key={x.text} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 pr-2 pl-4 text-sm">
          <span className={cn("size-1.5 shrink-0 rounded-full", x.tone === "bad" ? "bg-bad" : "bg-warn")} aria-hidden />
          <p className="min-w-0 flex-1 basis-60">
            <span className="font-medium">{x.text}.</span> <span className="text-muted-foreground">{x.hint}</span>
          </p>
          <Button variant="ghost" size="sm" asChild><Link to={x.to}>{x.action} <ArrowRight /></Link></Button>
        </li>
      ))}
    </ul>
  )
}

const useLatest = () => useApi<Page<Message>>(["messages", "latest"], "/v1/messages?limit=7", { refetchInterval: 10_000 })

function Latest() {
  const list = useLatest()
  const rows = list.data?.data
  return (
    <Panel title="Latest messages" className="min-w-0" actions={<Button variant="ghost" size="sm" className="-mr-2" asChild><Link to="/messages">All messages</Link></Button>}>
      {!rows ? (
        <div className="grid gap-4 p-4">{Array.from({ length: 5 }, (_, i) => <Skeleton key={i} className="h-5" />)}</div>
      ) : rows.length === 0 ? (
        <p className="px-4 py-8 text-sm text-muted-foreground">Messages appear here the moment the API or SMTP accepts them.</p>
      ) : (
        <ul className="divide-y">
          {rows.map((m) => (
            <li key={m.id}>
              <Link to={`/messages?id=${m.id}`} className="grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 px-4 py-2.5 text-sm outline-none hover:bg-muted/60 focus-visible:bg-muted md:grid-cols-[auto_minmax(0,2fr)_minmax(0,3fr)_5.5rem]">
                <span className={cn("size-1.5 rounded-full", toneDot(m.state))} role="img" aria-label={label(m.state)} />
                <span className="flex min-w-0 items-center gap-2"><span className="truncate font-medium">{m.to}</span>{m.test && <TestBadge />}</span>
                {/* A failure shows the server's words; a success shows what was sent. */}
                <span className={cn("hidden truncate md:block", m.state === "sent" || !m.last_reply ? "text-muted-foreground" : "font-mono text-xs")}>
                  {m.state === "sent" || !m.last_reply ? m.subject ?? "(no subject)" : m.last_reply}
                </span>
                <time className="text-right text-xs text-muted-foreground tabular-nums" dateTime={m.created_at} title={dateTime(m.created_at)}>{ago(m.created_at)}</time>
              </Link>
            </li>
          ))}
        </ul>
      )}
    </Panel>
  )
}

function Quota({ tenant }: { tenant: Tenant }) {
  const used = tenant.daily_quota > 0 ? Math.min(1, tenant.used_today / tenant.daily_quota) : 0
  const left = Math.max(0, tenant.daily_quota - tenant.used_today)
  return (
    <Panel title="Today's limit">
      <div className="p-4">
        <p className="text-[22px] leading-7 font-semibold tracking-[-0.02em] tabular-nums">{num(left)} <span className="text-sm font-normal tracking-normal text-muted-foreground">left</span></p>
        <div className="mt-3 h-1.5 overflow-hidden rounded-full bg-muted" role="img" aria-label={`${pct(used, 0)} used`}>
          <div className={cn("h-full rounded-full", used >= 0.9 ? "bg-warn" : "bg-foreground")} style={{ width: `${used * 100}%` }} />
        </div>
        <p className="mt-2 text-xs text-muted-foreground tabular-nums">{num(tenant.used_today)} of {num(tenant.daily_quota)} used. Resets at midnight UTC.</p>
      </div>
      <dl className="grid gap-2 border-t p-4 text-sm">
        <div className="flex justify-between gap-3"><dt className="text-muted-foreground">Sending from</dt><dd>{label(tenant.pool)} IPs</dd></div>
        <div className="flex justify-between gap-3"><dt className="text-muted-foreground">Priority for receipts and codes</dt><dd>{tenant.transactional_allowed ? "On" : "Off"}</dd></div>
        <div className="flex justify-between gap-3"><dt className="text-muted-foreground">Broadcasts</dt><dd>{tenant.review_broadcasts ? "Reviewed first" : "Send straight away"}</dd></div>
      </dl>
    </Panel>
  )
}

export function OverviewPage() {
  const tenant = useMe().data!.tenant!
  const [days, setDays] = useState(30)
  // Ask for two periods so each figure can be compared; the API keeps at most 90 days, so 90 has nothing to compare with.
  const span = days * 2 <= 90 ? days * 2 : days
  const s = useApi<Stats>(["stats", span], `/v1/stats?days=${span}`).data
  const now = s?.days.slice(-days)
  // A brand-new account gets the checklist, not an empty chart.
  const unused = useLatest().data?.data.length === 0 && !s?.totals.accepted
  const before = s && span > days ? s.days.slice(0, span - days) : null
  const tracking = tenant.track_opens || tenant.track_clicks || (s?.totals.opened ?? 0) > 0 || (s?.totals.clicked ?? 0) > 0
  const metrics: MetricId[] = ["sent", "delivery", "bounce", "complaint", ...(tracking ? (["open", "click"] as const) : [])]

  return (
    <>
      <PageHeader title={tenant.name} description={now && !unused && !now.some((d) => d.sent) ? "Nothing sent in this period." : undefined} />
      <StatusBanner tenant={tenant} />
      <GetStarted />
      {s && <Attention stats={s} tenant={tenant} />}
      {unused ? null : now ? (
        <DeliveryChart
          days={now}
          before={before && before.some((d) => d.sent) ? before : null}
          metrics={metrics}
          period={
            <Tabs value={String(days)} onValueChange={(v) => setDays(Number(v))}>
              <TabsList>
                {[7, 30, 90].map((d) => <TabsTrigger key={d} value={String(d)} className="px-2.5 text-[13px]">{d} days</TabsTrigger>)}
              </TabsList>
            </Tabs>
          }
        />
      ) : (
        <Skeleton className="h-[25.5rem] rounded-xl" />
      )}
      <div className="not-first:mt-4 grid items-start gap-4 lg:grid-cols-[minmax(0,1fr)_19rem]">
        <Latest />
        <Quota tenant={tenant} />
      </div>
    </>
  )
}
