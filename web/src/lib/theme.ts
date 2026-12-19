import { useEffect, useSyncExternalStore } from "react"

export type ThemeChoice = "light" | "dark" | "system"

const media = () => window.matchMedia("(prefers-color-scheme: dark)")
const listeners = new Set<() => void>()

function stored(): ThemeChoice {
  const t = localStorage.getItem("theme")
  return t === "light" || t === "dark" ? t : "system"
}

function apply() {
  const t = stored()
  document.documentElement.classList.toggle("dark", t === "dark" || (t === "system" && media().matches))
  listeners.forEach((l) => l())
}

export function setTheme(t: ThemeChoice) {
  if (t === "system") localStorage.removeItem("theme")
  else localStorage.setItem("theme", t)
  apply()
}

function subscribe(l: () => void) {
  listeners.add(l)
  return () => listeners.delete(l)
}

export function useTheme() {
  const choice = useSyncExternalStore(subscribe, stored)
  const resolved = useSyncExternalStore(subscribe, () =>
    document.documentElement.classList.contains("dark") ? "dark" : "light",
  )
  useEffect(() => {
    const m = media()
    m.addEventListener("change", apply)
    return () => m.removeEventListener("change", apply)
  }, [])
  return { choice, resolved: resolved as "light" | "dark", setTheme }
}
