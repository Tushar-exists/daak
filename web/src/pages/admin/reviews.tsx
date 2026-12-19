import { useState } from "react"
import { toast } from "sonner"
import { ListChecks } from "lucide-react"
import { Confirm, EmptyState, ErrorNote, PageHeader, Panel } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Label } from "@/components/ui/label"
import { Skeleton } from "@/components/ui/skeleton"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { api, useApi, useWrite, type Page } from "@/lib/api"
import { ago, dateTime, num } from "@/lib/format"

type Review = {
  id: string
  tenant_id: string
  tenant_name: string
  from: string
  subject: string
  text: string | null
  html: string | null
  total: number
  held: number
  created_at: string
}

function ReviewCard({ r }: { r: Review }) {
  const [trust, setTrust] = useState(false)
  const keys = [["admin", "reviews"], ["admin", "overview"]]
  const approve = useWrite(() => api<{ released: number }>("POST", `/admin/broadcasts/${r.id}/approve`, { trust_tenant: trust }), keys)
  const reject = useWrite(() => api<{ cancelled: number }>("POST", `/admin/broadcasts/${r.id}/reject`), keys)
  const busy = approve.isPending || reject.isPending
  return (
    <Panel
      className="overflow-hidden rise"
      title={<span className="flex min-w-0 flex-col"><span className="truncate">{r.subject}</span><span className="truncate text-xs font-normal text-muted-foreground">{r.tenant_name} · {r.from}</span></span>}
      actions={<span className="shrink-0 text-xs text-muted-foreground tabular-nums" title={dateTime(r.created_at)}>{num(r.held)} held · {ago(r.created_at)}</span>}
    >
      <Tabs defaultValue={r.html ? "html" : "text"} className="p-4">
        <TabsList>
          {r.html && <TabsTrigger value="html">HTML</TabsTrigger>}
          {r.text && <TabsTrigger value="text">Plain text</TabsTrigger>}
        </TabsList>
        {r.html && (
          <TabsContent value="html">
            <iframe title={`Content of ${r.subject}`} sandbox="" srcDoc={r.html} className="h-80 w-full rounded-md border bg-white" />
          </TabsContent>
        )}
        {r.text && (
          <TabsContent value="text">
            <pre className="max-h-80 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs whitespace-pre-wrap">{r.text}</pre>
          </TabsContent>
        )}
        {!r.html && !r.text && <p className="text-sm text-muted-foreground">Sent from a stored template; the body is rendered per recipient.</p>}
      </Tabs>
      <div className="flex flex-wrap items-center justify-between gap-3 border-t px-4 py-3">
        <Label className="flex items-center gap-2 text-sm font-normal">
          <Checkbox checked={trust} onCheckedChange={(v) => setTrust(v === true)} />
          Trust {r.tenant_name}: skip review for future broadcasts
        </Label>
        <div className="flex gap-2">
          <Confirm
            trigger={<Button variant="outline" size="sm" disabled={busy}>Reject</Button>}
            title="Reject this broadcast?"
            description={`All ${num(r.held)} held messages are cancelled. The tenant sees the broadcast as rejected.`}
            action="Reject broadcast"
            onConfirm={() => reject.mutate(undefined, { onSuccess: (x) => toast.success(`Rejected, ${num(x.cancelled)} messages cancelled`), onError: (e) => toast.error(e.message) })}
          />
          <Button size="sm" disabled={busy} onClick={() => approve.mutate(undefined, { onSuccess: (x) => toast.success(`Approved, ${num(x.released)} messages released`), onError: (e) => toast.error(e.message) })}>
            Approve and send
          </Button>
        </div>
      </div>
    </Panel>
  )
}

export function ReviewsPage() {
  const list = useApi<Page<Review>>(["admin", "reviews"], "/admin/reviews", { refetchInterval: 30_000 })
  const rows = list.data?.data
  return (
    <>
      <PageHeader title="Review queue" description="Broadcasts from accounts under review wait here, oldest first, until approved." />
      <ErrorNote error={list.error} className="mb-3" />
      {!rows ? (
        <Skeleton className="h-96" />
      ) : rows.length === 0 ? (
        <EmptyState icon={ListChecks} title="Nothing to review" description="New broadcasts from accounts that need review will show up here." />
      ) : (
        <div className="grid gap-6">{rows.map((r) => <ReviewCard key={r.id} r={r} />)}</div>
      )}
    </>
  )
}
