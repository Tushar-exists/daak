const nf = new Intl.NumberFormat()
export const num = (n: number | null | undefined) => (n == null ? "–" : nf.format(n))

export const pct = (r: number | null | undefined, digits = 1) => (r == null ? "–" : `${(r * 100).toFixed(digits)}%`)

const dtf = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" })
const df = new Intl.DateTimeFormat(undefined, { dateStyle: "medium" })
export const dateTime = (s: string | null | undefined) => (s ? dtf.format(new Date(s)) : "–")
export const date = (s: string | null | undefined) => (s ? df.format(new Date(s)) : "–")

const rtf = new Intl.RelativeTimeFormat(undefined, { numeric: "auto" })
export function ago(s: string | null | undefined) {
  if (!s) return "–"
  const secs = (new Date(s).getTime() - Date.now()) / 1000
  const abs = Math.abs(secs)
  if (abs < 45) return "just now"
  if (abs < 3600) return rtf.format(Math.round(secs / 60), "minute")
  if (abs < 86400) return rtf.format(Math.round(secs / 3600), "hour")
  if (abs < 86400 * 30) return rtf.format(Math.round(secs / 86400), "day")
  return date(s)
}

export function duration(secs: number | null | undefined) {
  if (secs == null) return "–"
  if (secs < 60) return `${Math.round(secs)}s`
  if (secs < 3600) return `${Math.round(secs / 60)}m`
  if (secs < 86400) return `${(secs / 3600).toFixed(1)}h`
  return `${(secs / 86400).toFixed(1)}d`
}

/** A gap between two events, at the precision that matters: 704 ms, 4.2 s, 5 min. */
export function gap(ms: number) {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))} ms`
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)} s`
  if (ms < 60_000) return `${Math.round(ms / 1000)} s`
  if (ms < 3_600_000) return `${Math.round(ms / 60_000)} min`
  if (ms < 86_400_000) return `${(ms / 3_600_000).toFixed(1)} h`
  return `${(ms / 86_400_000).toFixed(1)} d`
}

/** "snake_case" -> "Snake case" */
export const label = (s: string) => {
  const t = s.replace(/_/g, " ")
  return t.charAt(0).toUpperCase() + t.slice(1)
}
