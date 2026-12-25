import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react"
import { useNavigate } from "react-router"
import { Dialog as DialogPrimitive } from "radix-ui"
import { Hash, Moon, Search, Sun, type LucideIcon } from "lucide-react"
import { useTheme } from "@/lib/theme"
import { cn } from "@/lib/utils"

export type Command = { label: string; icon: LucideIcon; to: string; words?: string }

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
export const isMac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform)

/** Jump anywhere, or straight to a message by recipient or ID. Opened by keyboard all day, so it never animates. */
export function CommandMenu({ open, onOpenChange, commands, canSearch }: { open: boolean; onOpenChange: (o: boolean) => void; commands: Command[]; canSearch: boolean }) {
  const nav = useNavigate()
  const { resolved, setTheme } = useTheme()
  const [q, setQ] = useState("")
  const [at, setAt] = useState(0)
  const id = useId()
  const listRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key.toLowerCase() === "k" && (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey) {
        e.preventDefault()
        onOpenChange(!open)
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [open, onOpenChange])
  useEffect(() => { if (open) { setQ(""); setAt(0) } }, [open])

  const items = useMemo(() => {
    const t = q.trim()
    const words = t.toLowerCase().split(/\s+/).filter(Boolean)
    const out: Array<{ key: string; label: string; icon: LucideIcon; run: () => void }> = []
    if (canSearch && UUID.test(t)) out.push({ key: "id", label: `Open message ${t.slice(0, 8)}`, icon: Hash, run: () => nav(`/messages?id=${t}`) })
    const pages = commands.filter((c) => words.every((w) => `${c.label} ${c.words ?? ""}`.toLowerCase().includes(w)))
    const go = pages.map((c) => ({ key: c.to, label: c.label, icon: c.icon, run: () => nav(c.to) }))
    const find = canSearch && t && !UUID.test(t) ? [{ key: "find", label: `Find messages to “${t}”`, icon: Search, run: () => nav(`/messages?q=${encodeURIComponent(t)}`) }] : []
    // An address is a search, not a page name.
    out.push(...(t.includes("@") ? [...find, ...go] : [...go, ...find]))
    const other = resolved === "dark" ? "light" : "dark"
    if (words.every((w) => `switch to ${other} theme mode`.includes(w))) out.push({ key: "theme", label: `Switch to ${other} mode`, icon: other === "dark" ? Moon : Sun, run: () => setTheme(other) })
    return out
  }, [q, commands, canSearch, nav, resolved, setTheme])
  const current = Math.min(at, items.length - 1)

  const pick = (i: number) => {
    const it = items[i]
    if (!it) return
    onOpenChange(false)
    it.run()
  }
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.nativeEvent.isComposing) return
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault()
      const next = items.length ? (current + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length : 0
      setAt(next)
      listRef.current?.children[next]?.scrollIntoView({ block: "nearest" })
    } else if (e.key === "Enter") {
      e.preventDefault()
      pick(current)
    }
  }

  return (
    <DialogPrimitive.Root open={open} onOpenChange={onOpenChange}>
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="fixed inset-0 z-50 bg-black/25 dark:bg-black/55" />
        <DialogPrimitive.Content aria-describedby={undefined} className="fixed top-[14vh] left-1/2 z-50 w-[calc(100%-2rem)] max-w-lg -translate-x-1/2 overflow-hidden rounded-2xl bg-popover text-popover-foreground shadow-pop outline-none">
          <DialogPrimitive.Title className="sr-only">Search or jump to</DialogPrimitive.Title>
          <div className="flex items-center gap-3 border-b px-4">
            <Search className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            <input
              autoFocus
              role="combobox"
              aria-expanded
              aria-controls={`${id}-list`}
              aria-activedescendant={items.length ? `${id}-${current}` : undefined}
              aria-label={canSearch ? "Page, recipient or message ID" : "Page"}
              placeholder={canSearch ? "Page, recipient or message ID" : "Page"}
              className="h-12 w-full bg-transparent text-[15px] outline-none placeholder:text-muted-foreground"
              value={q}
              onChange={(e) => { setQ(e.target.value); setAt(0) }}
              onKeyDown={onKeyDown}
            />
          </div>
          <div ref={listRef} id={`${id}-list`} role="listbox" aria-label="Results" className="max-h-[min(22rem,55vh)] overflow-y-auto p-1.5">
            {items.map((it, i) => (
              <div
                key={it.key}
                id={`${id}-${i}`}
                role="option"
                aria-selected={i === current}
                onPointerMove={() => i !== current && setAt(i)}
                onClick={() => pick(i)}
                className={cn("flex h-9 cursor-pointer items-center gap-3 rounded-[10px] px-2.5 text-sm", i === current && "bg-accent")}
              >
                <it.icon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
                <span className="truncate">{it.label}</span>
              </div>
            ))}
            {!items.length && <p className="px-2.5 py-6 text-sm text-muted-foreground">No page matches “{q.trim()}”.</p>}
          </div>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  )
}
