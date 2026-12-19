import { useState, type FormEvent } from "react"
import { useSearchParams } from "react-router"
import { useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { Building2, Loader2, Plus } from "lucide-react"
import { CopyField, DefinitionList, EmptyState, ErrorNote, Field, PageHeader, RowsSkeleton, StatusBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Separator } from "@/components/ui/separator"
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Textarea } from "@/components/ui/textarea"
import { api, useApi, useWrite, type Page } from "@/lib/api"
import { ago, dateTime, label, num, pct } from "@/lib/format"

type TenantRow = {
  id: string
  name: string
  status: string
  pool: string
  daily_quota: number
  used_today: number
  transactional_allowed: boolean
  review_broadcasts: boolean
  track_opens: boolean
  track_clicks: boolean
  website: string | null
  use_case: string | null
  pause_reason: string | null
  owner_email: string | null
  created_at: string
  approved_at: string | null
  last_7d: { sent: number; bounced: number; complained: number }
}
type TenantDetail = TenantRow & {
  domains: Array<{ name: string; verified_at: string | null; created_at: string }>
  users: Array<{ email: string; name: string | null; role: string; status: string; last_login_at: string | null }>
}

const bounceRate = (t: TenantRow) => {
  const a = t.last_7d.sent + t.last_7d.bounced
  return a ? t.last_7d.bounced / a : null
}

function NewTenant() {
  const [open, setOpen] = useState(false)
  const [name, setName] = useState("")
  const [email, setEmail] = useState("")
  const [tx, setTx] = useState(false)
  const [link, setLink] = useState<string | null>(null)
  const create = useWrite(
    () => api<{ id: string; invite_url: string }>("POST", "/admin/tenants", { name, owner_email: email, transactional_allowed: tx }),
    [["admin", "tenants"], ["admin", "overview"]],
  )
  const submit = (e: FormEvent) => {
    e.preventDefault()
    create.mutate(undefined, { onSuccess: (r) => setLink(r.invite_url) })
  }
  const close = (o: boolean) => {
    setOpen(o)
    if (!o) { create.reset(); setLink(null); setName(""); setEmail(""); setTx(false) }
  }
  return (
    <Dialog open={open} onOpenChange={close}>
      <DialogTrigger asChild><Button size="sm"><Plus /> New tenant</Button></DialogTrigger>
      <DialogContent>
        {link ? (
          <>
            <DialogHeader>
              <DialogTitle>Tenant created</DialogTitle>
              <DialogDescription>Send this link to {email}. It sets their password and signs them in as the owner. It works once and expires in 7 days.</DialogDescription>
            </DialogHeader>
            <CopyField value={link} />
            <DialogFooter><Button onClick={() => close(false)}>Done</Button></DialogFooter>
          </>
        ) : (
          <form onSubmit={submit} className="grid gap-4">
            <DialogHeader>
              <DialogTitle>New tenant</DialogTitle>
              <DialogDescription>Creates an active account and an owner invite link.</DialogDescription>
            </DialogHeader>
            <Field label="Account name" htmlFor="t-name">
              <Input id="t-name" required maxLength={100} autoFocus value={name} onChange={(e) => setName(e.target.value)} />
            </Field>
            <Field label="Owner email" htmlFor="t-email">
              <Input id="t-email" type="email" required value={email} onChange={(e) => setEmail(e.target.value)} />
            </Field>
            <Label className="flex items-center gap-2 font-normal">
              <Checkbox checked={tx} onCheckedChange={(v) => setTx(v === true)} />
              Allow the transactional lane
            </Label>
            <ErrorNote error={create.error} />
            <DialogFooter>
              <Button type="submit" disabled={create.isPending}>{create.isPending && <Loader2 className="animate-spin" />}Create tenant</Button>
            </DialogFooter>
          </form>
        )}
      </DialogContent>
    </Dialog>
  )
}

export function TenantsPage() {
  const [params, setParams] = useSearchParams()
  const status = params.get("status") ?? "all"
  const open = params.get("id")
  const list = useApi<Page<TenantRow>>(["admin", "tenants", status], `/admin/tenants${status === "all" ? "" : `?status=${status}`}`)
  const rows = list.data?.data
  const set = (k: string, v: string | null) => {
    const p = new URLSearchParams(params)
    if (v) p.set(k, v)
    else p.delete(k)
    setParams(p, { replace: true })
  }
  return (
    <>
      <PageHeader title="Tenants" description="Every sending account, pending approvals first." actions={<NewTenant />} />
      <Tabs value={status} onValueChange={(v) => set("status", v === "all" ? null : v)} className="mb-3">
        <TabsList>
          {["all", "pending", "active", "paused", "rejected"].map((s) => <TabsTrigger key={s} value={s}>{label(s)}</TabsTrigger>)}
        </TabsList>
      </Tabs>
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 ? (
        <EmptyState icon={Building2} title={status === "all" ? "No tenants yet" : `No ${status} tenants`} description="Create one, or open signup and let people apply." />
      ) : (
        <div className="rounded-lg border">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead>Account</TableHead>
                <TableHead className="w-28">Status</TableHead>
                <TableHead className="hidden w-24 lg:table-cell">Pool</TableHead>
                <TableHead className="hidden w-32 text-right md:table-cell">Today</TableHead>
                <TableHead className="hidden w-24 text-right sm:table-cell">Sent 7d</TableHead>
                <TableHead className="w-24 text-right">Bounce 7d</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={6} />
              ) : (
                rows.map((t) => {
                  const br = bounceRate(t)
                  return (
                    <TableRow key={t.id} className="cursor-pointer" tabIndex={0} data-state={open === t.id ? "selected" : undefined}
                      onClick={() => set("id", t.id)} onKeyDown={(e) => e.key === "Enter" && set("id", t.id)}>
                      <TableCell>
                        <p className="truncate font-medium" title={t.name}>{t.name}</p>
                        <p className="truncate text-xs text-muted-foreground" title={t.owner_email ?? ""}>{t.owner_email ?? "No owner"}</p>
                      </TableCell>
                      <TableCell><StatusBadge value={t.status} /></TableCell>
                      <TableCell className="hidden lg:table-cell"><StatusBadge value={t.pool} tone={t.pool === "probation" ? "warning" : "neutral"} /></TableCell>
                      <TableCell className="hidden text-right tabular-nums md:table-cell">
                        {num(t.used_today)}<span className="text-muted-foreground"> / {num(t.daily_quota)}</span>
                      </TableCell>
                      <TableCell className="hidden text-right tabular-nums sm:table-cell">{num(t.last_7d.sent)}</TableCell>
                      <TableCell className={`text-right tabular-nums ${br != null && br > 0.05 ? "text-red-600 dark:text-red-500" : ""}`}>{pct(br)}</TableCell>
                    </TableRow>
                  )
                })
              )}
            </TableBody>
          </Table>
        </div>
      )}
      <TenantSheet id={open} onClose={() => set("id", null)} />
    </>
  )
}

function TenantSheet({ id, onClose }: { id: string | null; onClose: () => void }) {
  const qc = useQueryClient()
  const detail = useApi<TenantDetail>(["admin", "tenant", id], id ? `/admin/tenants/${id}` : null)
  const patch = useWrite((body: Record<string, unknown>) => api<TenantDetail>("PATCH", `/admin/tenants/${id}`, body), [["admin", "tenants"], ["admin", "overview"]])
  const [quota, setQuota] = useState<string | null>(null)
  const [reasonFor, setReasonFor] = useState<"paused" | "rejected" | null>(null)
  const [reason, setReason] = useState("")
  const t = detail.data

  const update = (body: Record<string, unknown>, msg: string) =>
    patch.mutate(body, {
      onSuccess: (r) => { qc.setQueryData(["admin", "tenant", id], r); toast.success(msg); setQuota(null) },
      onError: (e) => toast.error(e.message),
    })

  return (
    <Sheet open={!!id} onOpenChange={(o) => { if (!o) { onClose(); setQuota(null) } }}>
      <SheetContent className="w-full gap-0 overflow-y-auto sm:max-w-xl">
        <SheetHeader className="border-b">
          <SheetTitle className="truncate pr-6">{t?.name ?? "Tenant"}</SheetTitle>
          <SheetDescription>{t ? <StatusBadge value={t.status} /> : "Loading…"}</SheetDescription>
        </SheetHeader>
        <ErrorNote error={detail.error} className="p-4" />
        {!t ? (
          !detail.error && <div className="grid gap-3 p-4">{Array.from({ length: 6 }, (_, i) => <Skeleton key={i} className="h-4" />)}</div>
        ) : (
          <div className="grid gap-6 p-4">
            <div className="flex flex-wrap gap-2">
              {(t.status === "pending" || t.status === "rejected") && (
                <Button size="sm" disabled={patch.isPending} onClick={() => update({ status: "active" }, "Account approved")}>Approve</Button>
              )}
              {t.status === "pending" && (
                <Button size="sm" variant="outline" disabled={patch.isPending} onClick={() => { setReason(""); setReasonFor("rejected") }}>Reject</Button>
              )}
              {t.status === "active" && (
                <Button size="sm" variant="outline" disabled={patch.isPending} onClick={() => { setReason(""); setReasonFor("paused") }}>Pause sending</Button>
              )}
              {t.status === "paused" && (
                <Button size="sm" disabled={patch.isPending} onClick={() => update({ status: "active" }, "Sending resumed")}>Resume sending</Button>
              )}
            </div>
            {t.pause_reason && (t.status === "paused" || t.status === "rejected") && (
              <p className="rounded-md border border-red-500/30 bg-red-500/5 p-3 text-sm">{t.pause_reason}</p>
            )}

            <div className="grid grid-cols-3 gap-px overflow-hidden rounded-lg border bg-border">
              {([["Sent 7d", num(t.last_7d.sent)], ["Bounce 7d", pct(bounceRate(t))], ["Complaints 7d", num(t.last_7d.complained)]] as const).map(([k, v]) => (
                <div key={k} className="bg-card p-3">
                  <p className="text-xs text-muted-foreground">{k}</p>
                  <p className="mt-1 text-lg font-semibold tabular-nums">{v}</p>
                </div>
              ))}
            </div>

            <section className="grid gap-4">
              <h3 className="text-sm font-medium">Sending limits</h3>
              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="IP pool" htmlFor="pool">
                  <Select value={t.pool} onValueChange={(v) => update({ pool: v }, `Moved to ${v} pool`)}>
                    <SelectTrigger id="pool" className="w-full"><SelectValue /></SelectTrigger>
                    <SelectContent>
                      <SelectItem value="probation">Probation</SelectItem>
                      <SelectItem value="shared">Shared</SelectItem>
                    </SelectContent>
                  </Select>
                </Field>
                <Field label="Daily quota" htmlFor="quota" hint={`${num(t.used_today)} used today`}>
                  <form className="flex gap-2" onSubmit={(e) => { e.preventDefault(); update({ daily_quota: Number(quota) }, "Quota updated") }}>
                    <Input id="quota" type="number" min={0} step={1} value={quota ?? String(t.daily_quota)} onChange={(e) => setQuota(e.target.value)} />
                    {quota !== null && quota !== String(t.daily_quota) && <Button type="submit" size="sm" className="h-9">Save</Button>}
                  </form>
                </Field>
              </div>
              <ToggleRow id="tx" label="Transactional lane" hint="Priority delivery for receipts, resets and alerts." checked={t.transactional_allowed}
                onChange={(v) => update({ transactional_allowed: v }, v ? "Transactional lane allowed" : "Transactional lane removed")} />
              <ToggleRow id="review" label="Review broadcasts" hint="Hold each broadcast until an operator approves it." checked={t.review_broadcasts}
                onChange={(v) => update({ review_broadcasts: v }, v ? "Broadcasts will be reviewed" : "Broadcasts no longer reviewed")} />
            </section>

            <Separator />
            <section className="grid gap-3">
              <h3 className="text-sm font-medium">Application</h3>
              <DefinitionList
                items={[
                  ["Owner", t.owner_email ?? "–"],
                  ["Website", t.website ? <a href={t.website.startsWith("http") ? t.website : `https://${t.website}`} target="_blank" rel="noreferrer noopener" className="underline underline-offset-4">{t.website}</a> : "–"],
                  ["Use case", t.use_case ? <span className="whitespace-pre-wrap">{t.use_case}</span> : "–"],
                  ["Created", dateTime(t.created_at)],
                  ["Approved", dateTime(t.approved_at)],
                  ["Tracking", [t.track_opens && "opens", t.track_clicks && "clicks"].filter(Boolean).join(", ") || "Off"],
                ]}
              />
            </section>

            <Separator />
            <section className="grid gap-2">
              <h3 className="text-sm font-medium">Domains</h3>
              {t.domains.length === 0 ? <p className="text-sm text-muted-foreground">None yet.</p> : (
                <ul className="divide-y rounded-md border text-sm">
                  {t.domains.map((d) => (
                    <li key={d.name} className="flex items-center justify-between gap-2 px-3 py-2">
                      <span className="truncate">{d.name}</span>
                      <StatusBadge value={d.verified_at ? "verified" : "unverified"} />
                    </li>
                  ))}
                </ul>
              )}
            </section>
            <section className="grid gap-2">
              <h3 className="text-sm font-medium">Users</h3>
              <ul className="divide-y rounded-md border text-sm">
                {t.users.map((u) => (
                  <li key={u.email} className="flex items-center justify-between gap-2 px-3 py-2">
                    <span className="min-w-0">
                      <span className="block truncate">{u.name ?? u.email}</span>
                      <span className="block truncate text-xs text-muted-foreground">{label(u.role)} · {u.last_login_at ? `signed in ${ago(u.last_login_at)}` : "never signed in"}</span>
                    </span>
                    <StatusBadge value={u.status} />
                  </li>
                ))}
              </ul>
            </section>
          </div>
        )}
        <Dialog open={!!reasonFor} onOpenChange={(o) => !o && setReasonFor(null)}>
          <DialogContent>
            <form className="grid gap-4" onSubmit={(e) => {
              e.preventDefault()
              update({ status: reasonFor, reason: reason.trim() || undefined }, reasonFor === "paused" ? "Sending paused" : "Account rejected")
              setReasonFor(null)
            }}>
              <DialogHeader>
                <DialogTitle>{reasonFor === "paused" ? "Pause sending?" : "Reject this account?"}</DialogTitle>
                <DialogDescription>
                  {reasonFor === "paused" ? "All API and SMTP sends are refused until you resume. Queued mail stays queued." : "The account stays signed-in but can never send."}
                </DialogDescription>
              </DialogHeader>
              <Field label="Reason (kept on the account)" htmlFor="reason">
                <Textarea id="reason" rows={3} value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Bounce rate above 10% on 18 Dec" />
              </Field>
              <DialogFooter>
                <Button type="submit" variant="destructive">{reasonFor === "paused" ? "Pause sending" : "Reject"}</Button>
              </DialogFooter>
            </form>
          </DialogContent>
        </Dialog>
      </SheetContent>
    </Sheet>
  )
}

function ToggleRow({ id, label: text, hint, checked, onChange }: { id: string; label: string; hint: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <div className="flex items-start justify-between gap-4">
      <div>
        <Label htmlFor={id}>{text}</Label>
        <p className="mt-0.5 text-xs text-muted-foreground">{hint}</p>
      </div>
      <Switch id={id} checked={checked} onCheckedChange={onChange} />
    </div>
  )
}
