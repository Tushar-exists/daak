import { Inbox } from "lucide-react"
import { EmptyState, ErrorNote, PageHeader, Panel, RowsSkeleton } from "@/components/common"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { useApi } from "@/lib/api"
import { duration, num } from "@/lib/format"

type Queue = {
  by_site: Array<{ site: string | null; queued: number; deferred: number; oldest_seconds: number | null }>
  by_tenant: Array<{ tenant_id: string; name: string; queued: number; deferred: number; held: number }>
}

export function QueuePage() {
  const q = useApi<Queue>(["admin", "queue"], "/admin/queue", { refetchInterval: 10_000 })
  const d = q.data
  const empty = d && d.by_site.length === 0 && d.by_tenant.length === 0
  return (
    <>
      <PageHeader title="Queue" description="Mail waiting to go out, by receiving site and by account. Refreshes every 10 seconds." />
      <ErrorNote error={q.error} className="mb-3" />
      {empty ? (
        <EmptyState icon={Inbox} title="The queue is empty" description="Everything accepted has been delivered or has finished." />
      ) : (
        <div className="grid items-start gap-6 lg:grid-cols-2">
          <Panel title="By site">
            <Table className="table-fixed">
              <TableHeader>
                <TableRow>
                  <TableHead>Site</TableHead>
                  <TableHead className="w-20 text-right">Queued</TableHead>
                  <TableHead className="w-20 text-right">Deferred</TableHead>
                  <TableHead className="w-20 text-right">Oldest</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {!d ? <RowsSkeleton cols={4} rows={4} /> : d.by_site.map((s) => (
                  <TableRow key={s.site ?? "?"}>
                    <TableCell className="truncate font-medium" title={s.site ?? ""}>{s.site ?? "Unknown"}</TableCell>
                    <TableCell className="text-right tabular-nums">{num(s.queued)}</TableCell>
                    <TableCell className={`text-right tabular-nums ${s.deferred ? "text-amber-600 dark:text-amber-500" : ""}`}>{num(s.deferred)}</TableCell>
                    <TableCell className="text-right text-muted-foreground tabular-nums">{duration(s.oldest_seconds)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Panel>
          <Panel title="By account">
            <Table className="table-fixed">
              <TableHeader>
                <TableRow>
                  <TableHead>Account</TableHead>
                  <TableHead className="w-20 text-right">Queued</TableHead>
                  <TableHead className="w-20 text-right">Deferred</TableHead>
                  <TableHead className="w-20 text-right">Held</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {!d ? <RowsSkeleton cols={4} rows={4} /> : d.by_tenant.map((t) => (
                  <TableRow key={t.tenant_id}>
                    <TableCell className="truncate font-medium" title={t.name}>{t.name}</TableCell>
                    <TableCell className="text-right tabular-nums">{num(t.queued)}</TableCell>
                    <TableCell className={`text-right tabular-nums ${t.deferred ? "text-amber-600 dark:text-amber-500" : ""}`}>{num(t.deferred)}</TableCell>
                    <TableCell className="text-right tabular-nums">{num(t.held)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          </Panel>
        </div>
      )}
    </>
  )
}
