import { useState, type FormEvent } from "react"
import { toast } from "sonner"
import { Loader2, MoreHorizontal, Plus, Webhook as WebhookIcon } from "lucide-react"
import { EmptyState, ErrorNote, Field, PageHeader, Panel, RowsSkeleton, SecretDialog, StatusBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Checkbox } from "@/components/ui/checkbox"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog"
import { api, EVENT_TYPES, useApi, useWrite, type Page, type Webhook, type WebhookDelivery } from "@/lib/api"
import { ago, dateTime, label } from "@/lib/format"
import { cn } from "@/lib/utils"

/** Add (trigger + onSecret) or edit (editing + onClose) an endpoint's URL and event types. */
function WebhookDialog({
  trigger,
  onSecret,
  editing,
  onClose,
}: {
  trigger?: React.ReactNode
  onSecret?: (s: string) => void
  editing?: Webhook | null
  onClose?: () => void
}) {
  const [openNew, setOpenNew] = useState(false)
  const open = editing ? true : openNew
  const [url, setUrl] = useState(editing?.url ?? "")
  const [events, setEvents] = useState<string[]>(editing?.events ?? [])
  const save = useWrite(
    () =>
      editing
        ? api<{ id: string; secret?: string }>("PATCH", `/v1/webhooks/${editing.id}`, { url, events })
        : api<{ id: string; secret?: string }>("POST", "/v1/webhooks", { url, events }),
    [["webhooks"]],
  )
  const close = () => {
    save.reset()
    if (editing) onClose?.()
    else {
      setOpenNew(false)
      setUrl("")
      setEvents([])
    }
  }
  const submit = (e: FormEvent) => {
    e.preventDefault()
    save.mutate(undefined, {
      onSuccess: (r) => {
        close()
        if (r.secret) onSecret?.(r.secret)
        else toast.success("Endpoint updated")
      },
    })
  }
  const toggle = (t: string) => setEvents(events.includes(t) ? events.filter((x) => x !== t) : [...events, t])
  return (
    <Dialog open={open} onOpenChange={(o) => (o ? setOpenNew(true) : close())}>
      {trigger && <DialogTrigger asChild>{trigger}</DialogTrigger>}
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>{editing ? "Edit endpoint" : "Add an endpoint"}</DialogTitle>
            <DialogDescription>Events are POSTed as JSON, signed per the Standard Webhooks spec, and retried for about a day.</DialogDescription>
          </DialogHeader>
          <Field label="Endpoint URL" htmlFor="url" hint="Must be a public https URL.">
            <Input id="url" type="url" required autoFocus placeholder="https://example.com/webhooks/daak" value={url} onChange={(e) => setUrl(e.target.value)} />
          </Field>
          <fieldset className="grid gap-2">
            <legend className="mb-2 text-sm font-medium">Events</legend>
            <div className="grid grid-cols-2 gap-x-4 gap-y-2 sm:grid-cols-3">
              {EVENT_TYPES.map((t) => (
                <Label key={t} className="flex items-center gap-2 font-normal">
                  <Checkbox checked={events.includes(t)} onCheckedChange={() => toggle(t)} />
                  {label(t)}
                </Label>
              ))}
            </div>
            <p className="text-xs text-muted-foreground">{events.length ? `${events.length} selected` : "None selected means every event."}</p>
          </fieldset>
          <ErrorNote error={save.error} />
          <DialogFooter>
            <Button type="submit" disabled={save.isPending}>{save.isPending && <Loader2 className="animate-spin" />}{editing ? "Save changes" : "Add endpoint"}</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

function hookStatus(w: Webhook) {
  return w.disabled_at ? "disabled" : w.failing_since ? "failing" : "active"
}

export function WebhooksPage() {
  const list = useApi<Page<Webhook>>(["webhooks"], "/v1/webhooks")
  const [secret, setSecret] = useState<string | null>(null)
  const [selected, setSelected] = useState<string | null>(null)
  const [confirm, setConfirm] = useState<{ kind: "rotate" | "delete"; id: string } | null>(null)
  const rotate = useWrite((id: string) => api<{ secret: string }>("POST", `/v1/webhooks/${id}/rotate`), [["webhooks"]])
  const del = useWrite((id: string) => api("DELETE", `/v1/webhooks/${id}`), [["webhooks"]])
  const [editing, setEditing] = useState<Webhook | null>(null)
  const setEnabled = useWrite((v: { id: string; enabled: boolean }) => api("PATCH", `/v1/webhooks/${v.id}`, { enabled: v.enabled }), [["webhooks"]])
  const rows = list.data?.data
  const current = rows?.find((w) => w.id === selected) ?? rows?.[0]

  const test = async (id: string) => {
    const t = toast.loading("Sending a test event…")
    try {
      const r = await api<{ delivered: boolean; error: string | null }>("POST", `/v1/webhooks/${id}/test`)
      if (r.delivered) toast.success("Test event delivered", { id: t })
      else toast.error(`Test failed: ${r.error ?? "unknown error"}`, { id: t })
    } catch (e) {
      toast.error((e as Error).message, { id: t })
    }
  }

  const addBtn = <WebhookDialog onSecret={setSecret} trigger={<Button size="sm"><Plus /> Add endpoint</Button>} />
  return (
    <>
      <PageHeader title="Webhooks" description="Get message events (sent, bounced, opened and more) pushed to your server." actions={rows?.length ? addBtn : undefined} />
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 ? (
        <EmptyState icon={WebhookIcon} title="No webhook endpoints" description="Add an endpoint to receive delivery, bounce and engagement events as they happen." action={addBtn} />
      ) : (
        <div className="grid gap-6">
          <div className="rounded-lg border">
            <Table className="table-fixed">
              <TableHeader>
                <TableRow>
                  <TableHead>Endpoint</TableHead>
                  <TableHead className="hidden w-[30%] md:table-cell">Events</TableHead>
                  <TableHead className="w-28">Status</TableHead>
                  <TableHead className="w-12" />
                </TableRow>
              </TableHeader>
              <TableBody>
                {!rows ? (
                  <RowsSkeleton cols={4} rows={2} />
                ) : (
                  rows.map((w) => (
                    <TableRow key={w.id} className="cursor-pointer" data-state={current?.id === w.id ? "selected" : undefined} onClick={() => setSelected(w.id)}>
                      <TableCell className="truncate font-mono text-xs" title={w.url}>{w.url}</TableCell>
                      <TableCell className="hidden truncate text-muted-foreground md:table-cell" title={w.events.join(", ")}>
                        {w.events.length ? w.events.map(label).join(", ") : "All events"}
                      </TableCell>
                      <TableCell title={w.disabled_at ? `Disabled ${dateTime(w.disabled_at)}` : w.failing_since ? `Failing since ${dateTime(w.failing_since)}` : undefined}>
                        <StatusBadge value={hookStatus(w)} />
                        {(w.disabled_at || w.failing_since) && <p className="text-xs text-muted-foreground">{ago(w.disabled_at ?? w.failing_since)}</p>}
                      </TableCell>
                      <TableCell onClick={(e) => e.stopPropagation()}>
                        <DropdownMenu>
                          <DropdownMenuTrigger asChild>
                            <Button variant="ghost" size="icon-sm" aria-label="Endpoint actions"><MoreHorizontal /></Button>
                          </DropdownMenuTrigger>
                          <DropdownMenuContent align="end">
                            <DropdownMenuItem onSelect={() => setEditing(w)}>Edit</DropdownMenuItem>
                            <DropdownMenuItem onSelect={() => test(w.id)}>Send test event</DropdownMenuItem>
                            <DropdownMenuItem onSelect={() => setConfirm({ kind: "rotate", id: w.id })}>Rotate secret</DropdownMenuItem>
                            <DropdownMenuItem
                              onSelect={() =>
                                setEnabled.mutate(
                                  { id: w.id, enabled: !!w.disabled_at },
                                  { onSuccess: () => toast.success(w.disabled_at ? "Endpoint enabled" : "Endpoint disabled"), onError: (e) => toast.error(e.message) },
                                )
                              }
                            >
                              {w.disabled_at ? "Enable" : "Disable"}
                            </DropdownMenuItem>
                            <DropdownMenuSeparator />
                            <DropdownMenuItem variant="destructive" onSelect={() => setConfirm({ kind: "delete", id: w.id })}>Delete</DropdownMenuItem>
                          </DropdownMenuContent>
                        </DropdownMenu>
                      </TableCell>
                    </TableRow>
                  ))
                )}
              </TableBody>
            </Table>
          </div>
          {current && <Deliveries webhook={current} />}
        </div>
      )}
      <AlertDialog open={!!confirm} onOpenChange={(o) => !o && setConfirm(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{confirm?.kind === "delete" ? "Delete this endpoint?" : "Rotate the signing secret?"}</AlertDialogTitle>
            <AlertDialogDescription>
              {confirm?.kind === "delete"
                ? "Pending deliveries to it are dropped. This can't be undone."
                : "The old secret keeps signing alongside the new one for 24 hours, so you can update your receiver without dropping events."}
            </AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            {confirm?.kind === "delete" ? (
              <AlertDialogAction
                className="bg-destructive text-white hover:bg-destructive/90"
                onClick={() => del.mutate(confirm.id, { onSuccess: () => toast.success("Endpoint deleted"), onError: (e) => toast.error(e.message) })}
              >
                Delete endpoint
              </AlertDialogAction>
            ) : (
              <AlertDialogAction onClick={() => rotate.mutate(confirm!.id, { onSuccess: (r) => setSecret(r.secret), onError: (e) => toast.error(e.message) })}>
                Rotate secret
              </AlertDialogAction>
            )}
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      {editing && <WebhookDialog key={editing.id} editing={editing} onClose={() => setEditing(null)} />}
      <SecretDialog
        secret={secret}
        title="Signing secret"
        description="Verify the webhook-signature header with this secret (Standard Webhooks, HMAC-SHA256)."
        onClose={() => setSecret(null)}
      />
    </>
  )
}

function Deliveries({ webhook }: { webhook: Webhook }) {
  const [all, setAll] = useState(false)
  const list = useApi<Page<WebhookDelivery>>(["webhook-deliveries", webhook.id], `/v1/webhooks/${webhook.id}/deliveries`, { refetchInterval: 15_000 })
  const rows = list.data?.data
  return (
    <Panel title={<>Recent deliveries <span className="font-normal text-muted-foreground">· {new URL(webhook.url).host}</span></>}>
      <ErrorNote error={list.error} className="p-4" />
      {rows && rows.length === 0 ? (
        <p className="p-6 text-center text-sm text-muted-foreground">No deliveries yet. Events show up here as messages are processed.</p>
      ) : (
        <Table className="table-fixed">
          <TableHeader>
            <TableRow>
              <TableHead className="w-32">Event</TableHead>
              <TableHead className="w-28">Status</TableHead>
              <TableHead className="hidden w-20 text-right sm:table-cell">Attempts</TableHead>
              <TableHead className="hidden md:table-cell">Last error</TableHead>
              <TableHead className="w-32 text-right">Created</TableHead>
            </TableRow>
          </TableHeader>
          <TableBody>
            {!rows ? (
              <RowsSkeleton cols={5} rows={3} />
            ) : (
              (all ? rows : rows.slice(0, 15)).map((d) => (
                <TableRow key={d.id}>
                  <TableCell>{label(d.event_type)}</TableCell>
                  <TableCell><StatusBadge value={d.status} /></TableCell>
                  <TableCell className="hidden text-right tabular-nums sm:table-cell">{d.attempts}</TableCell>
                  <TableCell className={cn("hidden truncate text-xs md:table-cell", d.last_error ? "text-destructive" : "text-muted-foreground")} title={d.last_error ?? ""}>
                    {d.last_error ?? (d.status === "pending" ? `Next try ${ago(d.next_try_at)}` : "–")}
                  </TableCell>
                  <TableCell className="text-right text-muted-foreground" title={dateTime(d.created_at)}>{ago(d.created_at)}</TableCell>
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      )}
      {rows && rows.length > 15 && (
        <div className="border-t px-4 py-2">
          <Button variant="ghost" size="sm" onClick={() => setAll(!all)}>{all ? "Show fewer" : `Show all ${rows.length}`}</Button>
        </div>
      )}
    </Panel>
  )
}
