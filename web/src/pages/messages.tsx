import { useState, type FormEvent } from "react"
import { Link, useSearchParams } from "react-router"
import { ChevronLeft, ChevronRight, Mail, Search, X } from "lucide-react"
import { toneDot, CopyButton, DefinitionList, EmptyState, ErrorNote, PageHeader, RowsSkeleton, StatusBadge, TestBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { MESSAGE_STATES, useApi, type Message, type MessageEvent, type Page } from "@/lib/api"
import { ago, dateTime, label } from "@/lib/format"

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
      <PageHeader title="Messages" description="Every message accepted for this account, newest first." />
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
        <div className="rounded-lg border">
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
                    <TableCell className="hidden truncate text-muted-foreground md:table-cell" title={m.subject ?? ""}>{m.subject ?? "–"}</TableCell>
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
      <MessageSheet id={open} onClose={() => update("id", null)} />
    </>
  )
}

type MessageDetail = Message & { events: MessageEvent[] }

function MessageSheet({ id, onClose }: { id: string | null; onClose: () => void }) {
  const msg = useApi<MessageDetail>(["message", id], id ? `/v1/messages/${id}` : null)
  const m = msg.data
  return (
    <Sheet open={!!id} onOpenChange={(o) => !o && onClose()}>
      <SheetContent className="w-full gap-0 overflow-y-auto sm:max-w-lg">
        <SheetHeader className="border-b">
          <SheetTitle className="truncate pr-6">{m?.subject ?? (m ? "(no subject)" : "Message")}</SheetTitle>
          <SheetDescription className="truncate">{m ? `To ${m.to}` : "Loading…"}</SheetDescription>
        </SheetHeader>
        <ErrorNote error={msg.error} className="p-4" />
        {!m ? (
          !msg.error && <div className="grid gap-3 p-4">{Array.from({ length: 6 }, (_, i) => <Skeleton key={i} className="h-4" />)}</div>
        ) : (
          <div className="grid gap-6 p-4">
            <DefinitionList
              items={[
                ["State", <span className="flex items-center gap-2"><StatusBadge value={m.state} />{m.test && <TestBadge />}</span>],
                ["From", m.from],
                ["Lane", label(m.lane)],
                ["Source", label(m.source)],
                ["Attempts", m.attempts],
                ["Created", dateTime(m.created_at)],
                ["Updated", dateTime(m.updated_at)],
                ...(m.broadcast_id
                  ? [["Broadcast", <Link className="underline-offset-4 hover:underline" to={`/broadcasts/${m.broadcast_id}`}>{m.broadcast_id.slice(0, 8)}</Link>] as [string, React.ReactNode]]
                  : []),
                ["Message ID", <span className="flex items-center gap-1"><code className="truncate font-mono text-xs">{m.id}</code><CopyButton value={m.id} label="Copy message ID" /></span>],
              ]}
            />
            {m.last_reply && (
              <div>
                <p className="mb-1.5 text-xs font-medium text-muted-foreground">Last server reply</p>
                <pre className="rounded-md border bg-muted/40 p-3 font-mono text-xs whitespace-pre-wrap break-all">{m.last_reply}</pre>
              </div>
            )}
            {m.metadata != null && typeof m.metadata === "object" && Object.keys(m.metadata).length > 0 && (
              <div>
                <p className="mb-1.5 text-xs font-medium text-muted-foreground">Metadata</p>
                <pre className="rounded-md border bg-muted/40 p-3 font-mono text-xs whitespace-pre-wrap break-all">{JSON.stringify(m.metadata, null, 2)}</pre>
              </div>
            )}
            <div>
              <p className="mb-3 text-xs font-medium text-muted-foreground">Events</p>
              <ol className="relative grid gap-4 border-l pl-5">
                {m.events.map((e, i) => (
                  <li key={e.id} className="relative rise" style={{ "--i": i } as React.CSSProperties}>
                    <span className={`absolute top-1.5 -left-[24.5px] size-2 rounded-full ring-4 ring-background ${toneDot(e.type)}`} aria-hidden />
                    <div className="flex items-baseline justify-between gap-3">
                      <span className="text-sm font-medium">{label(e.type)}</span>
                      <time className="shrink-0 text-xs text-muted-foreground tabular-nums">{dateTime(e.at)}</time>
                    </div>
                    {(e.smtp_code || e.enhanced_code || e.bounce_kind) && (
                      <p className="mt-1 font-mono text-xs text-muted-foreground">
                        {[e.smtp_code, e.enhanced_code, e.bounce_kind && `${e.bounce_kind} bounce`].filter(Boolean).join(" · ")}
                      </p>
                    )}
                    {e.detail && <p className="mt-1 text-xs break-words text-muted-foreground">{e.detail}</p>}
                  </li>
                ))}
              </ol>
            </div>
          </div>
        )}
      </SheetContent>
    </Sheet>
  )
}
