import { useState, type FormEvent } from "react"
import { Link, useNavigate, useParams } from "react-router"
import { useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { ArrowLeft, CircleCheck, CircleDashed, CircleX, Globe, Loader2, Plus, RefreshCw, Trash2 } from "lucide-react"
import { Confirm, CopyButton, EmptyState, ErrorNote, Field, PageHeader, Panel, RowsSkeleton, StatusBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, useApi, useWrite, type Domain, type Page } from "@/lib/api"
import { ago, dateTime } from "@/lib/format"

/** Which check proves which record. */
const CHECK_FOR: Record<string, string> = { dkim: "dkim", return_path: "return_path_mx", return_path_spf: "return_path_spf", dmarc: "dmarc" }
const PURPOSE: Record<string, string> = { dkim: "DKIM signature", return_path: "Bounce MX", return_path_spf: "Bounce SPF", dmarc: "DMARC policy" }

function AddDomain({ trigger }: { trigger: React.ReactNode }) {
  const [open, setOpen] = useState(false)
  const [name, setName] = useState("")
  const nav = useNavigate()
  const add = useWrite((n: string) => api<Domain>("POST", "/v1/domains", { name: n }), [["domains"]])
  const submit = (e: FormEvent) => {
    e.preventDefault()
    add.mutate(name, { onSuccess: (d) => nav(`/domains/${d.id}`) })
  }
  return (
    <Dialog open={open} onOpenChange={(o) => { setOpen(o); if (!o) add.reset() }}>
      <DialogTrigger asChild>{trigger}</DialogTrigger>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Add a sending domain</DialogTitle>
            <DialogDescription>Use the domain your From addresses will use. A subdomain such as mail.example.com keeps your main domain's reputation separate.</DialogDescription>
          </DialogHeader>
          <Field label="Domain" htmlFor="domain">
            <Input id="domain" placeholder="mail.example.com" required autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <ErrorNote error={add.error} />
          <DialogFooter>
            <Button type="submit" disabled={add.isPending}>{add.isPending && <Loader2 className="animate-spin" />}Add domain</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function DomainsPage() {
  const list = useApi<Page<Domain>>(["domains"], "/v1/domains")
  const nav = useNavigate()
  const rows = list.data?.data
  const addBtn = <AddDomain trigger={<Button size="sm"><Plus /> Add domain</Button>} />
  return (
    <>
      <PageHeader title="Domains" description="Domains you send from. Each needs DKIM, a bounce subdomain and DMARC before it can send." actions={rows?.length ? addBtn : undefined} />
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 ? (
        <EmptyState icon={Globe} title="No sending domains" description="Add the domain you'll send from, then publish four DNS records." action={addBtn} />
      ) : (
        <div className="surface">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead>Domain</TableHead>
                <TableHead className="w-32">Status</TableHead>
                <TableHead className="hidden w-40 sm:table-cell">Records</TableHead>
                <TableHead className="hidden w-36 text-right md:table-cell">Last checked</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={4} rows={3} />
              ) : (
                rows.map((d) => {
                  const passed = Object.entries(d.checks ?? {}).filter(([k, ok]) => ok && k !== "tracking").length // tracking is optional, so it isn't one of the 4
                  return (
                    <TableRow key={d.id} className="cursor-pointer" tabIndex={0} onClick={() => nav(`/domains/${d.id}`)} onKeyDown={(e) => e.key === "Enter" && nav(`/domains/${d.id}`)}>
                      <TableCell className="truncate font-medium" title={d.name}>{d.name}</TableCell>
                      <TableCell><StatusBadge value={d.verified ? "verified" : "unverified"} /></TableCell>
                      <TableCell className="hidden text-muted-foreground tabular-nums sm:table-cell">{passed} of 4 passing</TableCell>
                      <TableCell className="hidden text-right text-muted-foreground md:table-cell">{d.last_checked_at ? ago(d.last_checked_at) : "Never"}</TableCell>
                    </TableRow>
                  )
                })
              )}
            </TableBody>
          </Table>
        </div>
      )}
    </>
  )
}

function CheckIcon({ state }: { state: boolean | undefined }) {
  if (state === true) return <CircleCheck className="size-4 text-good" aria-label="Found" />
  if (state === false) return <CircleX className="size-4 text-bad" aria-label="Not found" />
  return <CircleDashed className="size-4 text-muted-foreground" aria-label="Not checked yet" />
}

export function DomainDetailPage() {
  const { id } = useParams()
  const qc = useQueryClient()
  const nav = useNavigate()
  const domain = useApi<Domain>(["domain", id], `/v1/domains/${id}`)
  const verify = useWrite(() => api<Domain>("POST", `/v1/domains/${id}/verify`), [["domains"]])
  const del = useWrite(() => api("DELETE", `/v1/domains/${id}`), [["domains"]])
  const d = domain.data
  const checked = !!d?.last_checked_at

  const runVerify = () =>
    verify.mutate(undefined, {
      onSuccess: (res) => {
        qc.setQueryData(["domain", id], res)
        if (res.verified) toast.success(`${res.name} is verified`)
        else toast.warning("Some records aren't visible yet. DNS changes can take up to an hour to spread.")
      },
    })

  return (
    <>
      <Link to="/domains" className="mb-3 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
        <ArrowLeft className="size-4" /> Domains
      </Link>
      <ErrorNote error={domain.error} />
      {!d ? (
        !domain.error && <Skeleton className="h-72" />
      ) : (
        <>
          <PageHeader
            title={d.name}
            description={
              <span className="inline-flex flex-wrap items-center gap-x-3 gap-y-1">
                <StatusBadge value={d.verified ? "verified" : "unverified"} />
                <span>{d.verified ? `Verified ${dateTime(d.verified_at)}` : checked ? `Last checked ${ago(d.last_checked_at)}` : "Not checked yet"}</span>
              </span>
            }
            actions={
              <>
                <Confirm
                  trigger={<Button variant="ghost" size="sm"><Trash2 /> Delete</Button>}
                  title={`Delete ${d.name}?`}
                  description="Sends from this domain will be refused. A domain that has already sent mail can't be deleted, so its history stays intact."
                  action="Delete domain"
                  onConfirm={() => del.mutate(undefined, { onSuccess: () => { toast.success("Domain deleted"); nav("/domains", { replace: true }) }, onError: (e) => toast.error(e.message) })}
                />
                <Button size="sm" onClick={runVerify} disabled={verify.isPending}>
                  {verify.isPending ? <Loader2 className="animate-spin" /> : <RefreshCw />}
                  {d.verified ? "Re-check DNS" : "Verify DNS records"}
                </Button>
              </>
            }
          />
          <ErrorNote error={verify.error} className="mb-4" />
          <Panel title="DNS records" actions={<span className="text-xs text-muted-foreground">Publish these at your DNS provider</span>}>
            <ul className="divide-y">
              {d.records.filter((r) => r.purpose !== "tracking").map((r) => (
                <li key={r.purpose} className="grid gap-3 p-4 md:grid-cols-[11rem_1fr]">
                  <div className="flex items-start gap-2">
                    <CheckIcon state={checked ? d.checks?.[CHECK_FOR[r.purpose]!] : undefined} />
                    <div className="min-w-0">
                      <p className="text-sm font-medium">{PURPOSE[r.purpose] ?? r.purpose}</p>
                      <p className="text-xs text-muted-foreground">{r.type}{r.priority != null && ` · priority ${r.priority}`}</p>
                    </div>
                  </div>
                  <div className="grid min-w-0 gap-2">
                    <RecordLine label="Host" value={r.host} />
                    <RecordLine label="Value" value={r.value} />
                    {r.note && <p className="text-xs text-muted-foreground">Publish {r.note}.</p>}
                  </div>
                </li>
              ))}
            </ul>
          </Panel>
          <p className="mt-3 text-xs text-muted-foreground">
            Verified domains are re-checked daily. If a record disappears, sending from the domain pauses until it's back.
          </p>
          <TrackingHost key={d.tracking_host ?? ""} d={d} />
        </>
      )}
    </>
  )
}

/** Optional branded host for open, click and unsubscribe links (a CNAME to our host). */
function TrackingHost({ d }: { d: Domain }) {
  const qc = useQueryClient()
  const [host, setHost] = useState(d.tracking_host ?? `links.${d.name}`)
  const save = useWrite((h: string | null) => api<Domain>("PATCH", `/v1/domains/${d.id}`, { tracking_host: h }), [["domains"]])
  const record = d.records.find((r) => r.purpose === "tracking")
  const run = (h: string | null) =>
    save.mutate(h, {
      onSuccess: (res) => {
        qc.setQueryData(["domain", d.id], res)
        toast.success(h ? (res.tracking_verified ? "Tracking domain verified" : "Tracking domain saved. Publish the CNAME, then re-check DNS.") : "Tracking domain removed")
      },
    })
  return (
    <Panel
      className="mt-6"
      title="Link tracking domain"
      actions={d.tracking_host && <StatusBadge value={d.tracking_verified ? "verified" : "pending"} />}
    >
      <div className="grid gap-4 p-4">
        <p className="text-sm text-muted-foreground">
          Once verified, open, click and unsubscribe links in mail from {d.name} use this host instead of ours.
        </p>
        <form className="flex flex-wrap gap-2" onSubmit={(e) => { e.preventDefault(); run(host.trim() || null) }}>
          <Input aria-label="Tracking host" className="w-full font-mono sm:w-80" placeholder={`links.${d.name}`} value={host} onChange={(e) => setHost(e.target.value)} />
          <Button type="submit" size="sm" className="h-9" disabled={save.isPending || host.trim() === (d.tracking_host ?? "")}>
            {save.isPending && <Loader2 className="animate-spin" />}Save
          </Button>
          {d.tracking_host && (
            <Button type="button" variant="ghost" size="sm" className="h-9" disabled={save.isPending} onClick={() => run(null)}>Remove</Button>
          )}
        </form>
        <ErrorNote error={save.error} />
        {record && (
          <div className="grid gap-3 border-t pt-4 md:grid-cols-[11rem_1fr]">
            <div className="flex items-start gap-2">
              <CheckIcon state={d.last_checked_at ? d.checks?.tracking : undefined} />
              <div>
                <p className="text-sm font-medium">Tracking CNAME</p>
                <p className="text-xs text-muted-foreground">{record.type}</p>
              </div>
            </div>
            <div className="grid min-w-0 gap-2">
              <RecordLine label="Host" value={record.host} />
              <RecordLine label="Value" value={record.value} />
            </div>
          </div>
        )}
      </div>
    </Panel>
  )
}

function RecordLine({ label, value }: { label: string; value: string }) {
  return (
    <div className="flex min-w-0 items-center gap-2">
      <span className="w-10 shrink-0 text-xs text-muted-foreground">{label}</span>
      <div className="flex min-w-0 flex-1 items-center gap-1 rounded-md border bg-muted/40 py-0.5 pr-0.5 pl-2.5">
        <code className="min-w-0 flex-1 truncate font-mono text-xs" title={value}>{value}</code>
        <CopyButton value={value} label={`Copy ${label.toLowerCase()}`} />
      </div>
    </div>
  )
}
