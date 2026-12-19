// Daak site: app links, header, code tabs, copy, section reveals, counters, the delivery log. No dependencies.

const reduced = matchMedia("(prefers-reduced-motion: reduce)").matches

// Where the app lives. Empty = this host; set <meta name="app-url"> when the site is hosted apart from the app.
const app = (document.querySelector('meta[name="app-url"]')?.content || "").replace(/\/$/, "")
document.querySelectorAll("[data-app-path]").forEach((a) => (a.href = app + a.dataset.appPath))
document.querySelectorAll(".app-origin").forEach((el) => (el.textContent = app || location.origin))
document.querySelectorAll("[data-year]").forEach((el) => (el.textContent = new Date().getFullYear()))

// Header deepens its shadow once the page scrolls; the phone menu closes after a pick.
const header = document.querySelector(".header")
const onScroll = () => header?.classList.toggle("scrolled", scrollY > 8)
addEventListener("scroll", onScroll, { passive: true })
onScroll()
document.querySelectorAll(".menu a").forEach((a) => a.addEventListener("click", () => a.closest("details").removeAttribute("open")))

// Tabs (WAI-ARIA pattern: click, arrows, Home/End).
document.querySelectorAll('[role="tablist"]').forEach((list) => {
  const tabs = [...list.querySelectorAll('[role="tab"]')]
  const select = (tab, focus) => {
    for (const t of tabs) {
      const on = t === tab
      t.setAttribute("aria-selected", String(on))
      t.tabIndex = on ? 0 : -1
      document.getElementById(t.getAttribute("aria-controls")).hidden = !on
    }
    if (focus) tab.focus()
  }
  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => select(tab))
    tab.addEventListener("keydown", (e) => {
      const next = { ArrowRight: i + 1, ArrowLeft: i - 1, Home: 0, End: tabs.length - 1 }[e.key]
      if (next === undefined) return
      e.preventDefault()
      select(tabs[(next + tabs.length) % tabs.length], true)
    })
  })
})

// Copy the visible code block.
document.querySelectorAll("[data-copy]").forEach((btn) => {
  const label = btn.querySelector("span")
  btn.addEventListener("click", async () => {
    const pre = [...btn.closest(".panel").querySelectorAll("pre")].find((p) => !p.hidden)
    try {
      await navigator.clipboard.writeText(pre.innerText.trim())
      label.textContent = "Copied"
    } catch {
      label.textContent = "Press Ctrl+C"
    }
    setTimeout(() => (label.textContent = "Copy"), 1600)
  })
})

// Numbers roll to their value when their section enters.
const fmt = new Intl.NumberFormat("en-US")
function count(el) {
  const to = Number(el.dataset.count), suffix = el.dataset.suffix || ""
  if (reduced) return
  const start = performance.now(), dur = 1400
  const tick = (now) => {
    const t = Math.min(1, (now - start) / dur), eased = 1 - Math.pow(1 - t, 4)
    el.textContent = fmt.format(Math.round(to * eased)) + suffix
    if (t < 1) requestAnimationFrame(tick)
  }
  requestAnimationFrame(tick)
}

// Sections flip to "enter" once; the delivery log plays when it's in view.
const log = document.querySelector(".log")
const enter = (el) => {
  if (el === log) return el.classList.add("play")
  el.classList.add("enter")
  el.querySelectorAll("[data-count]").forEach(count)
}
if ("IntersectionObserver" in window) {
  const io = new IntersectionObserver(
    (entries) => entries.forEach((e) => e.isIntersecting && (enter(e.target), io.unobserve(e.target))),
    { threshold: 0.12, rootMargin: "0px 0px -60px 0px" },
  )
  document.querySelectorAll(".rv").forEach((el) => io.observe(el))
  if (log) io.observe(log)
} else {
  document.querySelectorAll(".rv").forEach(enter)
  if (log) enter(log)
}

document.querySelector(".replay")?.addEventListener("click", () => {
  log.classList.remove("play")
  void log.offsetWidth // restart the animation
  log.classList.add("play")
})
