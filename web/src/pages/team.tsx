import { useState, type FormEvent } from "react"
import { toast } from "sonner"
import { Loader2, MoreHorizontal, UserPlus } from "lucide-react"
import { CopyField, ErrorNote, Field, PageHeader, RowsSkeleton, StatusBadge } from "@/components/common"
import { AlertDialog, AlertDialogAction, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger } from "@/components/ui/dialog"
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "@/components/ui/dropdown-menu"
import { Input } from "@/components/ui/input"
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { api, useApi, useWrite, type Page, type TeamMember } from "@/lib/api"
import { ago, label } from "@/lib/format"
import { useMe } from "@/lib/me"

type InviteResult = { email: string; invite_url: string; mailed: boolean }

function InviteLink({ result, onClose }: { result: InviteResult | null; onClose: () => void }) {
  return (
    <Dialog open={!!result} onOpenChange={(o) => !o && onClose()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Invite ready</DialogTitle>
          <DialogDescription>
            {result?.mailed
              ? `We emailed the link to ${result.email}. You can also share it yourself.`
              : `Email isn't set up on this server, so nothing was sent. Share this link with ${result?.email} yourself.`}
          </DialogDescription>
        </DialogHeader>
        {result && <CopyField value={result.invite_url} />}
        <p className="text-xs text-muted-foreground">The link works once and expires in 7 days.</p>
        <DialogFooter><Button onClick={onClose}>Done</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

function Invite({ onDone }: { onDone: (r: InviteResult) => void }) {
  const [open, setOpen] = useState(false)
  const [email, setEmail] = useState("")
  const [role, setRole] = useState("member")
  const invite = useWrite(() => api<InviteResult>("POST", "/v1/team", { email, role }), [["team"]])
  const submit = (e: FormEvent) => {
    e.preventDefault()
    invite.mutate(undefined, { onSuccess: (r) => { setOpen(false); setEmail(""); onDone(r) } })
  }
  return (
    <Dialog open={open} onOpenChange={(o) => { setOpen(o); if (!o) invite.reset() }}>
      <DialogTrigger asChild><Button size="sm"><UserPlus /> Invite teammate</Button></DialogTrigger>
      <DialogContent>
        <form onSubmit={submit} className="grid gap-4">
          <DialogHeader>
            <DialogTitle>Invite a teammate</DialogTitle>
            <DialogDescription>They get a link to set a password and sign in to this account.</DialogDescription>
          </DialogHeader>
          <Field label="Email" htmlFor="i-email">
            <Input id="i-email" type="email" required autoFocus value={email} onChange={(e) => setEmail(e.target.value)} />
          </Field>
          <Field label="Role" htmlFor="i-role" hint="Owners can invite and remove teammates. Members can do everything else.">
            <Select value={role} onValueChange={setRole}>
              <SelectTrigger id="i-role" className="w-full"><SelectValue /></SelectTrigger>
              <SelectContent>
                <SelectItem value="member">Member</SelectItem>
                <SelectItem value="owner">Owner</SelectItem>
              </SelectContent>
            </Select>
          </Field>
          <ErrorNote error={invite.error} />
          <DialogFooter>
            <Button type="submit" disabled={invite.isPending}>{invite.isPending && <Loader2 className="animate-spin" />}Create invite</Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  )
}

export function TeamPage() {
  const me = useMe().data!
  const owner = me.user.role === "owner"
  const list = useApi<Page<TeamMember>>(["team"], "/v1/team")
  const [result, setResult] = useState<InviteResult | null>(null)
  const [removing, setRemoving] = useState<TeamMember | null>(null)
  const reinvite = useWrite((id: string) => api<InviteResult>("POST", `/v1/team/${id}/invite`), [["team"]])
  const remove = useWrite((id: string) => api("DELETE", `/v1/team/${id}`), [["team"]])
  const rows = list.data?.data
  return (
    <>
      <PageHeader
        title="Team"
        description={owner ? "People who can sign in to this account." : "People who can sign in to this account. Only owners can invite or remove teammates."}
        actions={owner && <Invite onDone={setResult} />}
      />
      <ErrorNote error={list.error} className="mb-3" />
      <div className="rounded-lg border">
        <Table className="table-fixed">
          <TableHeader>
            <TableRow>
              <TableHead>Member</TableHead>
              <TableHead className="w-24">Role</TableHead>
              <TableHead className="w-28">Status</TableHead>
              <TableHead className="hidden w-36 text-right md:table-cell">Last sign-in</TableHead>
              {owner && <TableHead className="w-12" />}
            </TableRow>
          </TableHeader>
          <TableBody>
            {!rows ? (
              <RowsSkeleton cols={owner ? 5 : 4} rows={3} />
            ) : (
              rows.map((m) => (
                <TableRow key={m.id}>
                  <TableCell>
                    <p className="truncate font-medium" title={m.name ?? m.email}>
                      {m.name ?? m.email}
                      {m.id === me.user.id && <span className="ml-1.5 font-normal text-muted-foreground">(you)</span>}
                    </p>
                    {m.name && <p className="truncate text-xs text-muted-foreground" title={m.email}>{m.email}</p>}
                  </TableCell>
                  <TableCell>{label(m.role)}</TableCell>
                  <TableCell><StatusBadge value={m.status} /></TableCell>
                  <TableCell className="hidden text-right text-muted-foreground md:table-cell">{m.last_login_at ? ago(m.last_login_at) : "Never"}</TableCell>
                  {owner && (
                    <TableCell>
                      {m.id !== me.user.id && (
                        <DropdownMenu>
                          <DropdownMenuTrigger asChild>
                            <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${m.email}`}><MoreHorizontal /></Button>
                          </DropdownMenuTrigger>
                          <DropdownMenuContent align="end">
                            {m.status === "invited" && (
                              <DropdownMenuItem onSelect={() => reinvite.mutate(m.id, { onSuccess: setResult, onError: (e) => toast.error(e.message) })}>
                                Re-send invite
                              </DropdownMenuItem>
                            )}
                            <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(m)}>Remove from team</DropdownMenuItem>
                          </DropdownMenuContent>
                        </DropdownMenu>
                      )}
                    </TableCell>
                  )}
                </TableRow>
              ))
            )}
          </TableBody>
        </Table>
      </div>
      <InviteLink result={result} onClose={() => setResult(null)} />
      <AlertDialog open={!!removing} onOpenChange={(o) => !o && setRemoving(null)}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>Remove {removing?.name ?? removing?.email}?</AlertDialogTitle>
            <AlertDialogDescription>They lose access to this account right away. API keys keep working; revoke any they had access to.</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>Cancel</AlertDialogCancel>
            <AlertDialogAction
              className="bg-destructive text-white hover:bg-destructive/90"
              onClick={() => remove.mutate(removing!.id, { onSuccess: () => toast.success("Teammate removed"), onError: (e) => toast.error(e.message) })}
            >
              Remove
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
    </>
  )
}
