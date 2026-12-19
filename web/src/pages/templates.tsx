import { useEffect, useMemo, useState } from "react"
import { Link, useNavigate, useParams } from "react-router"
import { useQueryClient } from "@tanstack/react-query"
import { toast } from "sonner"
import { ArrowLeft, FileText, Loader2, Plus, Trash2 } from "lucide-react"
import { Confirm, CopyButton, EmptyState, ErrorNote, Field, PageHeader, Panel, RowsSkeleton } from "@/components/common"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { Skeleton } from "@/components/ui/skeleton"
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table"
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs"
import { Textarea } from "@/components/ui/textarea"
import { api, useApi, type ApiError, type Page, type Template } from "@/lib/api"
import { ago, dateTime } from "@/lib/format"
import { placeholders, sampleVars } from "@/lib/template"

export function TemplatesPage() {
  const list = useApi<Page<Template>>(["templates"], "/v1/templates")
  const nav = useNavigate()
  const rows = list.data?.data
  const newBtn = (
    <Button size="sm" asChild>
      <Link to="/templates/new"><Plus /> New template</Link>
    </Button>
  )
  return (
    <>
      <PageHeader title="Templates" description="Reusable subject and body with {{variables}}. Send with template_id." actions={rows?.length ? newBtn : undefined} />
      <ErrorNote error={list.error} className="mb-3" />
      {rows && rows.length === 0 ? (
        <EmptyState icon={FileText} title="No templates yet" description="Store a message once and fill in names, links and amounts per recipient." action={newBtn} />
      ) : (
        <div className="rounded-lg border">
          <Table className="table-fixed">
            <TableHeader>
              <TableRow>
                <TableHead className="w-[30%]">Name</TableHead>
                <TableHead className="hidden sm:table-cell">Subject</TableHead>
                <TableHead className="hidden w-24 md:table-cell">Parts</TableHead>
                <TableHead className="w-32 text-right">Updated</TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {!rows ? (
                <RowsSkeleton cols={4} />
              ) : (
                rows.map((t) => (
                  <TableRow key={t.id} className="cursor-pointer" tabIndex={0} onClick={() => nav(`/templates/${t.id}`)} onKeyDown={(e) => e.key === "Enter" && nav(`/templates/${t.id}`)}>
                    <TableCell className="truncate font-medium" title={t.name}>{t.name}</TableCell>
                    <TableCell className="hidden truncate text-muted-foreground sm:table-cell" title={t.subject}>{t.subject}</TableCell>
                    <TableCell className="hidden text-muted-foreground md:table-cell">{[t.html && "HTML", t.text && "Text"].filter(Boolean).join(" + ")}</TableCell>
                    <TableCell className="text-right text-muted-foreground" title={dateTime(t.updated_at)}>{ago(t.updated_at)}</TableCell>
                  </TableRow>
                ))
              )}
            </TableBody>
          </Table>
        </div>
      )}
    </>
  )
}

const HINT = (
  <>
    Use <code className="font-mono">{"{{name}}"}</code> placeholders, filled from each send's vars. <code className="font-mono">{"{{unsubscribe_url}}"}</code> becomes the recipient's one-click unsubscribe link.
  </>
)

type Draft = { name: string; subject: string; text: string; html: string }
type Preview = { subject: string; text: string | null; html: string | null }

const STARTER: Draft = {
  name: "",
  subject: "Welcome, {{first_name}}",
  text: "Hi {{first_name}},\n\nThanks for signing up.\n",
  html: '<div style="font-family:system-ui,sans-serif;font-size:15px;line-height:1.5;color:#171717">\n  <p>Hi {{first_name}},</p>\n  <p>Thanks for signing up.</p>\n</div>\n',
}

export function TemplateEditorPage() {
  const { id } = useParams()
  const isNew = id === "new"
  const nav = useNavigate()
  const qc = useQueryClient()
  const saved = useApi<Template>(["template", id], isNew ? null : `/v1/templates/${id}`)
  const [draft, setDraft] = useState<Draft | null>(isNew ? STARTER : null)
  const [varsText, setVarsText] = useState<string | null>(null)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<ApiError | null>(null)

  useEffect(() => {
    if (saved.data && !draft) {
      const t = saved.data
      setDraft({ name: t.name, subject: t.subject, text: t.text ?? "", html: t.html ?? "" })
    }
  }, [saved.data, draft])

  const d = draft ?? STARTER
  const keys = useMemo(() => placeholders(d.subject, d.text, d.html), [d.subject, d.text, d.html])
  const vars = varsText ?? JSON.stringify(sampleVars(keys.filter((k) => k !== "unsubscribe_url")), null, 2)
  let parsed: unknown = {}
  let varsError: string | null = null
  try {
    parsed = JSON.parse(vars || "{}")
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) varsError = "Sample variables must be a JSON object"
  } catch {
    varsError = "Not valid JSON yet"
  }

  const t = saved.data
  const dirty = isNew || !t || d.name !== t.name || d.subject !== t.subject || d.text !== (t.text ?? "") || d.html !== (t.html ?? "")
  // The server renders the current draft (saved or not) exactly as delivery will.
  const preview = useDraftPreview(d, varsError ? null : parsed)

  const set = (k: keyof Draft) => (e: { target: { value: string } }) => setDraft({ ...d, [k]: e.target.value })

  const save = async () => {
    setSaving(true)
    setError(null)
    const body = { name: d.name, subject: d.subject, text: d.text || null, html: d.html || null }
    try {
      const res = isNew ? await api<Template>("POST", "/v1/templates", body) : await api<Template>("PUT", `/v1/templates/${id}`, body)
      qc.setQueryData(["template", res.id], res)
      qc.invalidateQueries({ queryKey: ["templates"] })
      toast.success(isNew ? "Template created" : "Template saved")
      if (isNew) nav(`/templates/${res.id}`, { replace: true })
    } catch (e) {
      setError(e as ApiError)
    } finally {
      setSaving(false)
    }
  }

  const remove = async () => {
    try {
      await api("DELETE", `/v1/templates/${id}`)
      qc.invalidateQueries({ queryKey: ["templates"] })
      toast.success("Template deleted")
      nav("/templates", { replace: true })
    } catch (e) {
      toast.error((e as ApiError).message)
    }
  }

  if (!isNew && saved.error) return <ErrorNote error={saved.error} />
  if (!draft) return <Skeleton className="h-96" />

  return (
    <>
      <Link to="/templates" className="mb-3 inline-flex items-center gap-1 text-sm text-muted-foreground hover:text-foreground">
        <ArrowLeft className="size-4" /> Templates
      </Link>
      <PageHeader
        title={isNew ? "New template" : t?.name ?? "Template"}
        description={
          !isNew && t ? (
            <span className="inline-flex items-center gap-1">
              <code className="font-mono text-xs">{t.id}</code>
              <CopyButton value={t.id} label="Copy template ID" />
            </span>
          ) : undefined
        }
        actions={
          <>
            {!isNew && (
              <Confirm
                trigger={<Button variant="ghost" size="sm" aria-label="Delete template"><Trash2 /> Delete</Button>}
                title="Delete this template?"
                description="Messages already sent with it are not affected. API calls that use its ID will fail."
                action="Delete"
                onConfirm={remove}
              />
            )}
            <Button size="sm" onClick={save} disabled={saving || !dirty}>
              {saving && <Loader2 className="animate-spin" />}
              {isNew ? "Create template" : dirty ? "Save changes" : "Saved"}
            </Button>
          </>
        }
      />
      <ErrorNote error={error} className="mb-4" />
      <div className="grid gap-6 xl:grid-cols-2">
        <div className="grid content-start gap-4">
          <Field label="Name" htmlFor="name" hint="Unique within the account.">
            <Input id="name" maxLength={100} value={d.name} onChange={set("name")} placeholder="Welcome email" />
          </Field>
          <Field label="Subject" htmlFor="subject">
            <Input id="subject" maxLength={998} value={d.subject} onChange={set("subject")} />
          </Field>
          <Tabs defaultValue="html">
            <TabsList>
              <TabsTrigger value="html">HTML</TabsTrigger>
              <TabsTrigger value="text">Plain text</TabsTrigger>
              <TabsTrigger value="vars">Sample variables</TabsTrigger>
            </TabsList>
            <TabsContent value="html">
              <Textarea aria-label="HTML body" value={d.html} onChange={set("html")} rows={16} spellCheck={false} className="min-h-80 font-mono text-xs" />
              <p className="mt-1.5 text-xs text-muted-foreground">{HINT}</p>
            </TabsContent>
            <TabsContent value="text">
              <Textarea aria-label="Plain text body" value={d.text} onChange={set("text")} rows={16} className="min-h-80 font-mono text-xs" />
              <p className="mt-1.5 text-xs text-muted-foreground">Sent alongside the HTML. Some clients and filters only read this part. {HINT}</p>
            </TabsContent>
            <TabsContent value="vars">
              <Textarea aria-label="Sample variables as JSON" value={vars} onChange={(e) => setVarsText(e.target.value)} rows={16} spellCheck={false} className="min-h-80 font-mono text-xs" />
              <p className={`mt-1.5 text-xs ${varsError ? "text-destructive" : "text-muted-foreground"}`}>
                {varsError ?? `Used for the preview only. Placeholders found: ${keys.length ? keys.join(", ") : "none"}.`}
              </p>
            </TabsContent>
          </Tabs>
        </div>
        <Panel
          title="Preview"
          actions={<span className="flex items-center gap-1.5 text-xs text-muted-foreground">{preview.pending && <Loader2 className="size-3 animate-spin" />}{dirty ? "Unsaved draft, rendered by the server" : "Rendered by the server"}</span>}
          className="flex min-h-[32rem] flex-col overflow-hidden xl:sticky xl:top-16 xl:self-start"
        >
          <div className="border-b px-4 py-3">
            <p className="text-xs text-muted-foreground">Subject</p>
            <p className="truncate text-sm font-medium" title={preview.subject}>{preview.subject || "–"}</p>
          </div>
          {preview.html ? (
            // sandbox="" : no scripts, no forms, no same-origin access.
            <iframe title="HTML preview" sandbox="" srcDoc={preview.html} className="min-h-[28rem] w-full flex-1 bg-white" />
          ) : (
            <pre className="flex-1 p-4 font-mono text-xs whitespace-pre-wrap">{preview.text || "Nothing to preview yet."}</pre>
          )}
        </Panel>
      </div>
    </>
  )
}

/** Renders the draft on the server (POST /v1/templates/preview), debounced; keeps the last good result. */
function useDraftPreview(d: Draft, vars: unknown | null): Preview & { pending: boolean } {
  const [out, setOut] = useState<Preview>({ subject: "", text: null, html: null })
  const [pending, setPending] = useState(true)
  const key = JSON.stringify([d.subject, d.text, d.html, vars])
  useEffect(() => {
    if (vars === null || !d.subject) return
    let live = true
    setPending(true)
    const h = setTimeout(() => {
      api<Preview>("POST", "/v1/templates/preview", { subject: d.subject, text: d.text || null, html: d.html || null, vars })
        .then((p) => live && setOut(p))
        .catch(() => {})
        .finally(() => live && setPending(false))
    }, 350)
    return () => {
      live = false
      clearTimeout(h)
    }
  }, [key])
  return { ...out, pending }
}
