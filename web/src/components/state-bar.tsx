import { label, num } from "@/lib/format"
import { cn } from "@/lib/utils"

/** Order and colour of message states in progress bars. */
const SEGMENTS: Array<[string, string]> = [
  ["sent", "bg-emerald-500"],
  ["bounced", "bg-red-500"],
  ["expired", "bg-red-300 dark:bg-red-800"],
  ["deferred", "bg-amber-500"],
  ["sending", "bg-[#4a74c0]"],
  ["queued", "bg-[#9db8e3] dark:bg-[#2b4f6e]"],
  ["held", "bg-amber-300 dark:bg-amber-800"],
  ["dropped", "bg-neutral-400 dark:bg-neutral-500"],
  ["cancelled", "bg-neutral-300 dark:bg-neutral-700"],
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
