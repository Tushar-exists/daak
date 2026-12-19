// Placeholder helpers for the template editor's sample variables. Rendering itself is server-side
// (POST /v1/templates/preview), so previews match delivery exactly.

/** Placeholder paths used in the given strings, in first-seen order. */
export function placeholders(...parts: string[]): string[] {
  const out = new Set<string>()
  for (const p of parts) for (const m of p.matchAll(/\{\{\s*([^}]+?)\s*\}\}/g)) out.add(m[1]!)
  return [...out]
}

/** "first_name" -> "First name": a visible stand-in value for previews. */
const humanize = (k: string) => {
  const s = k.replace(/_/g, " ")
  return s.charAt(0).toUpperCase() + s.slice(1)
}

/** Sample vars object for the given placeholder paths ("user.name" nests). */
export function sampleVars(paths: string[]): Record<string, unknown> {
  const root: Record<string, unknown> = {}
  for (const path of paths) {
    const keys = path.split(".")
    let o = root
    keys.forEach((k, i) => {
      if (i === keys.length - 1) o[k] ??= humanize(k)
      else o = (o[k] ??= {}) as Record<string, unknown>
    })
  }
  return root
}
