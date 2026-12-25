import { label, num } from "@/lib/format"
import { cn } from "@/lib/utils"

/** Order and colour of message states in progress bars. */
const SEGMENTS: Array<[string, string]> = [
  ["sent", "bg-foreground/80"],
  ["bounced", "bg-bad"],
  ["expired", "bg-bad/50"],
  ["deferred", "bg-warn"],
  ["sending", "bg-foreground/40"],
  ["queued", "bg-foreground/20"],
  ["held", "bg-warn/50"],
  ["dropped", "bg-foreground/30"],
  ["cancelled", "bg-foreground/10"],
]

export const FINAL = ["sent", "bounced", "expired", "dropped", "cancelled"]

export function StateBar({ counts, total, className, legend = false }: { counts: Record<string, number>; total: number; className?: string; legend?: boolean }) {
  const t = Math.max(total, Object.values(counts).reduce((a, b) => a + b, 0), 1)
  const present = SEGMENTS.filter(([k]) => counts[k])
  return (
    <div className={className}>
      <div className="flex h-1.5 w-full overflow-hidden rounded-full bg-muted" role="img" aria-label={present.map(([k]) => `${label(k)} ${counts[k]}`).join(", ")}>
        {present.map(([k, c]) => (
          <div key={k} className={cn("h-full transition-[width] duration-500", c)} style={{ width: `${(counts[k]! / t) * 100}%` }} />
        ))}
      </div>
      {legend && (
        <ul className="mt-3 flex flex-wrap gap-x-4 gap-y-1.5 text-xs">
          {present.map(([k, c]) => (
            <li key={k} className="flex items-center gap-1.5">
              <span className={cn("size-2 rounded-sm", c)} aria-hidden />
              <span className="text-muted-foreground">{label(k)}</span>
              <span className="tabular-nums">{num(counts[k])}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}
