import { useState, type FormEvent, type ReactNode } from "react"
import { useNavigate } from "react-router"
import { useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { Download, Loader2, LogOut } from "lucide-react"
import { Confirm, DefinitionList, ErrorNote, Field, PageHeader, Panel, StatusBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { api, useApi, useWrite, type Billing, type Me } from "@/lib/api"
import { date, num, label } from "@/lib/format"
import { useMe } from "@/lib/me"

export function SettingsPage() {
  const me = useMe().data!
  const t = me.tenant
  const qc = useQueryClient()
  const nav = useNavigate()
  const [cur, setCur] = useState("")
  const [next, setNext] = useState("")
  const [confirm, setConfirm] = useState("")
  const [mismatch, setMismatch] = useState(false)
  const change = useWrite(() => api("POST", "/auth/password", { current_password: cur, new_password: next }))
  const [name, setName] = useState<string | null>(null)
  const rename = useWrite(() => api<Me>("POST", "/auth/profile", { name: name!.trim() }))

  const submit = (e: FormEvent) => {
    e.preventDefault()
    setMismatch(next !== confirm)
    if (next !== confirm) return
    change.mutate(undefined, {
      onSuccess: () => {
        toast.success("Password changed. Other sessions were signed out.")
        setCur(""); setNext(""); setConfirm("")
      },
    })
  }
  const signOut = async () => {
    await api("POST", "/auth/logout").catch(() => {})
    qc.clear()
    nav("/login", { replace: true })
  }

  return (
    <>
      <PageHeader title="Settings" />
      <div className="grid items-start gap-6 lg:grid-cols-2">
        <Panel title="Profile">
          <form
            className="grid gap-4 border-b p-4"
            onSubmit={(e) => {
              e.preventDefault()
              rename.mutate(undefined, { onSuccess: (r) => { qc.setQueryData(["me"], r); setName(null); toast.success("Name updated") } })
            }}
          >
            <Field label="Name" htmlFor="profile-name" hint="Shown to teammates and in invites you send.">
              <div className="flex gap-2">
                <Input id="profile-name" autoComplete="name" required maxLength={100} value={name ?? me.user.name ?? ""} onChange={(e) => setName(e.target.value)} />
                {name !== null && name.trim() !== (me.user.name ?? "") && (
                  <Button type="submit" size="sm" className="h-9" disabled={rename.isPending}>{rename.isPending && <Loader2 className="animate-spin" />}Save</Button>
                )}
              </div>
            </Field>
            <ErrorNote error={rename.error} />
          </form>
          <div className="p-4">
            <DefinitionList
              items={[
                ["Email", me.user.email],
                ["Role", label(me.user.role)],
                ...(me.user.is_operator ? [["Access", "Operator console"] as [string, string]] : []),
              ]}
            />
          </div>
        </Panel>

        <Panel title="Change password">
          <form onSubmit={submit} className="grid gap-4 p-4">
            <input type="text" name="username" autoComplete="username" value={me.user.email} readOnly hidden />
            <Field label="Current password" htmlFor="cur">
              <Input id="cur" type="password" autoComplete="current-password" required value={cur} onChange={(e) => setCur(e.target.value)} />
            </Field>
            <div className="grid gap-4 sm:grid-cols-2">
              <Field label="New password" htmlFor="new" hint="At least 10 characters.">
                <Input id="new" type="password" autoComplete="new-password" required minLength={10} maxLength={200} value={next} onChange={(e) => setNext(e.target.value)} />
              </Field>
              <Field label="Confirm new password" htmlFor="confirm">
                <Input id="confirm" type="password" autoComplete="new-password" required value={confirm} onChange={(e) => setConfirm(e.target.value)} />
              </Field>
            </div>
            {mismatch && <p role="alert" className="text-sm text-destructive">New passwords don't match</p>}
            <ErrorNote error={change.error} />
            <div>
              <Button type="submit" size="sm" disabled={change.isPending}>{change.isPending && <Loader2 className="animate-spin" />}Change password</Button>
            </div>
          </form>
        </Panel>

        <div className="grid gap-6">
        {t && (
          <Panel title="Sending account">
            <div className="p-4">
              <DefinitionList
                items={[
                  ["Account", t.name],
                  ["Status", <StatusBadge value={t.status} />],
                  ["Daily quota", `${num(t.daily_quota)} messages`],
                  ["Used today", num(t.used_today)],
                  ["IP pool", label(t.pool)],
                  ["Transactional lane", t.transactional_allowed ? "Allowed" : "Not allowed"],
                  ["Broadcast review", t.review_broadcasts ? "Each broadcast is reviewed first" : "Not required"],
                  ["Open tracking", t.track_opens ? "On by default" : "Off by default"],
                  ["Click tracking", t.track_clicks ? "On by default" : "Off by default"],
                  ["Account ID", <code className="font-mono text-xs">{t.id}</code>],
                ]}
              />
              <p className="mt-4 text-xs text-muted-foreground">Quota, pool and lanes are set by the Daak team. Contact support to change them.</p>
            </div>
          </Panel>
        )}
        <Panel title="Session">
          <div className="flex flex-wrap items-center justify-between gap-3 p-4">
            <p className="text-sm text-muted-foreground">Signed in as {me.user.email}</p>
            <Button variant="outline" size="sm" onClick={signOut}><LogOut /> Sign out</Button>
          </div>
        </Panel>
        </div>

        {t && <PlanPanel owner={me.user.role === "owner"} />}


        {t && me.user.role === "owner" && <AccountDataPanel accountName={t.name} />}
      </div>
    </>
  )
}

const BILLING_STATUS: Record<string, [string, "positive" | "warning" | "negative" | "neutral"]> = {
  created: ["awaiting payment", "warning"],
  active: ["active", "positive"],
  past_due: ["payment due", "negative"],
  cancelled: ["cancelled", "neutral"],
}

function PlanPanel({ owner }: { owner: boolean }) {
  const { data: b, error } = useApi<Billing>(["billing"], "/v1/billing")
  const checkout = useWrite((plan: string) => api<{ short_url: string }>("POST", "/v1/billing/checkout", { plan }))
  const cancel = useWrite(() => api<{ at_cycle_end: boolean }>("POST", "/v1/billing/cancel"), [["billing"]])
  if (error) return <Panel title="Plan"><ErrorNote error={error} className="m-4" /></Panel>
  if (!b) return <Panel title="Plan"><div className="p-4"><Skeleton className="h-24" /></div></Panel>

  const current = b.plans.find((p) => p.id === b.plan)
  const free = b.plans.find((p) => p.price_inr === 0)
  const subscribed = b.status === "active" || b.status === "past_due"
  const status = b.status ? BILLING_STATUS[b.status] : undefined
  const note = !b.enabled
    ? "Billing isn't set up on this server. The Daak team sets your daily limit."
    : !owner
      ? "Only account owners can change the plan."
      : subscribed
        ? "To switch plans, cancel this one first. A cancelled plan runs to the end of the period you paid for."
        : "Payment is handled by Razorpay. The new limit applies as soon as the payment goes through."

  return (
    <Panel
      title="Plan"
      actions={
        owner && b.enabled && b.status && b.status !== "cancelled" && (
          <Confirm
            trigger={<Button variant="ghost" size="sm" disabled={cancel.isPending}>{cancel.isPending && <Loader2 className="animate-spin" />}Cancel plan</Button>}
            title="Cancel this plan?"
            description={
              b.status === "active"
                ? `It stays active until the end of the current billing period, then the account moves to ${free?.name ?? "Free"} (${num(free?.daily_quota)} messages a day).`
                : `The account moves to ${free?.name ?? "Free"} (${num(free?.daily_quota)} messages a day).`
            }
            action="Cancel plan"
            onConfirm={() =>
              cancel.mutate(undefined, {
                onSuccess: (r) => toast.success(r.at_cycle_end ? "Plan cancelled. It stays active until the period ends." : "Plan cancelled"),
                onError: (e) => toast.error(e.message),
              })
            }
          />
        )
      }
    >
      <div className="border-b p-4">
        <DefinitionList
          items={[
            ["Current plan", current?.name ?? label(b.plan)],
            ...(status ? [["Billing", <StatusBadge value={status[0]} tone={status[1]} />] as [string, ReactNode]] : []),
            ["Daily limit", `${num(b.daily_quota)} messages`],
          ]}
        />
      </div>
      <ul className="divide-y">
        {b.plans.map((p) => {
          const canBuy = owner && b.enabled && p.price_inr > 0 && p.available && !subscribed && p.id !== b.plan
          return (
            <li key={p.id} className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
              <div className="min-w-0">
                <p className="text-sm font-medium">{p.name}</p>
                <p className="text-sm text-muted-foreground">
                  {p.price_inr ? `₹${num(p.price_inr)} a month` : "No charge"} · {num(p.daily_quota)} messages a day
                </p>
              </div>
              {p.id === b.plan ? (
                <span className="text-sm text-muted-foreground">Current</span>
              ) : canBuy ? (
                <Button
                  size="sm"
                  variant="outline"
                  disabled={checkout.isPending}
                  onClick={() =>
                    checkout.mutate(p.id, { onSuccess: (r) => window.location.assign(r.short_url), onError: (e) => toast.error(e.message) })
                  }
                >
                  {checkout.isPending && checkout.variables === p.id && <Loader2 className="animate-spin" />}Upgrade
                </Button>
              ) : b.enabled && p.price_inr > 0 && !p.available ? (
                <span className="text-sm text-muted-foreground">Not offered yet</span>
              ) : null}
            </li>
          )
        })}
      </ul>
      <p className="border-t p-4 text-xs text-muted-foreground">{note}</p>
    </Panel>
  )
}

/** Owner-only: export the account's data, or close the account. */
function AccountDataPanel({ accountName }: { accountName: string }) {
  const [exporting, setExporting] = useState(false)
  const exportData = async () => {
    setExporting(true)
    try {
      const res = await fetch("/v1/account/export", { credentials: "same-origin" })
      if (!res.ok) {
        const body = (await res.json().catch(() => null)) as { error?: string } | null
        throw new Error(body?.error ?? `Export failed (${res.status})`)
      }
      const url = URL.createObjectURL(await res.blob())
      const a = document.createElement("a")
      a.href = url
      a.download = "daak-account-export.json"
      document.body.appendChild(a)
      a.click()
      a.remove()
      setTimeout(() => URL.revokeObjectURL(url), 1000)
    } catch (e) {
      toast.error((e as Error).message)
    } finally {
      setExporting(false)
    }
  }
  return (
    <Panel title="Data and account" className="lg:col-span-2">
      <ul className="divide-y">
        <li className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="min-w-0 max-w-prose">
            <p className="text-sm font-medium">Export account data</p>
            <p className="text-sm text-muted-foreground">
              Account settings, team, domains, API keys (without secrets), webhooks, templates and suppressions as JSON. Message history isn't
              included; page through <code className="font-mono text-xs">GET /v1/messages</code> for that.
            </p>
          </div>
          <Button variant="outline" size="sm" disabled={exporting} onClick={exportData}>
            {exporting ? <Loader2 className="animate-spin" /> : <Download />} Export
          </Button>
        </li>
        <li className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="min-w-0 max-w-prose">
            <p className="text-sm font-medium">Close account</p>
            <p className="text-sm text-muted-foreground">Stops all sending and deletes the account's data after 30 days.</p>
          </div>
          <CloseAccountDialog accountName={accountName} />
        </li>
      </ul>
    </Panel>
  )
}

function CloseAccountDialog({ accountName }: { accountName: string }) {
  const qc = useQueryClient()
  const nav = useNavigate()
  const [open, setOpen] = useState(false)
  const [typed, setTyped] = useState("")
  const close = useWrite(() => api<{ closed: true; purge_on: string }>("DELETE", "/v1/account", { confirm: typed.trim() }))
  const matches = typed.trim() === accountName
  const onOpenChange = (o: boolean) => {
    if (close.isPending || close.isSuccess) return
    setOpen(o)
    if (!o) {
      setTyped("")
      close.reset()
    }
  }
  const submit = (e: FormEvent) => {
    e.preventDefault()
    if (!matches) return
    close.mutate(undefined, {
      onSuccess: (r) => {
        // Noon local time so a bare date never shifts a day across time zones.
        toast.success("Account closed", { description: `Its data will be deleted on ${date(`${r.purge_on}T12:00:00`)}.` })
        setTimeout(() => {
          qc.clear()
          nav("/login", { replace: true })
        }, 2500)
      },
    })
  }
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogTrigger asChild>
        <Button variant="outline" size="sm" className="text-destructive hover:text-destructive">Close account</Button>
      </DialogTrigger>
      <DialogContent className="sm:max-w-md">
        <form onSubmit={submit} className="grid gap-5">
          <DialogHeader>
            <DialogTitle>Close {accountName}?</DialogTitle>
            <DialogDescription>This can't be undone from the dashboard.</DialogDescription>
          </DialogHeader>
          <ul className="grid list-disc gap-1.5 pl-5 text-sm text-muted-foreground marker:text-muted-foreground/60">
            <li>API keys and SMTP logins stop working at once.</li>
            <li>Mail that hasn't been sent yet is cancelled.</li>
            <li>Any paid plan is cancelled.</li>
            <li>Everyone on the team is signed out, and the account's data is deleted after 30 days.</li>
          </ul>
          <Field label={`Type ${accountName} to confirm`} htmlFor="close-confirm">
            <Input
              id="close-confirm"
              autoComplete="off"
              spellCheck={false}
              autoFocus
              value={typed}
              disabled={close.isPending || close.isSuccess}
              onChange={(e) => setTyped(e.target.value)}
            />
          </Field>
          <ErrorNote error={close.error} />
          {close.isSuccess && (
            <p className="text-sm text-muted-foreground">
              Closed. Data will be deleted on {date(`${close.data.purge_on}T12:00:00`)}. Taking you to sign in…
            </p>
          )}
          <DialogFooter>
            <Button type="button" variant="outline" disabled={close.isPending || close.isSuccess} onClick={() => onOpenChange(false)}>
              Cancel
            </Button>
            <Button type="submit" variant="destructive" disabled={!matches || close.isPending || close.isSuccess}>
              {close.isPending && <Loader2 className="animate-spin" />}
              Close account
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}
