import { useState } from "react"
import { Link } from "react-router"
import { Bar, BarChart, CartesianGrid, XAxis, YAxis } from "recharts"
import { CircleCheck, Circle, ArrowRight, Clock, PauseCircle } from "lucide-react"
import { KpiTile, PageHeader, Panel, TileGrid } from "@/components/common"
import { Button } from "@/components/ui/button"
import { ChartContainer, ChartLegend, ChartLegendContent, ChartTooltip, ChartTooltipContent, type ChartConfig } from "@/components/ui/chart"
import { Progress } from "@/components/ui/progress"
import { Skeleton } from "@/components/ui/skeleton"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { useApi, type ApiKey, type Domain, type Message, type Page, type Stats, type Tenant } from "@/lib/api"
import { num, pct } from "@/lib/format"
import { useMe } from "@/lib/me"

const chartConfig = {
  sent: { label: "Sent", color: "var(--chart-2)" },
  deferred: { label: "Deferred", color: "var(--chart-4)" },
  bounced: { label: "Bounced", color: "var(--chart-5)" },
} satisfies ChartConfig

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
      className={`mb-6 flex gap-3 rounded-lg border p-4 text-sm rise ${pending ? "border-amber-500/30 bg-amber-500/5" : "border-red-500/30 bg-red-500/5"}`}
    >
      <Icon className={`mt-0.5 size-4 shrink-0 ${pending ? "text-amber-600 dark:text-amber-500" : "text-red-600 dark:text-red-500"}`} />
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
              {s.done ? <CircleCheck className="size-4 text-emerald-600 dark:text-emerald-500" /> : <Circle className="size-4 text-muted-foreground" />}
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

export function OverviewPage() {
  const me = useMe().data!
  const tenant = me.tenant!
  const [days, setDays] = useState("30")
  const stats = useApi<Stats>(["stats", days], `/v1/stats?days=${days}`)
  const s = stats.data
  const t = s?.totals ?? {}
  const tracking = tenant.track_opens || tenant.track_clicks || (t.opened ?? 0) > 0 || (t.clicked ?? 0) > 0
  const quotaPct = tenant.daily_quota > 0 ? Math.min(100, (tenant.used_today / tenant.daily_quota) * 100) : 0
  const tick = (d: string) => new Date(d + "T00:00:00Z").toLocaleDateString(undefined, { month: "short", day: "numeric", timeZone: "UTC" })

  return (
    <>
      <PageHeader
        title="Overview"
        description={tenant.name}
        actions={
          <Tabs value={days} onValueChange={setDays}>
            <TabsList>
              <TabsTrigger value="7">7 days</TabsTrigger>
              <TabsTrigger value="30">30 days</TabsTrigger>
              <TabsTrigger value="90">90 days</TabsTrigger>
            </TabsList>
          </Tabs>
        }
      />
      <StatusBanner tenant={tenant} />
      <GetStarted />
      <TileGrid>
        {s ? (
          <>
            <KpiTile i={0} label="Accepted" value={num(t.accepted ?? 0)} sub="API, SMTP and broadcasts" />
            <KpiTile i={1} label="Sent" value={num(t.sent ?? 0)} sub={`${num(t.dropped ?? 0)} dropped by suppressions`} />
            <KpiTile i={2} label="Delivery rate" value={pct(s.rates.delivery)} sub={`${num(t.deferred ?? 0)} deferrals`} />
            <KpiTile i={3} label="Bounce rate" value={pct(s.rates.bounce)} sub={`${num(t.bounced ?? 0)} bounced`} />
            <KpiTile i={4} label="Complaint rate" value={pct(s.rates.complaint, 2)} sub={`${num(t.complained ?? 0)} complaints`} />
            {tracking && <KpiTile i={5} label="Open rate" value={pct(s.rates.open)} sub={`${num(t.opened ?? 0)} opens`} />}
            {tracking && <KpiTile i={6} label="Click rate" value={pct(s.rates.click)} sub={`${num(t.clicked ?? 0)} clicks`} />}
          </>
        ) : (
          Array.from({ length: 5 }, (_, i) => <Skeleton key={i} className="h-[94px] rounded-lg" />)
        )}
      </TileGrid>

      <div className="mt-6 grid gap-6 lg:grid-cols-[1fr_18rem]">
        <Panel title="Daily delivery" className="min-w-0 rise" >
          <div className="p-4">
            {s ? (
              <ChartContainer config={chartConfig} className="aspect-auto h-64 w-full">
                <BarChart data={s.days} margin={{ left: -16, right: 4, top: 8 }}>
                  <CartesianGrid vertical={false} />
                  <XAxis dataKey="day" tickLine={false} axisLine={false} tickMargin={8} minTickGap={24} tickFormatter={tick} />
                  <YAxis tickLine={false} axisLine={false} allowDecimals={false} width={48} />
                  <ChartTooltip cursor={false} content={<ChartTooltipContent labelFormatter={(v) => tick(String(v))} />} />
                  <ChartLegend content={<ChartLegendContent />} />
                  <Bar dataKey="sent" stackId="a" fill="var(--color-sent)" />
                  <Bar dataKey="deferred" stackId="a" fill="var(--color-deferred)" />
                  <Bar dataKey="bounced" stackId="a" fill="var(--color-bounced)" radius={[3, 3, 0, 0]} />
                </BarChart>
              </ChartContainer>
            ) : (
              <Skeleton className="h-64 w-full" />
            )}
          </div>
        </Panel>
        <Panel title="Today" className="rise">
          <div className="grid gap-5 p-4">
            <div>
              <div className="flex items-baseline justify-between text-sm">
                <span className="text-muted-foreground">Daily quota</span>
                <span className="tabular-nums">
                  <span className="font-medium">{num(tenant.used_today)}</span>
                  <span className="text-muted-foreground"> / {num(tenant.daily_quota)}</span>
                </span>
              </div>
              <Progress value={quotaPct} className="mt-2 h-1.5" aria-label="Daily quota used" />
              <p className="mt-1.5 text-xs text-muted-foreground">Resets at midnight UTC.</p>
            </div>
            <dl className="grid gap-2 text-sm">
              <div className="flex justify-between"><dt className="text-muted-foreground">Account</dt><dd className="capitalize">{tenant.status}</dd></div>
              <div className="flex justify-between"><dt className="text-muted-foreground">IP pool</dt><dd className="capitalize">{tenant.pool}</dd></div>
              <div className="flex justify-between"><dt className="text-muted-foreground">Transactional lane</dt><dd>{tenant.transactional_allowed ? "On" : "Off"}</dd></div>
              <div className="flex justify-between"><dt className="text-muted-foreground">Broadcast review</dt><dd>{tenant.review_broadcasts ? "Required" : "Not required"}</dd></div>
            </dl>
            <Button variant="outline" size="sm" asChild>
              <Link to="/messages">View messages</Link>
            </Button>
          </div>
        </Panel>
      </div>
    </>
  )
}
