import { useState, type FormEvent } from "react"
import { toast } from "sonner"
import { Loader2, Network, Plus } from "lucide-react"
import { EmptyState, ErrorNote, Field, PageHeader, Panel, StatusBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Progress } from "@/components/ui/progress"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Skeleton } from "@/components/ui/skeleton"
import { Switch } from "@/components/ui/switch"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, useApi, useWrite, type Page } from "@/lib/api"
import { ago, dateTime, label, num } from "@/lib/format"

type Site = {
  site: string
  daily_cap: number
  sent_today: number
  paused_until: string | null
  pause_reason: string | null
  gate_failures: number
  reviewed_at: string
}
type Ip = {
  id: string; ip: string; ehlo_name: string; pool: string; weight: number; active: boolean; created_at: string; sites: Site[]
  /** DNS blocklists the IP is on; `blocked` = out of rotation (a Spamhaus listing). */
  listed_on: string[]; blocked: boolean; listed_checked_at: string | null
}

const KEYS = [["admin", "ips"], ["admin", "overview"]]

function AddIp() {
  const [open, setOpen] = useState(false)
  const [f, setF] = useState({ ip: "", ehlo_name: "", pool: "shared", weight: "10" })
  const add = useWrite(() => api("POST", "/admin/ips", { ...f, weight: Number(f.weight) }), KEYS)
  const submit = (e: FormEvent) => {
    e.preventDefault()
    add.mutate(undefined, { onSuccess: () => { toast.success(`${f.ip} added`); setOpen(false) } })
  }
  return (
    <Dialog open={open} onOpenChange={(o) => { setOpen(o); if (!o) add.reset() }}>
      <DialogTrigger asChild><Button size="sm"><Plus /> Add IP</Button></DialogTrigger>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Add a sending IP</DialogTitle>
            <DialogDescription>Its reverse DNS (PTR) must point at the EHLO name, and that name must resolve back to the IP.</DialogDescription>
          </DialogHeader>
          <div className="grid gap-4 sm:grid-cols-2">
            <Field label="IP address" htmlFor="ip">
              <Input id="ip" required autoFocus placeholder="203.0.113.10" className="font-mono" value={f.ip} onChange={(e) => setF({ ...f, ip: e.target.value })} />
            </Field>
            <Field label="EHLO name" htmlFor="ehlo">
              <Input id="ehlo" required placeholder="mta1.example.net" className="font-mono" value={f.ehlo_name} onChange={(e) => setF({ ...f, ehlo_name: e.target.value })} />
            </Field>
            <Field label="Pool" htmlFor="ip-pool">
              <Select value={f.pool} onValueChange={(v) => setF({ ...f, pool: v })}>
                <SelectTrigger id="ip-pool" className="w-full"><SelectValue /></SelectTrigger>
                <SelectContent>
                  <SelectItem value="shared">Shared</SelectItem>
                  <SelectItem value="transactional">Transactional</SelectItem>
                  <SelectItem value="probation">Probation</SelectItem>
                </SelectContent>
              </Select>
            </Field>
            <Field label="Weight" htmlFor="weight" hint="Share of traffic within its pool.">
              <Input id="weight" type="number" min={1} required value={f.weight} onChange={(e) => setF({ ...f, weight: e.target.value })} />
            </Field>
          </div>
          <ErrorNote error={add.error} />
          <DialogFooter>
            <Button type="submit" disabled={add.isPending}>{add.isPending && <Loader2 className="animate-spin" />}Add IP</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function IpPanel({ ip }: { ip: Ip }) {
  const [weight, setWeight] = useState<string | null>(null)
  const update = useWrite((body: { active?: boolean; weight?: number }) => api("PATCH", `/admin/ips/${ip.id}`, body), KEYS)
  const resume = useWrite((site: string) => api("POST", `/admin/ips/${ip.id}/sites/${encodeURIComponent(site)}/resume`), KEYS)
  const paused = ip.sites.filter((s) => s.paused_until).length
  return (
    <Panel
      className="rise"
      title={
        <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <code className="font-mono">{ip.ip}</code>
          <span className="font-normal text-muted-foreground">{ip.ehlo_name}</span>
          <StatusBadge value={ip.pool} tone={ip.pool === "probation" ? "warning" : "neutral"} />
          {paused > 0 && <StatusBadge value={`${paused} paused`} tone="negative" />}
          {ip.blocked && <StatusBadge value="Out of rotation: blocklisted" tone="negative" />}
          {ip.listed_on.map((z) => (
            <span key={z} className="font-normal text-xs text-muted-foreground" title="DNS blocklist listing">listed on {z}</span>
          ))}
        </span>
      }
      actions={
        <div className="flex items-center gap-4">
          <form className="flex items-center gap-2" onSubmit={(e) => { e.preventDefault(); update.mutate({ weight: Number(weight) }, { onSuccess: () => { setWeight(null); toast.success("Weight updated") }, onError: (er) => toast.error(er.message) }) }}>
            <Label htmlFor={`w-${ip.id}`} className="text-xs font-normal text-muted-foreground">Weight</Label>
            <Input id={`w-${ip.id}`} type="number" min={1} className="h-8 w-16" value={weight ?? String(ip.weight)} onChange={(e) => setWeight(e.target.value)} />
            {weight !== null && weight !== String(ip.weight) && <Button type="submit" size="sm">Save</Button>}
          </form>
          <div className="flex items-center gap-2">
            <Label htmlFor={`a-${ip.id}`} className="text-xs font-normal text-muted-foreground">Active</Label>
            <Switch id={`a-${ip.id}`} checked={ip.active} onCheckedChange={(v) => update.mutate({ active: v }, { onSuccess: () => toast.success(v ? "IP back in rotation" : "IP taken out of rotation"), onError: (er) => toast.error(er.message) })} />
          </div>
        </div>
      }
    >
      {ip.sites.length === 0 ? (
        <p className="p-4 text-sm text-muted-foreground">No mailbox providers contacted from this IP yet. Warmup caps appear per provider after the first send.</p>
      ) : (
        <Table className="table-fixed">
          <TableHeader>
            <TableRow>
              <TableHead className="w-[26%]">Provider</TableHead>
              <TableHead>Sent today</TableHead>
              <TableHead className="w-[30%]">Status</TableHead>
              <TableHead className="w-24" />
            </TableRow>
          </TableHeader>
          <TableBody>
            {ip.sites.map((s) => (
              <TableRow key={s.site}>
                <TableCell className="truncate font-medium" title={s.site}>{s.site}</TableCell>
                <TableCell>
                  <div className="flex items-center gap-3">
                    <Progress value={s.daily_cap ? Math.min(100, (s.sent_today / s.daily_cap) * 100) : 0} className="h-1.5 max-w-40" aria-label={`${s.site} cap used`} />
                    <span className="text-xs whitespace-nowrap text-muted-foreground tabular-nums">{num(s.sent_today)} / {num(s.daily_cap)}</span>
                  </div>
                </TableCell>
                <TableCell className="truncate" title={s.pause_reason ?? ""}>
                  {s.paused_until ? (
                    <span className="flex flex-col">
                      <StatusBadge value="paused" />
                      <span className="truncate text-xs text-muted-foreground" title={`${s.pause_reason ?? ""} until ${dateTime(s.paused_until)}`}>
                        until {dateTime(s.paused_until)}{s.pause_reason && ` · ${s.pause_reason}`}
                      </span>
                    </span>
                  ) : (
                    <span className="flex flex-col">
                      <StatusBadge value="active" />
                      {s.gate_failures > 0 && <span className="text-xs text-muted-foreground">{s.gate_failures} gate failures</span>}
                    </span>
                  )}
                </TableCell>
                <TableCell className="text-right">
                  {s.paused_until && (
                    <Button variant="outline" size="sm" disabled={resume.isPending}
                      onClick={() => resume.mutate(s.site, { onSuccess: () => toast.success(`${s.site} resumed on ${ip.ip}`), onError: (e) => toast.error(e.message) })}>
                      Resume
                    </Button>
                  )}
                </TableCell>
              </TableRow>
            ))}
          </TableBody>
        </Table>
      )}
      <p className="border-t px-4 py-2 text-xs text-muted-foreground">Added {ago(ip.created_at)} · {label(ip.pool)} pool</p>
    </Panel>
  )
}

export function IpsPage() {
  const list = useApi<Page<Ip>>(["admin", "ips"], "/admin/ips", { refetchInterval: 30_000 })
  const rows = list.data?.data
  return (
    <>
      <PageHeader title="IPs and warmup" description="Sending IPs, their daily caps per mailbox provider, and any automatic pauses." actions={<AddIp />} />
      <ErrorNote error={list.error} className="mb-3" />
      {!rows ? (
        <Skeleton className="h-64" />
      ) : rows.length === 0 ? (
        <EmptyState icon={Network} title="No sending IPs" description="Mail goes out from the server's default address until you register IPs." />
      ) : (
        <div className="grid gap-6">{rows.map((ip) => <IpPanel key={ip.id} ip={ip} />)}</div>
      )}
    </>
  )
}
