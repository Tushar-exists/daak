// Daak docs: copy buttons on code blocks and the "on this page" highlight. No dependencies.

document.querySelectorAll(".codeblock .copy").forEach((btn) => {
  btn.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(btn.closest(".codeblock").querySelector("code").textContent)
      btn.textContent = "Copied"
    } catch {
      btn.textContent = "Press Ctrl+C"
    }
    setTimeout(() => (btn.textContent = "Copy"), 1600)
  })
})

const toc = document.querySelector(".toc")
const menu = document.querySelector(".toc-m")
const current = document.querySelector(".toc-cur")
menu?.querySelectorAll("a").forEach((a) => a.addEventListener("click", () => menu.removeAttribute("open")))

const links = [...document.querySelectorAll(".toc a, .toc-m a")]
const heads = [...new Set(links.map((a) => a.hash.slice(1)))].map((id) => document.getElementById(id)).filter(Boolean)
if (toc && heads.length && "IntersectionObserver" in window) {
  toc.classList.add("collapse") // show only the current section's endpoints; without JS everything stays open
  let active = null
  const setActive = (id) => {
    if (id === active) return
    active = id
    for (const a of links) {
      const on = a.hash === "#" + id
      on ? a.setAttribute("aria-current", "true") : a.removeAttribute("aria-current")
    }
    toc.querySelectorAll("li.open").forEach((li) => li.classList.remove("open"))
    const link = toc.querySelector(`a[href="#${CSS.escape(id)}"]`)
    link?.closest(".toc > nav > ol > li")?.classList.add("open")
    if (current) current.textContent = link ? link.textContent : ""
    // Keep the highlighted link in view inside the sidebar without scrolling the page.
    if (link) {
      const top = link.offsetTop, bottom = top + link.offsetHeight
      if (top < toc.scrollTop + 24 || bottom > toc.scrollTop + toc.clientHeight - 24) toc.scrollTop = top - toc.clientHeight / 3
    }
  }
  // The current section is the last heading above the 35% line. Headings crossing the band fire the observer,
  // which is exactly when that answer can change.
  const update = () => {
    const line = innerHeight * 0.35
    let id = heads[0].id
    for (const h of heads) {
      if (h.getBoundingClientRect().top <= line) id = h.id
      else break
    }
    setActive(id)
  }
  const io = new IntersectionObserver(update, { rootMargin: "0px 0px -65% 0px" })
  heads.forEach((h) => io.observe(h))
  update()
}
