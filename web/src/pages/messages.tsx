import { useState, type FormEvent } from "react"
import { Link, useSearchParams } from "react-router"
import { ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Mail, Search, X } from "lucide-react"
import { toneDot, CopyButton, DefinitionList, EmptyState, ErrorNote, PageHeader, RowsSkeleton, StatusBadge, TestBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { MESSAGE_STATES, useApi, type Message, type MessageEvent, type Page } from "@/lib/api"
import { ago, dateTime, gap, label } from "@/lib/format"
import { explain } from "@/lib/smtp"
import { cn } from "@/lib/utils"

const PAGE = 50

export function MessagesPage() {
  const [params, setParams] = useSearchParams()
  const state = params.get("state") ?? ""
  const search0 = params.get("q") ?? ""
  const broadcast = params.get("broadcast_id") ?? ""
  const open = params.get("id")
  const [cursors, setCursors] = useState<string[]>([])
  const [search, setSearch] = useState(search0)
  const before = cursors.at(-1)

  const q = new URLSearchParams({ limit: String(PAGE) })
  if (state) q.set("state", state)
  if (search0) q.set("q", search0)
  if (broadcast) q.set("broadcast_id", broadcast)
  if (before) q.set("before", before)
  const list = useApi<Page<Message>>(["messages", q.toString()], `/v1/messages?${q}`)

  const update = (k: string, v: string | null) => {
    const p = new URLSearchParams(params)
    if (v) p.set(k, v)
    else p.delete(k)
    if (k !== "id") setCursors([])
    setParams(p, { replace: k !== "id" })
  }
  const onSearch = (e: FormEvent) => {
    e.preventDefault()
    update("q", search.trim() || null)
  }
  const filtered = !!(state || search0 || broadcast)
  const rows = list.data?.data

  return (
    <>
      <PageHeader title="Messages" />
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <form onSubmit={onSearch} className="relative w-full sm:w-72">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            aria-label="Search recipients"
            placeholder="Search recipients"
            className="pl-8"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
        </form>
        <Select value={state || "all"} onValueChange={(v) => update("state", v === "all" ? null : v)}>
          <SelectTrigger className="w-40" aria-label="State">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value="all">All states</SelectItem>
            {MESSAGE_STATES.map((s) => (
              <SelectItem key={s} value={s}>{label(s)}</SelectItem>
            ))}
          </SelectContent>
        </Select>
        {broadcast && (
          <Button variant="outline" size="sm" onClick={() => update("broadcast_id", null)} className="max-w-60">
            <span className="truncate">Broadcast {broadcast.slice(0, 8)}</span>
            <X />
          </Button>
        )}
        {filtered && (
          <Button variant="ghost" size="sm" onClick={() => { setSearch(""); setCursors([]); setParams({}) }}>
            Clear filters
          </Button>
        )}
      </div>

      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 && !before ? (
        filtered ? (
          <EmptyState icon={Search} title="No messages match these filters" action={<Button variant="outline" size="sm" onClick={() => setParams({})}>Clear filters</Button>} />
        ) : (
          <EmptyState
            icon={Mail}
            title="No messages yet"
            description="Messages appear here the moment the API or SMTP accepts them."
            action={<Button size="sm" asChild><Link to="/quickstart">Send your first message</Link></Button>}
          />
        )
      ) : (
        <div className="surface">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead className="md:w-[28%]">Recipient</TableHead>
                <TableHead className="hidden md:table-cell">Subject</TableHead>
                <TableHead className="w-24 sm:w-28">State</TableHead>
                <TableHead className="hidden w-28 lg:table-cell">Lane</TableHead>
                <TableHead className="hidden w-32 text-right sm:table-cell">Created</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={5} rows={8} />
              ) : (
                rows.map((m) => (
                  <TableRow
                    key={m.id}
                    className="cursor-pointer"
                    tabIndex={0}
                    onClick={() => update("id", m.id)}
                    onKeyDown={(e) => e.key === "Enter" && update("id", m.id)}
                    data-state={open === m.id ? "selected" : undefined}
                  >
                    <TableCell title={m.to}>
                      <div className="flex min-w-0 items-center gap-2">
                        <span className="truncate font-medium">{m.to}</span>
                        {m.test && <TestBadge />}
                      </div>
                    </TableCell>
                    <TableCell className="hidden md:table-cell">
                      <p className="truncate text-muted-foreground" title={m.subject ?? ""}>{m.subject ?? "(no subject)"}</p>
                      {m.last_reply && m.state !== "sent" && <p className="mt-0.5 truncate font-mono text-xs" title={m.last_reply}>{m.last_reply}</p>}
                    </TableCell>
                    <TableCell><StatusBadge value={m.state} /></TableCell>
                    <TableCell className="hidden text-muted-foreground lg:table-cell">{label(m.lane)}</TableCell>
                    <TableCell className="hidden text-right text-muted-foreground tabular-nums sm:table-cell" title={dateTime(m.created_at)}>{ago(m.created_at)}</TableCell>
                  </TableRow>
                ))
              )}
            </TableBody>
          </Table>
          {(cursors.length > 0 || !!list.data?.next_before) && (<div className="flex items-center justify-between border-t px-3 py-2">
            <span className="text-xs text-muted-foreground">{rows ? `${rows.length} shown` : ""}</span>
            <div className="flex gap-1">
              <Button variant="ghost" size="sm" disabled={!cursors.length} onClick={() => setCursors(cursors.slice(0, -1))}>
                <ChevronLeft /> Newer
              </Button>
              <Button variant="ghost" size="sm" disabled={!list.data?.next_before} onClick={() => setCursors([...cursors, list.data!.next_before!])}>
                Older <ChevronRight />
              </Button>
            </div>
          </div>)}
        </div>
      )}
      <MessageSheet id={open} onClose={() => update("id", null)} ids={rows?.map((r) => r.id) ?? []} onOpen={(id) => update("id", id)} />
    </>
  )
}

type MessageDetail = Message & { events: MessageEvent[] }

/** The whole trip of one message: each step, how long after the last, and what a refusal means. */
function Trace({ events }: { events: MessageEvent[] }) {
  return (
    <ol className="grid">
      {events.map((e, i) => {
        const prev = events[i - 1]
        const why = explain(e.enhanced_code, e.smtp_code)
        const last = i === events.length - 1
        return (
          <li key={e.id} className="grid grid-cols-[4.5rem_auto_minmax(0,1fr)] gap-x-3">
            <time className="pt-px text-right text-xs leading-5 text-muted-foreground tabular-nums" dateTime={e.at} title={dateTime(e.at)}>
              {prev ? `+${gap(new Date(e.at).getTime() - new Date(prev.at).getTime())}` : new Date(e.at).toLocaleTimeString(undefined, { timeStyle: "short" })}
            </time>
            <span className="flex flex-col items-center pt-1.5" aria-hidden>
              <span className={cn("size-2 shrink-0 rounded-full", toneDot(e.type))} />
              {!last && <span className="mt-1.5 w-px flex-1 bg-border" />}
            </span>
            <div className={cn("min-w-0", !last && "pb-5")}>
              <p className="text-sm leading-5 font-medium">
                {label(e.type)}
                {e.bounce_kind && <span className="font-normal text-muted-foreground"> ({e.bounce_kind} bounce)</span>}
              </p>
              {why && <p className="mt-0.5 text-sm text-pretty text-muted-foreground">{why}</p>}
              {e.detail && <p className="mt-1.5 font-mono text-xs leading-5 wrap-anywhere text-muted-foreground">{e.detail}</p>}
            </div>
          </li>
        )
      })}
    </ol>
  )
}

function MessageSheet({ id, onClose, ids, onOpen }: { id: string | null; onClose: () => void; ids: string[]; onOpen: (id: string) => void }) {
  const msg = useApi<MessageDetail>(["message", id], id ? `/v1/messages/${id}` : null)
  const m = msg.data
  const at = id ? ids.indexOf(id) : -1
  const step = (by: number) => {
    const next = at < 0 ? undefined : ids[at + by]
    if (next) onOpen(next)
  }
  // The reply already sits in the trace when the last event carries it.
  const loose = m?.last_reply && !m.events.some((e) => e.detail === m.last_reply)
  return (
    <Sheet open={!!id} onOpenChange={(o) => !o && onClose()}>
      <SheetContent
        className="w-full gap-0 overflow-y-auto sm:max-w-lg"
        onKeyDown={(e) => {
          if (e.target instanceof HTMLInputElement) return
          if (e.key === "ArrowDown" || e.key === "j") { e.preventDefault(); step(1) }
          if (e.key === "ArrowUp" || e.key === "k") { if (e.ctrlKey || e.metaKey) return; e.preventDefault(); step(-1) }
        }}
      >
        <SheetHeader className="border-b p-5">
          {at >= 0 && (
            <div className="mb-2 -ml-2 flex items-center gap-1">
              <Button variant="ghost" size="icon-sm" aria-label="Newer message" title="Newer (up arrow)" disabled={at === 0} onClick={() => step(-1)}><ChevronUp /></Button>
              <Button variant="ghost" size="icon-sm" aria-label="Older message" title="Older (down arrow)" disabled={at === ids.length - 1} onClick={() => step(1)}><ChevronDown /></Button>
            </div>
          )}
          <SheetTitle className="pr-6 text-lg leading-6 tracking-tight">{m ? m.subject ?? "(no subject)" : "Message"}</SheetTitle>
          <SheetDescription className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1">
            {m ? (
              <>
                <span className="text-foreground"><StatusBadge value={m.state} /></span>
                {m.test && <TestBadge />}
                <span className="truncate">to {m.to}</span>
              </>
            ) : "Loading"}
          </SheetDescription>
        </SheetHeader>
        <ErrorNote error={msg.error} className="p-5" />
        {!m ? (
          !msg.error && <div className="grid gap-4 p-5">{Array.from({ length: 5 }, (_, i) => <Skeleton key={i} className="h-5" />)}</div>
        ) : (
          <>
            <div className="py-5 pr-5 pl-2">
              <h3 className="sr-only">Delivery trace</h3>
              <Trace events={m.events} />
              {loose && <p className="mt-4 ml-3 font-mono text-xs leading-5 wrap-anywhere text-muted-foreground">Last server reply: {m.last_reply}</p>}
            </div>
            <div className="border-t p-5">
              <DefinitionList
                items={[
                  ["From", m.from],
                  ["Accepted", dateTime(m.created_at)],
                  ["Lane", label(m.lane)],
                  ["Source", m.source === "api" || m.source === "smtp" || m.source === "mcp" ? m.source.toUpperCase() : label(m.source)],
                  ["Attempts", m.attempts],
                  ...(m.broadcast_id
                    ? [["Broadcast", <Link className="underline underline-offset-4" to={`/broadcasts/${m.broadcast_id}`}>{m.broadcast_id.slice(0, 8)}</Link>] as [string, React.ReactNode]]
                    : []),
                  ["Message ID", <span className="flex items-center gap-1"><code className="truncate font-mono text-xs">{m.id}</code><CopyButton value={m.id} label="Copy message ID" /></span>],
                ]}
              />
            </div>
            {m.metadata != null && typeof m.metadata === "object" && Object.keys(m.metadata).length > 0 && (
              <div className="border-t p-5">
                <h3 className="mb-2 text-sm font-medium">Metadata</h3>
                <pre className="font-mono text-xs leading-5 whitespace-pre-wrap wrap-anywhere text-muted-foreground">{JSON.stringify(m.metadata, null, 2)}</pre>
              </div>
            )}
          </>
        )}
      </SheetContent>
    </Sheet>
  )
}
