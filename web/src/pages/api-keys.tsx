import { useState, type FormEvent } from "react"
import { Link } from "react-router"
import { toast } from "sonner"
import { KeyRound, Loader2, Plus } from "lucide-react"
import { Confirm, EmptyState, ErrorNote, Field, PageHeader, RowsSkeleton, SecretDialog, StatusBadge, TestBadge } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Input } from "@/components/ui/input"
import { Label } from "@/components/ui/label"
import { Switch } from "@/components/ui/switch"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, useApi, useWrite, type ApiKey, type Page } from "@/lib/api"
import { date, dateTime } from "@/lib/format"

type Created = { id: string; prefix: string; name: string | null; test: boolean; key: string }

function CreateKeyDialog({ open, onOpenChange, onCreated }: { open: boolean; onOpenChange: (o: boolean) => void; onCreated: (k: Created) => void }) {
  const [name, setName] = useState("")
  const [test, setTest] = useState(false)
  const create = useWrite(
    () => api<Created>("POST", "/v1/api-keys", { name: name.trim() || undefined, test }),
    [["api-keys"]],
  )
  const close = (o: boolean) => {
    onOpenChange(o)
    if (!o) {
      setName("")
      setTest(false)
      create.reset()
    }
  }
  const submit = (e: FormEvent) => {
    e.preventDefault()
    create.mutate(undefined, {
      onSuccess: (r) => {
        close(false)
        onCreated(r)
      },
    })
  }
  return (
    <Dialog open={open} onOpenChange={close}>
      <DialogContent className="sm:max-w-md">
        <form onSubmit={submit} className="grid gap-5">
          <DialogHeader>
            <DialogTitle>Create API key</DialogTitle>
            <DialogDescription>The key is shown once, right after you create it.</DialogDescription>
          </DialogHeader>
          <Field label="Name" htmlFor="key-name" hint="Optional. Helps you tell keys apart, for example Production or Staging.">
            <Input id="key-name" maxLength={60} autoFocus placeholder="Production" value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <div className="flex items-start justify-between gap-4 rounded-md border p-3">
            <div className="grid gap-1">
              <Label htmlFor="key-test">Test key</Label>
              <p id="key-test-hint" className="text-xs text-muted-foreground">
                Simulated sends: nothing is delivered or counted. Works before your account is approved.
              </p>
            </div>
            <Switch id="key-test" aria-describedby="key-test-hint" checked={test} onCheckedChange={setTest} className="mt-0.5" />
          </div>
          <ErrorNote error={create.error} />
          <DialogFooter>
            <Button type="button" variant="outline" onClick={() => close(false)}>Cancel</Button>
            <Button type="submit" disabled={create.isPending}>
              {create.isPending && <Loader2 className="animate-spin" />}
              {test ? "Create test key" : "Create key"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function ApiKeysPage() {
  const list = useApi<Page<ApiKey>>(["api-keys"], "/v1/api-keys")
  const [secret, setSecret] = useState<Created | null>(null)
  const [creating, setCreating] = useState(false)
  const revoke = useWrite((id: string) => api("DELETE", `/v1/api-keys/${id}`), [["api-keys"]])
  const rows = list.data?.data
  const active = rows?.filter((k) => !k.revoked_at) ?? []
  const createBtn = (
    <Button size="sm" onClick={() => setCreating(true)}>
      <Plus /> Create API key
    </Button>
  )
  return (
    <>
      <PageHeader
        title="API keys"
        description={
          <>
            Keys authenticate the HTTP API (<code className="font-mono text-xs">Authorization: Bearer</code>) and SMTP submission. Test keys
            simulate sends without delivering them, so you can build before your account is approved. Up to 20 active keys.
          </>
        }
        actions={rows?.length ? createBtn : undefined}
      />
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 ? (
        <EmptyState icon={KeyRound} title="No API keys" description="Create a key to send through the API or SMTP." action={createBtn} />
      ) : (
        <div className="surface">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead>Key</TableHead>
                <TableHead className="w-28">Status</TableHead>
                <TableHead className="hidden w-36 sm:table-cell">Created</TableHead>
                <TableHead className="hidden w-36 md:table-cell">Revoked</TableHead>
                <TableHead className="w-24" />
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={5} rows={3} />
              ) : (
                rows.map((k) => (
                  <TableRow key={k.id} className={k.revoked_at ? "text-muted-foreground" : undefined}>
                    <TableCell>
                      <div className="flex min-w-0 flex-wrap items-center gap-x-2">
                        {k.name && <span className="truncate text-sm">{k.name}</span>}
                        <span className="shrink-0 font-mono text-xs text-muted-foreground">{k.prefix}…</span>
                        {k.test && <TestBadge />}
                      </div>
                    </TableCell>
                    <TableCell><StatusBadge value={k.revoked_at ? "revoked" : "active"} /></TableCell>
                    <TableCell className="hidden text-muted-foreground sm:table-cell" title={dateTime(k.created_at)}>{date(k.created_at)}</TableCell>
                    <TableCell className="hidden text-muted-foreground md:table-cell">{k.revoked_at ? date(k.revoked_at) : "–"}</TableCell>
                    <TableCell className="text-right">
                      {!k.revoked_at && (
                        <Confirm
                          trigger={<Button variant="ghost" size="sm">Revoke</Button>}
                          title="Revoke this key?"
                          description={
                            <>
                              Requests using <code className="font-mono">{k.prefix}…</code> will fail immediately, including SMTP logins.
                              {active.length === 1 && " This is your only active key."}
                            </>
                          }
                          action="Revoke key"
                          onConfirm={() => revoke.mutate(k.id, { onSuccess: () => toast.success("Key revoked"), onError: (e) => toast.error(e.message) })}
                        />
                      )}
                    </TableCell>
                  </TableRow>
                ))
              )}
            </TableBody>
          </Table>
        </div>
      )}
      <CreateKeyDialog open={creating} onOpenChange={setCreating} onCreated={setSecret} />
      <SecretDialog
        secret={secret?.key ?? null}
        title={secret?.test ? "Your new test key" : "Your new API key"}
        description={
          secret?.test ? (
            <>Sends with this key are simulated: nothing is delivered or counted. See test mode in the <Link to="/quickstart#test-mode" className="underline underline-offset-4">quickstart</Link>.</>
          ) : (
            <>Use it as a Bearer token, or as the SMTP password. See the <Link to="/quickstart" className="underline underline-offset-4">quickstart</Link>.</>
          )
        }
        onClose={() => setSecret(null)}
      />
    </>
  )
}
