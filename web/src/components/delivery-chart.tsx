import { useId, useMemo, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react"
import { num, pct } from "@/lib/format"
import { cn } from "@/lib/utils"

export type Day = Record<string, number | string> & { day: string }
export type MetricId = "sent" | "delivery" | "bounce" | "complaint" | "open" | "click"

const n = (d: Day, k: string) => Number(d[k] ?? 0)
const ratio = (a: number, b: number) => (b > 0 ? a / b : null)
const sum = (days: Day[], k: string) => days.reduce((a, d) => a + n(d, k), 0)

type Metric = {
  label: string
  /** The figure for any set of days, one day included. null when there is nothing to divide by. */
  of: (days: Day[]) => number | null
  format: (v: number | null) => string
  detail: (days: Day[]) => string
  lowerIsBetter?: boolean
  /** Daak pauses an account above this, measured over 24 hours (src/health.rs). */
  limit?: number
}

export const METRICS: Record<MetricId, Metric> = {
  sent: { label: "Sent", of: (d) => sum(d, "sent"), format: num, detail: (d) => `${num(sum(d, "accepted"))} accepted` },
  delivery: {
    label: "Delivered", of: (d) => ratio(sum(d, "sent"), sum(d, "sent") + sum(d, "bounced")), format: (v) => pct(v),
    detail: (d) => `${num(sum(d, "deferred"))} deferrals`,
  },
  bounce: {
    label: "Bounced", of: (d) => ratio(sum(d, "bounced"), sum(d, "sent") + sum(d, "bounced")), format: (v) => pct(v),
    detail: (d) => `${num(sum(d, "bounced"))} messages`, lowerIsBetter: true, limit: 0.05,
  },
  complaint: {
    label: "Marked as spam", of: (d) => ratio(sum(d, "complained"), sum(d, "sent")), format: (v) => pct(v, 2),
    detail: (d) => `${num(sum(d, "complained"))} complaints`, lowerIsBetter: true, limit: 0.001,
  },
  open: { label: "Opened", of: (d) => ratio(sum(d, "opened"), sum(d, "sent")), format: (v) => pct(v), detail: (d) => `${num(sum(d, "opened"))} opens` },
  click: { label: "Clicked", of: (d) => ratio(sum(d, "clicked"), sum(d, "sent")), format: (v) => pct(v), detail: (d) => `${num(sum(d, "clicked"))} clicks` },
}

export const dayLabel = (d: string, opts: Intl.DateTimeFormatOptions = { day: "numeric", month: "short" }) =>
  new Date(d + "T00:00:00Z").toLocaleDateString(undefined, { ...opts, timeZone: "UTC" })

/** Change against the period before. Rates move in points, counts in percent. */
function Delta({ id, now, before }: { id: MetricId; now: number | null; before: number | null }) {
  if (now === null || before === null || before === 0) return null
  const m = METRICS[id]
  const isCount = id === "sent"
  const diff = isCount ? (now - before) / before : now - before
  const digits = id === "complaint" ? 2 : 1
  const text = `${Math.abs(diff * 100).toFixed(isCount ? 0 : digits)}${isCount ? "%" : " pt"}`
  if (Number.parseFloat(text) === 0) return <span className="text-muted-foreground">No change</span>
  // Volume is neither good nor bad, and a rate only earns colour once it has really moved.
  const tone = isCount || Math.abs(diff) < (id === "complaint" ? 0.0003 : 0.005) ? "" : diff > 0 !== !!m.lowerIsBetter ? "text-good" : "text-bad"
  return (
    <span className={cn("tabular-nums", tone || "text-foreground")}>
      <span aria-hidden>{diff > 0 ? "+" : "−"}</span>
      <span className="sr-only">{diff > 0 ? "up " : "down "}</span>
      {text}
    </span>
  )
}

/** A round number at or above v, so the top gridline is readable. */
function ceiling(v: number) {
  if (v <= 0) return 1
  const p = 10 ** Math.floor(Math.log10(v))
  return [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].map((k) => k * p).find((x) => x >= v * 0.9999)!
}

/**
 * The figures and their chart as one instrument. Choose a figure to plot it; point at a day (or use the
 * arrow keys) and every figure reads that day instead of the whole period.
 */
export function DeliveryChart({ days, before, metrics, period }: { days: Day[]; before: Day[] | null; metrics: MetricId[]; period: ReactNode }) {
  const [metric, setMetric] = useState<MetricId>("sent")
  const [at, setAt] = useState<number | null>(null)
  const hint = useId()
  const m = METRICS[metric]
  const day = at === null ? null : days[at]
  const scope = day ? [day] : days

  const values = useMemo(() => days.map((d) => m.of([d])), [days, m])
  const peak = Math.max(0, ...values.map((v, i) => (v ?? 0) + (metric === "sent" ? n(days[i]!, "bounced") : 0)))
  // The limit joins the scale only once the data comes near it; otherwise it would flatten every bar.
  const showLimit = m.limit !== undefined && peak > m.limit * 0.6
  const nearOne = metric === "delivery"
  const floor = nearOne ? Math.floor(Math.min(1, ...values.filter((v): v is number => v !== null)) * 50 - 0.0001) / 50 : 0
  const top = nearOne ? 1 : ceiling(showLimit ? Math.max(peak, m.limit! * 1.15) : peak)
  const y = (v: number) => Math.max(0, Math.min(1, (v - floor) / (top - floor || 1)))
  const every = Math.max(1, Math.ceil(days.length / 6))

  const point = (e: PointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect()
    setAt(Math.max(0, Math.min(days.length - 1, Math.floor(((e.clientX - r.left) / r.width) * days.length))))
  }
  const key = (e: KeyboardEvent) => {
    const last = days.length - 1
    const next = { ArrowLeft: Math.max(0, (at ?? days.length) - 1), ArrowRight: Math.min(last, (at ?? -1) + 1), Home: 0, End: last }[e.key]
    if (next !== undefined) {
      e.preventDefault()
      setAt(next)
    } else if (e.key === "Escape") setAt(null)
  }

  return (
    <section className="surface rise" aria-label="Delivery">
      <div className="strip border-b" style={{ gridTemplateColumns: "repeat(auto-fit, minmax(9.5rem, 1fr))" }} role="group" aria-label="Choose a figure to plot">
        {metrics.map((id) => {
          const x = METRICS[id]
          const v = x.of(scope)
          const over = x.limit !== undefined && v !== null && v > x.limit
          return (
            <button
              key={id}
              type="button"
              aria-pressed={metric === id}
              onClick={() => setMetric(id)}
              className={cn(
                "group relative px-4 pt-3.5 pb-3 text-left outline-none hover:bg-muted/50 focus-visible:z-10 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset",
                "after:absolute after:inset-x-0 after:bottom-0 after:h-0.5 after:bg-foreground after:opacity-0 aria-pressed:after:opacity-100",
              )}
            >
              <span className="block text-[13px] text-muted-foreground group-aria-pressed:text-foreground">{x.label}</span>
              <span className={cn("mt-1 block text-[22px] leading-7 font-semibold tracking-[-0.02em] tabular-nums", over && "text-bad")}>{x.format(v)}</span>
              <span className="mt-0.5 flex h-4 flex-wrap gap-x-1.5 overflow-hidden text-xs whitespace-nowrap text-muted-foreground">
                {!day && before && <Delta id={id} now={v} before={x.of(before)} />}
                <span className="tabular-nums">{x.detail(scope)}</span>
              </span>
            </button>
          )
        })}
      </div>

      <div className="px-4 pt-3 pb-3.5">
        <div className="flex h-8 items-center justify-between gap-3 text-[13px]">
          <p className="truncate font-medium" aria-live="polite">
            {day ? dayLabel(day.day, { weekday: "long", day: "numeric", month: "long" }) : <>{m.label} per day</>}
            {day && <span className="ml-2 font-normal text-muted-foreground tabular-nums">{m.format(values[at!] ?? null)}</span>}
          </p>
          {period}
        </div>

        <div className="mt-2 grid grid-cols-[minmax(0,1fr)_auto] gap-x-3">
          <div
            role="slider"
            tabIndex={0}
            aria-label={`${m.label} by day`}
            aria-describedby={hint}
            aria-valuemin={0}
            aria-valuemax={days.length - 1}
            aria-valuenow={at ?? days.length - 1}
            aria-valuetext={day ? `${dayLabel(day.day)}: ${m.format(values[at!] ?? null)}` : "Whole period"}
            onPointerMove={point}
            onPointerDown={point}
            onPointerLeave={() => setAt(null)}
            onBlur={() => setAt(null)}
            onKeyDown={key}
            className="relative h-52 touch-pan-y rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-4 focus-visible:ring-offset-card"
          >
            {[1, 0.5, 0].map((g) => (
              <div key={g} className="absolute inset-x-0 h-px bg-border" style={{ bottom: `${g * 100}%` }} aria-hidden />
            ))}
            {showLimit && (
              <div className="absolute inset-x-0 z-10 h-px bg-bad" style={{ bottom: `${y(m.limit!) * 100}%` }}>
                <span className="absolute bottom-1 left-0 bg-card/85 pr-1.5 text-[11px] leading-4 text-bad">Daak pauses sending above {pct(m.limit, m.limit! < 0.01 ? 1 : 0)}</span>
              </div>
            )}
            <div className="absolute inset-0 flex items-end" aria-hidden>
              {days.map((d, i) => {
                const v = values[i] ?? null
                const over = m.limit !== undefined && v !== null && v > m.limit
                return (
                  <div key={d.day} className="flex h-full min-w-0 flex-1 flex-col justify-end">
                    {metric === "sent" && <div className="mx-auto w-[82%] max-w-6 rounded-t-[2px] bg-bad" style={{ height: `${y(n(d, "bounced")) * 100}%` }} />}
                    <div
                      className={cn("mx-auto w-[82%] max-w-6 origin-bottom transition-[height] duration-300 ease-swap", metric !== "sent" && "rounded-t-[2px]", over ? "bg-bad" : i === at ? "bg-chart-ink" : "bg-chart-bar")}
                      style={{ height: `${y(v ?? floor) * 100}%`, animation: "grow 500ms var(--ease-out-quart) both", animationDelay: `${(i / days.length) * 160}ms` }}
                    />
                  </div>
                )
              })}
            </div>
          </div>
          <div className="relative w-9 text-right text-[11px] text-muted-foreground tabular-nums" aria-hidden>
            {[1, 0.5, 0].map((g) => {
              const v = floor + (top - floor) * g
              return (
                <span key={g} className="absolute right-0 translate-y-1/2" style={{ bottom: `${g * 100}%` }}>
                  {metric === "sent" ? new Intl.NumberFormat(undefined, { notation: "compact" }).format(v) : `${+(v * 100).toFixed(2)}%`}
                </span>
              )
            })}
          </div>
          <div className="mt-2 flex text-[11px] text-muted-foreground" aria-hidden>
            {days.map((d, i) => (
              <span key={d.day} className="h-4 min-w-0 flex-1">
                <span className="whitespace-nowrap">{i % every === 0 && i < days.length - every / 2 ? dayLabel(d.day) : ""}</span>
              </span>
            ))}
          </div>
        </div>
        <p id={hint} className="sr-only">Use the left and right arrow keys to read each day. Escape returns to the whole period.</p>
        {metric === "sent" && (
          <p className="mt-1.5 flex items-center gap-4 text-xs text-muted-foreground" aria-hidden>
            <span className="flex items-center gap-1.5"><span className="size-2 rounded-[2px] bg-chart-bar" />Sent</span>
            <span className="flex items-center gap-1.5"><span className="size-2 rounded-[2px] bg-bad" />Bounced</span>
          </p>
        )}
        {nearOne && floor > 0 && <p className="mt-1.5 text-xs text-muted-foreground">Axis starts at {Math.round(floor * 100)}%.</p>}
      </div>
    </section>
  )
}
