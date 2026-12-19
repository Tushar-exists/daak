import { useState } from "react"
import { toast } from "sonner"
import { ShieldAlert } from "lucide-react"
import { EmptyState, ErrorNote, PageHeader, RowsSkeleton, StatusBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Label } from "@/components/ui/label"
import { Switch } from "@/components/ui/switch"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, useApi, useWrite, type Page } from "@/lib/api"
import { ago, dateTime } from "@/lib/format"

type Report = { id: string; to: string; is_arf: boolean; from: string | null; subject: string | null; raw: string; handled_at: string | null; received_at: string }

export function AbusePage() {
  const [all, setAll] = useState(false)
  const list = useApi<Page<Report>>(["admin", "abuse", all], `/admin/abuse${all ? "?all=true" : ""}`)
  const handled = useWrite((id: string) => api("POST", `/admin/abuse/${id}/handled`), [["admin", "abuse"], ["admin", "overview"]])
  const [view, setView] = useState<Report | null>(null)
  const rows = list.data?.data
  const markHandled = (r: Report) =>
    handled.mutate(r.id, { onSuccess: () => { toast.success("Marked as handled"); setView(null) }, onError: (e) => toast.error(e.message) })
  return (
    <>
      <PageHeader
        title="Abuse desk"
        description="Reports to abuse@, fbl@ and postmaster@ that couldn't be matched to a message automatically."
        actions={
          <div className="flex items-center gap-2">
            <Switch id="all" checked={all} onCheckedChange={setAll} />
            <Label htmlFor="all" className="font-normal">Show handled</Label>
          </div>
        }
      />
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 ? (
        <EmptyState icon={ShieldAlert} title={all ? "No reports received" : "No open reports"} description="Matched complaints suppress the recipient and notify the tenant automatically." />
      ) : (
        <div className="rounded-lg border">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead>Report</TableHead>
                <TableHead className="hidden w-36 md:table-cell">Sent to</TableHead>
                <TableHead className="w-24">Type</TableHead>
                <TableHead className="hidden w-28 sm:table-cell">Status</TableHead>
                <TableHead className="w-28 text-right">Received</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? <RowsSkeleton cols={5} rows={4} /> : rows.map((r) => (
                <TableRow key={r.id} className="cursor-pointer" tabIndex={0} onClick={() => setView(r)} onKeyDown={(e) => e.key === "Enter" && setView(r)}>
                  <TableCell>
                    <p className="truncate font-medium" title={r.subject ?? ""}>{r.subject ?? "(no subject)"}</p>
                    <p className="truncate text-xs text-muted-foreground" title={r.from ?? ""}>{r.from ?? "Unknown sender"}</p>
                  </TableCell>
                  <TableCell className="hidden truncate text-muted-foreground md:table-cell" title={r.to}>{r.to}</TableCell>
                  <TableCell>{r.is_arf ? "ARF" : "Free text"}</TableCell>
                  <TableCell className="hidden sm:table-cell"><StatusBadge value={r.handled_at ? "handled" : "open"} tone={r.handled_at ? "neutral" : "warning"} /></TableCell>
                  <TableCell className="text-right text-muted-foreground" title={dateTime(r.received_at)}>{ago(r.received_at)}</TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
        </div>
      )}
      <Dialog open={!!view} onOpenChange={(o) => !o && setView(null)}>
        <DialogContent className="sm:max-w-3xl [&>*]:min-w-0">
          <DialogHeader>
            <DialogTitle className="truncate pr-6">{view?.subject ?? "(no subject)"}</DialogTitle>
            <DialogDescription className="truncate">From {view?.from ?? "unknown"} to {view?.to} · {dateTime(view?.received_at)}</DialogDescription>
          </DialogHeader>
          <pre className="max-h-[60vh] overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs whitespace-pre-wrap break-all">{view?.raw}</pre>
          <div className="flex justify-end">
            {view && !view.handled_at ? (
              <Button size="sm" disabled={handled.isPending} onClick={() => markHandled(view)}>Mark as handled</Button>
            ) : (
              <span className="text-sm text-muted-foreground">Handled {dateTime(view?.handled_at)}</span>
            )}
          </div>
        </DialogContent>
      </Dialog>
    </>
  )
}
