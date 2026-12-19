import { Link } from "react-router"
import { ArrowRight } from "lucide-react"
import { ErrorNote, KpiTile, PageHeader, Panel, TileGrid } from "@/components/common"
import { Skeleton } from "@/components/ui/skeleton"
import { useApi } from "@/lib/api"
import { duration, num, pct } from "@/lib/format"

export type OpOverview = {
  tenants: Record<string, number>
  queue: Record<string, number>
  oldest_due_seconds: number | null
  last_24h: Record<string, number>
  pending_reviews: number
  open_abuse_reports: number
  paused_ip_sites: number
  active_ips: number
}

function Attention({ to, count, label }: { to: string; count: number; label: string }) {
  return (
    <Link to={to} className="group flex items-center justify-between gap-3 px-4 py-3 text-sm transition-colors hover:bg-muted/50">
      <span className="flex items-center gap-2">
        <span className={`size-1.5 rounded-full ${count ? "bg-amber-500" : "bg-emerald-500"}`} aria-hidden />
        {label}
      </span>
      <span className="flex items-center gap-2 text-muted-foreground tabular-nums">
        {num(count)} <ArrowRight className="size-4 transition-transform group-hover:translate-x-0.5" />
      </span>
    </Link>
  )
}

export function AdminOverviewPage() {
  const o = useApi<OpOverview>(["admin", "overview"], "/admin/overview", { refetchInterval: 30_000 })
  const d = o.data
  const sent = d?.last_24h.sent ?? 0
  const bounced = d?.last_24h.bounced ?? 0
  return (
    <>
      <PageHeader title="Operator overview" description="Platform health across every account." />
      <ErrorNote error={o.error} className="mb-4" />
      {!d ? (
        <TileGrid>{Array.from({ length: 8 }, (_, i) => <Skeleton key={i} className="h-[94px] rounded-lg" />)}</TileGrid>
      ) : (
        <>
          <p className="mb-2 text-xs font-medium text-muted-foreground">Last 24 hours</p>
          <TileGrid>
            <KpiTile i={0} label="Sent" value={num(sent)} sub={`${num(d.last_24h.dropped ?? 0)} dropped by suppressions`} />
            <KpiTile i={1} label="Bounce rate" value={pct(sent + bounced ? bounced / (sent + bounced) : null)} sub={`${num(bounced)} bounced`} />
            <KpiTile i={2} label="Complaints" value={num(d.last_24h.complained ?? 0)} />
            <KpiTile i={3} label="Deferrals" value={num(d.last_24h.deferred ?? 0)} />
          </TileGrid>
          <p className="mt-6 mb-2 text-xs font-medium text-muted-foreground">Right now</p>
          <TileGrid>
            <KpiTile i={4} label="Queued" value={num(d.queue.queued ?? 0)} sub={`${num(d.queue.sending ?? 0)} sending`} />
            <KpiTile i={5} label="Deferred" value={num(d.queue.deferred ?? 0)} sub={`Oldest due ${duration(d.oldest_due_seconds)}`} />
            <KpiTile i={6} label="Held for review" value={num(d.queue.held ?? 0)} />
            <KpiTile i={7} label="Active IPs" value={num(d.active_ips)} sub={`${num(d.paused_ip_sites)} IP/site pairs paused`} />
          </TileGrid>
          <div className="mt-6 grid items-start gap-6 lg:grid-cols-2">
            <Panel title="Needs attention" className="rise">
              <div className="divide-y">
                <Attention to="/operator/tenants?status=pending" count={d.tenants.pending ?? 0} label="Accounts awaiting approval" />
                <Attention to="/operator/reviews" count={d.pending_reviews} label="Broadcasts awaiting review" />
                <Attention to="/operator/abuse" count={d.open_abuse_reports} label="Open abuse reports" />
                <Attention to="/operator/ips" count={d.paused_ip_sites} label="Paused IP/site pairs" />
              </div>
            </Panel>
            <Panel title="Accounts" className="rise">
              <div className="grid grid-cols-2 gap-px bg-border sm:grid-cols-4">
                {["active", "pending", "paused", "rejected"].map((s) => (
                  <Link key={s} to={`/operator/tenants?status=${s}`} className="bg-card p-4 transition-colors hover:bg-muted/50">
                    <p className="text-xs text-muted-foreground capitalize">{s}</p>
                    <p className="mt-1 text-xl font-semibold tabular-nums">{num(d.tenants[s] ?? 0)}</p>
                  </Link>
                ))}
              </div>
            </Panel>
          </div>
        </>
      )}
    </>
  )
}
