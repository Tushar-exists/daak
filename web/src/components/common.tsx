import { useEffect, useRef, useState, type ReactNode } from "react"
import { Check, Copy, TriangleAlert, type LucideIcon } from "lucide-react"
import { toast } from "sonner"
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
  AlertDialogTrigger,
} from "@/components/ui/alert-dialog"
import { Button } from "@/components/ui/button"
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog"
import { Label } from "@/components/ui/label"
import { Skeleton } from "@/components/ui/skeleton"
import { TableCell, TableRow } from "@/components/ui/table"
import { label as fmtLabel } from "@/lib/format"
import { cn } from "@/lib/utils"

export function PageHeader({ title, description, actions }: { title: string; description?: ReactNode; actions?: ReactNode }) {
  return (
    <div className="mb-5 flex flex-wrap items-start justify-between gap-3">
      <div className="min-w-0">
        <h1 className="text-[22px] leading-7 font-semibold tracking-[-0.02em]">{title}</h1>
        {description && <p className="mt-1 max-w-[65ch] text-sm text-pretty text-muted-foreground">{description}</p>}
      </div>
      {actions && <div className="flex items-center gap-2">{actions}</div>}
    </div>
  )
}

type Tone = "positive" | "warning" | "negative" | "neutral" | "info"

const TONES: Record<string, Tone> = {
  sent: "positive", delivered: "positive", active: "positive", verified: "positive", approved: "positive",
  opened: "positive", clicked: "positive", ok: "positive", owner: "neutral",
  deferred: "warning", pending: "warning", held: "warning", invited: "warning", probation: "warning", sending: "info",
  queued: "info", unverified: "warning", failing: "warning",
  bounced: "negative", failed: "negative", paused: "negative", rejected: "negative", expired: "negative",
  complained: "negative", revoked: "negative", disabled: "negative", error: "negative",
}

const DOT: Record<Tone, string> = {
  positive: "bg-good",
  warning: "bg-warn",
  negative: "bg-bad",
  neutral: "bg-muted-foreground/60",
  info: "border-[1.5px] border-muted-foreground bg-transparent",
}

/** Status as a coloured dot plus sentence-case text. Colour carries meaning only. */
export const toneDot = (value: string) => DOT[TONES[value] ?? "neutral"]

export function StatusBadge({ value, tone, className }: { value: string; tone?: Tone; className?: string }) {
  const t = tone ?? TONES[value] ?? "neutral"
  return (
    <span className={cn("inline-flex items-center gap-1.5 text-sm whitespace-nowrap", className)}>
      <span className={cn("size-1.5 shrink-0 rounded-full", DOT[t])} aria-hidden />
      {fmtLabel(value)}
    </span>
  )
}

/** Marks test-mode keys and messages: simulated, never delivered or counted. Neutral on purpose. */
export function TestBadge({ className }: { className?: string }) {
  return (
    <span
      title="Test mode: simulated, nothing is delivered or counted"
      className={cn(
        "inline-flex shrink-0 items-center rounded border px-1.5 text-[11px] leading-[18px] font-medium text-muted-foreground",
        className,
      )}
    >
      Test
    </span>
  )
}

export function EmptyState({
  icon: Icon,
  title,
  description,
  action,
}: {
  icon: LucideIcon
  title: string
  description?: ReactNode
  action?: ReactNode
}) {
  return (
    <div className="surface flex flex-col items-start px-6 py-10 rise sm:px-10 sm:py-14">
      <Icon className="mb-4 size-5 text-muted-foreground" aria-hidden />
      <p className="text-base font-semibold tracking-tight">{title}</p>
      {description && <p className="mt-1 max-w-[52ch] text-sm text-pretty text-muted-foreground">{description}</p>}
      {action && <div className="mt-4">{action}</div>}
    </div>
  )
}

export function CopyButton({ value, label = "Copy", className }: { value: string; label?: string; className?: string }) {
  const [done, setDone] = useState(false)
  const timer = useRef<number | undefined>(undefined)
  useEffect(() => () => window.clearTimeout(timer.current), [])
  return (
    <Button
      type="button"
      variant="ghost"
      size="icon-sm"
      className={cn("shrink-0 text-muted-foreground", className)}
      aria-label={label}
      title={label}
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(value)
          setDone(true)
          window.clearTimeout(timer.current)
          timer.current = window.setTimeout(() => setDone(false), 1500)
        } catch {
          toast.error("Couldn't copy; select the text and copy it manually")
        }
      }}
    >
      <span className="grid place-items-center *:col-start-1 *:row-start-1 *:transition-[opacity,scale] *:duration-150">
        <Copy className={cn("size-4", done && "scale-75 opacity-0")} />
        <Check className={cn("size-4 text-good", !done && "scale-75 opacity-0")} />
      </span>
      <span className="sr-only" role="status">{done ? "Copied" : ""}</span>
    </Button>
  )
}

/** Monospace value with a copy button, for keys, IDs, URLs and DNS values. */
export function CopyField({ value, className }: { value: string; className?: string }) {
  return (
    <div className={cn("flex min-w-0 items-center gap-1 rounded-md border bg-muted/40 py-1 pr-1 pl-3", className)}>
      <code className="min-w-0 flex-1 truncate font-mono text-xs" title={value}>
        {value}
      </code>
      <CopyButton value={value} />
    </div>
  )
}

export function Confirm({
  trigger,
  title,
  description,
  action = "Confirm",
  destructive = true,
  onConfirm,
}: {
  trigger: ReactNode
  title: string
  description?: ReactNode
  action?: string
  destructive?: boolean
  onConfirm: () => void
}) {
  return (
    <AlertDialog>
      <AlertDialogTrigger asChild>{trigger}</AlertDialogTrigger>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{title}</AlertDialogTitle>
          {description && <AlertDialogDescription>{description}</AlertDialogDescription>}
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>Cancel</AlertDialogCancel>
          <AlertDialogAction
            className={cn(destructive && "bg-destructive text-white hover:bg-destructive/90")}
            onClick={onConfirm}
          >
            {action}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}

/** Shows a secret once. It is never stored or logged; closing the dialog forgets it. */
export function SecretDialog({
  secret,
  title,
  description,
  onClose,
}: {
  secret: string | null
  title: string
  description?: ReactNode
  onClose: () => void
}) {
  return (
    <Dialog open={secret !== null} onOpenChange={(o) => !o && onClose()}>
      <DialogContent onInteractOutside={(e) => e.preventDefault()}>
        <DialogHeader>
          <DialogTitle>{title}</DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        {secret && <CopyField value={secret} />}
        <div className="flex gap-2 rounded-md border border-warn/30 bg-warn/5 p-3 text-sm">
          <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warn" />
          <p>Copy it now and store it somewhere safe. It won't be shown again.</p>
        </div>
        <DialogFooter>
          <Button onClick={onClose}>Done</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}

export function KpiTile({ label, value, sub, i = 0 }: { label: string; value: ReactNode; sub?: ReactNode; i?: number }) {
  return (
    <div className="px-4 py-3.5 rise" style={{ "--i": i } as React.CSSProperties}>
      <p className="text-[13px] text-muted-foreground">{label}</p>
      <p className="mt-1 text-[22px] leading-7 font-semibold tracking-[-0.02em] tabular-nums">{value}</p>
      {sub && <p className="mt-1 truncate text-xs text-muted-foreground">{sub}</p>}
    </div>
  )
}

/** Figures that belong together, in one strip that wraps to the container's width. */
export function TileGrid({ children, min = 11 }: { children: ReactNode; min?: number }) {
  return (
    <div className="surface strip" style={{ gridTemplateColumns: `repeat(auto-fit, minmax(${min}rem, 1fr))` }}>
      {children}
    </div>
  )
}

export function ErrorNote({ error, className }: { error: { message: string } | null | undefined; className?: string }) {
  if (!error) return null
  return (
    <p role="alert" className={cn("text-sm text-destructive", className)}>
      {error.message}
    </p>
  )
}

export function Field({ label, htmlFor, hint, children }: { label: string; htmlFor: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="grid content-start gap-1.5">
      <Label htmlFor={htmlFor}>{label}</Label>
      {children}
      {hint && <p className="text-xs text-muted-foreground">{hint}</p>}
    </div>
  )
}

export function RowsSkeleton({ rows = 5, cols }: { rows?: number; cols: number }) {
  return (
    <>
      {Array.from({ length: rows }, (_, r) => (
        <TableRow key={r} className="hover:bg-transparent">
          {Array.from({ length: cols }, (_, c) => (
            <TableCell key={c}>
              <Skeleton className="h-4 w-full max-w-40" />
            </TableCell>
          ))}
        </TableRow>
      ))}
    </>
  )
}

export function Panel({ title, actions, children, className }: { title?: ReactNode; actions?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={cn("surface", className)}>
      {(title || actions) && (
        <div className="flex min-h-11 items-center justify-between gap-2 border-b px-4 py-1.5">
          <h2 className="text-sm font-medium">{title}</h2>
          {actions}
        </div>
      )}
      {children}
    </section>
  )
}

/** Label/value pairs in two columns. */
export function DefinitionList({ items }: { items: Array<[string, ReactNode]> }) {
  return (
    <dl className="grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-4 gap-y-2.5 text-sm">
      {items.map(([k, v]) => (
        <div key={k} className="contents">
          <dt className="text-muted-foreground">{k}</dt>
          <dd className="min-w-0 break-words">{v}</dd>
        </div>
      ))}
    </dl>
  )
}
