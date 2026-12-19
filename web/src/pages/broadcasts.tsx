import { useState } from "react"
import { Link, useNavigate, useParams } from "react-router"
import { toast } from "sonner"
import { ArrowLeft, ChevronLeft, ChevronRight, Send } from "lucide-react"
import { Confirm, DefinitionList, EmptyState, ErrorNote, KpiTile, PageHeader, Panel, RowsSkeleton, StatusBadge, TileGrid } from "@/components/common"
import { FINAL, StateBar } from "@/components/state-bar"
import { Button } from "@/components/ui/button"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, useApi, useWrite, type Broadcast, type Page } from "@/lib/api"
import { ago, dateTime, num } from "@/lib/format"

function progress(b: Broadcast) {
  const done = FINAL.reduce((a, k) => a + (b.counts[k] ?? 0), 0)
  return b.total ? done / b.total : 1
}

function broadcastStatus(b: Broadcast): string {
  if (b.review_state === "pending") return "pending"
  if (b.review_state === "rejected") return "rejected"
  if (b.cancelled_at) return "cancelled"
  if (new Date(b.send_at) > new Date() && !(b.counts.sent ?? 0)) return "scheduled"
  return progress(b) >= 1 ? "done" : "sending"
}

const STATUS_TONE = { pending: "warning", rejected: "negative", cancelled: "neutral", scheduled: "info", done: "positive", sending: "info" } as const

function BroadcastStatus({ b }: { b: Broadcast }) {
  const s = broadcastStatus(b)
  const text = s === "pending" ? "in_review" : s
  return <StatusBadge value={text} tone={STATUS_TONE[s as keyof typeof STATUS_TONE]} />
}

export function BroadcastsPage() {
  const [cursors, setCursors] = useState<string[]>([])
  const before = cursors.at(-1)
  const list = useApi<Page<Broadcast>>(["broadcasts", before ?? ""], `/v1/broadcasts?limit=20${before ? `&before=${encodeURIComponent(before)}` : ""}`, { refetchInterval: 10_000 })
  const nav = useNavigate()
  const rows = list.data?.data
  return (
    <>
      <PageHeader title="Broadcasts" description="One message to many recipients, each with their own variables." />
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 && !before ? (
        <EmptyState
          icon={Send}
          title="No broadcasts yet"
          description="Send to up to 100,000 recipients in one call with POST /v1/broadcasts."
          action={<Button size="sm" asChild><Link to="/quickstart#broadcast">See the example</Link></Button>}
        />
      ) : (
        <div className="rounded-lg border">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead>Subject</TableHead>
                <TableHead className="w-32">Status</TableHead>
                <TableHead className="hidden w-[24%] md:table-cell">Progress</TableHead>
                <TableHead className="w-24 text-right">Recipients</TableHead>
                <TableHead className="hidden w-32 text-right sm:table-cell">Created</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={5} />
              ) : (
                rows.map((b) => (
                  <TableRow key={b.id} className="cursor-pointer" tabIndex={0} onClick={() => nav(`/broadcasts/${b.id}`)} onKeyDown={(e) => e.key === "Enter" && nav(`/broadcasts/${b.id}`)}>
                    <TableCell>
                      <p className="truncate font-medium" title={b.subject}>{b.subject}</p>
                      <p className="truncate text-xs text-muted-foreground" title={b.from}>{b.from}</p>
                    </TableCell>
                    <TableCell><BroadcastStatus b={b} /></TableCell>
                    <TableCell className="hidden md:table-cell">
                      <div className="flex items-center gap-2">
                        <StateBar counts={b.counts} total={b.total} className="flex-1" />
                        <span className="w-9 text-right text-xs text-muted-foreground tabular-nums">{Math.round(progress(b) * 100)}%</span>
                      </div>
                    </TableCell>
                    <TableCell className="text-right tabular-nums">{num(b.total)}</TableCell>
                    <TableCell className="hidden text-right text-muted-foreground sm:table-cell" title={dateTime(b.created_at)}>{ago(b.created_at)}</TableCell>
                  </TableRow>
                ))
              )}
            </TableBody>
          </Table>
          {(cursors.length > 0 || !!list.data?.next_before) && (<div className="flex justify-end gap-1 border-t px-3 py-2">
            <Button variant="ghost" size="sm" disabled={!cursors.length} onClick={() => setCursors(cursors.slice(0, -1))}><ChevronLeft /> Newer</Button>
            <Button variant="ghost" size="sm" disabled={!list.data?.next_before} onClick={() => setCursors([...cursors, list.data!.next_before!])}>Older <ChevronRight /></Button>
          </div>)}
        </div>
      )}
    </>
  )
}

export function BroadcastDetailPage() {
  const { id } = useParams()
  const detail = useApi<Broadcast>(["broadcast", id], `/v1/broadcasts/${id}`, { refetchInterval: 5_000 })
  const cancel = useWrite(() => api("DELETE", `/v1/broadcasts/${id}`), [["broadcast", id], ["broadcasts"]])
  const b = detail.data
  const c = b?.counts ?? {}
  const open = (c.queued ?? 0) + (c.deferred ?? 0) + (c.held ?? 0)

  return (
    <>
      <Link to="/broadcasts" className="mb-3 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
        <ArrowLeft className="size-4" /> Broadcasts
      </Link>
      <ErrorNote error={detail.error} />
      {!b ? (
        !detail.error && <Skeleton className="h-40" />
      ) : (
        <>
          <PageHeader
            title={b.subject}
            description={<BroadcastStatus b={b} />}
            actions={
              <>
                <Button variant="outline" size="sm" asChild>
                  <Link to={`/messages?broadcast_id=${b.id}`}>View messages</Link>
                </Button>
                {!b.cancelled_at && open > 0 && (
                  <Confirm
                    trigger={<Button variant="outline" size="sm" disabled={cancel.isPending}>Cancel broadcast</Button>}
                    title="Cancel this broadcast?"
                    description={`${num(open)} messages not yet handed to a receiving server (including any held for review) will be cancelled. Messages already delivered or in flight are not affected.`}
                    action="Cancel broadcast"
                    onConfirm={() => cancel.mutate(undefined, { onSuccess: () => toast.success("Broadcast cancelled"), onError: (e) => toast.error(e.message) })}
                  />
                )}
              </>
            }
          />
          <TileGrid min={9}>
            <KpiTile i={0} label="Recipients" value={num(b.total)} />
            <KpiTile i={1} label="Sent" value={num(c.sent ?? 0)} />
            <KpiTile i={2} label="Bounced" value={num(c.bounced ?? 0)} />
            <KpiTile i={3} label="In queue" value={num((c.queued ?? 0) + (c.deferred ?? 0) + (c.sending ?? 0))} sub={c.held ? `${num(c.held)} held for review` : undefined} />
            <KpiTile i={4} label="Dropped" value={num(c.dropped ?? 0)} sub="Suppressed recipients" />
          </TileGrid>
          <div className="mt-6 grid items-start gap-6 lg:grid-cols-2">
            <Panel title="Progress" className="rise">
              <div className="p-4">
                <p className="mb-3 text-2xl font-semibold tabular-nums">{Math.round(progress(b) * 100)}%<span className="ml-2 text-sm font-normal text-muted-foreground">finished</span></p>
                <StateBar counts={c} total={b.total} legend />
              </div>
            </Panel>
            <Panel title="Details" className="rise">
              <div className="p-4">
                <DefinitionList
                  items={[
                    ["From", b.from],
                    ["Send at", dateTime(b.send_at)],
                    ["Created", dateTime(b.created_at)],
                    ...(b.cancelled_at ? [["Cancelled", dateTime(b.cancelled_at)] as [string, string]] : []),
                    ["ID", <code className="font-mono text-xs">{b.id}</code>],
                  ]}
                />
              </div>
            </Panel>
          </div>
        </>
      )}
    </>
  )
}
