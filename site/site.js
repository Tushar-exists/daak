// Daak site: app links, header, code tabs, copy, the delivery log, the plan picker. No dependencies.

// Where the app lives. Empty = this host; set <meta name="app-url"> when the site is hosted apart from the app.
const app = (document.querySelector('meta[name="app-url"]')?.content || "").replace(/\/$/, "")
document.querySelectorAll("[data-app-path]").forEach((a) => (a.href = app + a.dataset.appPath))
document.querySelectorAll(".app-origin").forEach((el) => (el.textContent = app || location.origin))
document.querySelectorAll("[data-year]").forEach((el) => (el.textContent = new Date().getFullYear()))

// Header gains a hairline once the page scrolls; the phone menu closes after a pick.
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

// The delivery log plays once it's in view; Replay runs it again.
const log = document.querySelector(".log")
if (log) {
  const io = new IntersectionObserver(([e]) => e.isIntersecting && (log.classList.add("play"), io.disconnect()), { threshold: 0.3 })
  io.observe(log)
  document.querySelector(".replay")?.addEventListener("click", () => {
    log.classList.remove("play")
    void log.offsetWidth // restart the animation
    log.classList.add("play")
  })
}

// Plan picker: a log scale from 10 to 50,000 a day, rounded to a number people would say. The plan that fits lights up.
const volume = document.getElementById("volume")
if (volume) {
  const out = document.getElementById("volume-out")
  const rows = [...document.querySelectorAll("[data-cap]")]
  const update = () => {
    const raw = 10 * 5000 ** (volume.value / 100)
    const step = 10 ** Math.floor(Math.log10(raw)) / 2
    const n = Math.min(50000, Math.round(raw / step) * step)
    const fit = rows.find((r) => Number(r.dataset.cap) >= n)
    rows.forEach((r) => r.classList.toggle("fits", r === fit))
    out.textContent = n.toLocaleString("en-US") + " emails"
    volume.setAttribute("aria-valuetext", `${out.textContent} a day, fits ${fit.querySelector("th").textContent}`)
    volume.style.setProperty("--p", volume.value + "%")
  }
  volume.addEventListener("input", update)
  volume.closest(".picker").hidden = false
  update()
}
