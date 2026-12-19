import { useState, type FormEvent } from "react"
import { toast } from "sonner"
import { ChevronLeft, ChevronRight, Loader2, Plus, Search, ShieldBan } from "lucide-react"
import { Confirm, EmptyState, ErrorNote, Field, PageHeader, RowsSkeleton } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, get, useApi, useWrite, type ApiError, type Page, type Suppression } from "@/lib/api"
import { date, dateTime, label } from "@/lib/format"

type Lookup = { email: string; suppressed: boolean; entries: Array<{ global: boolean; reason: string; scope: string; created_at: string }> }

const SCOPE = { all: "All mail", bulk: "Bulk only" } as Record<string, string>

function AddSuppression({ trigger }: { trigger: React.ReactNode }) {
  const [open, setOpen] = useState(false)
  const [email, setEmail] = useState("")
  const [reason, setReason] = useState("manual")
  const [scope, setScope] = useState("all")
  const add = useWrite(() => api("POST", "/v1/suppressions", { email, reason, scope }), [["suppressions"]])
  const submit = (e: FormEvent) => {
    e.preventDefault()
    add.mutate(undefined, { onSuccess: () => { toast.success(`${email} suppressed`); setOpen(false); setEmail("") } })
  }
  return (
    <Dialog open={open} onOpenChange={(o) => { setOpen(o); if (!o) add.reset() }}>
      <DialogTrigger asChild>{trigger}</DialogTrigger>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Suppress an address</DialogTitle>
            <DialogDescription>Sends to a suppressed address are dropped before they leave.</DialogDescription>
          </DialogHeader>
          <Field label="Email" htmlFor="s-email">
            <Input id="s-email" type="email" required autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
          </Field>
          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="Reason" htmlFor="s-reason">
              <Select value={reason} onValueChange={setReason}>
                <SelectTrigger id="s-reason" className="w-full"><SelectValue /></SelectTrigger>
                <SelectContent>
                  <SelectItem value="manual">Manual</SelectItem>
                  <SelectItem value="unsubscribe">Unsubscribe</SelectItem>
                  <SelectItem value="complaint">Complaint</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            <Field label="Blocks" htmlFor="s-scope">
              <Select value={scope} onValueChange={setScope}>
                <SelectTrigger id="s-scope" className="w-full"><SelectValue /></SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">All mail</SelectItem>
                  <SelectItem value="bulk">Bulk only (transactional still sends)</SelectItem>
                </SelectContent>
              </Select>
            </Field>
          </div>
          <ErrorNote error={add.error} />
          <DialogFooter>
            <Button type="submit" disabled={add.isPending}>{add.isPending && <Loader2 className="animate-spin" />}Suppress</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function SuppressionsPage() {
  const [cursors, setCursors] = useState<string[]>([])
  const before = cursors.at(-1)
  const list = useApi<Page<Suppression>>(["suppressions", before ?? ""], `/v1/suppressions?limit=100${before ? `&before=${encodeURIComponent(before)}` : ""}`)
  const remove = useWrite((email: string) => api("DELETE", `/v1/suppressions/${encodeURIComponent(email)}`), [["suppressions"]])
  const [q, setQ] = useState("")
  const [lookup, setLookup] = useState<Lookup | null>(null)
  const [lookupError, setLookupError] = useState<ApiError | null>(null)
  const rows = list.data?.data

  const onLookup = async (e: FormEvent) => {
    e.preventDefault()
    if (!q.trim()) return
    setLookupError(null)
    try {
      setLookup(await get<Lookup>(`/v1/suppressions/${encodeURIComponent(q.trim())}`))
    } catch (err) {
      setLookup(null)
      setLookupError(err as ApiError)
    }
  }
  const unsuppress = (email: string) =>
    remove.mutate(email, {
      onSuccess: () => { toast.success(`${email} can receive mail again`); if (lookup?.email === email) setLookup(null) },
      onError: (e) => toast.error(e.message),
    })

  const addBtn = <AddSuppression trigger={<Button size="sm"><Plus /> Add address</Button>} />
  return (
    <>
      <PageHeader title="Suppressions" description="Addresses that won't be mailed: unsubscribes, complaints and your own additions." actions={addBtn} />

      <form onSubmit={onLookup} className="mb-4 flex flex-wrap items-center gap-2">
        <div className="relative w-full sm:w-80">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input aria-label="Look up an address" placeholder="Look up an address" type="email" className="pl-8" value={q} onChange={(e) => setQ(e.target.value)} />
        </div>
        <Button type="submit" variant="outline" size="sm">Check</Button>
      </form>
      <ErrorNote error={lookupError} className="mb-4" />
      {lookup && (
        <div className="mb-6 rounded-lg border p-4 text-sm rise">
          {!lookup.suppressed ? (
            <p><span className="font-medium">{lookup.email}</span> <span className="text-muted-foreground">is not suppressed. Mail to it will be sent.</span></p>
          ) : (
            <div className="grid gap-2">
              <p><span className="font-medium">{lookup.email}</span> <span className="text-muted-foreground">is suppressed.</span></p>
              {lookup.entries.map((e, i) => (
                <div key={i} className="flex flex-wrap items-center justify-between gap-2 border-t pt-2">
                  <span className="text-muted-foreground">
                    {e.global ? "Hard bounce, blocked for every sender" : `${label(e.reason)} · ${SCOPE[e.scope] ?? e.scope}`} · since {date(e.created_at)}
                  </span>
                  {!e.global && (
                    <Confirm
                      trigger={<Button variant="ghost" size="sm">Remove</Button>}
                      title={`Remove ${lookup.email}?`}
                      description="Mail to this address will be sent again. Only do this if the recipient asked to hear from you."
                      action="Remove"
                      onConfirm={() => unsuppress(lookup.email)}
                    />
                  )}
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 && !before ? (
        <EmptyState icon={ShieldBan} title="No suppressed addresses" description="Unsubscribes and complaints are added automatically. You can add addresses yourself too." action={addBtn} />
      ) : (
        <div className="rounded-lg border">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead>Email</TableHead>
                <TableHead className="w-32">Reason</TableHead>
                <TableHead className="hidden w-32 sm:table-cell">Blocks</TableHead>
                <TableHead className="hidden w-36 md:table-cell">Added</TableHead>
                <TableHead className="w-24" />
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={5} />
              ) : (
                rows.map((s) => (
                  <TableRow key={s.email}>
                    <TableCell className="truncate font-medium" title={s.email}>{s.email}</TableCell>
                    <TableCell>{label(s.reason)}</TableCell>
                    <TableCell className="hidden text-muted-foreground sm:table-cell">{SCOPE[s.scope] ?? s.scope}</TableCell>
                    <TableCell className="hidden text-muted-foreground md:table-cell" title={dateTime(s.created_at)}>{date(s.created_at)}</TableCell>
                    <TableCell className="text-right">
                      <Confirm
                        trigger={<Button variant="ghost" size="sm">Remove</Button>}
                        title={`Remove ${s.email}?`}
                        description="Mail to this address will be sent again. Only do this if the recipient asked to hear from you."
                        action="Remove"
                        onConfirm={() => unsuppress(s.email)}
                      />
                    </TableCell>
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
