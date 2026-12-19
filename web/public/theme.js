// Applied before first paint so dark mode never flashes. Stored choice wins, else system preference.
(function () {
  var t = localStorage.getItem("theme")
  var dark = t === "dark" || (t !== "light" && matchMedia("(prefers-color-scheme: dark)").matches)
  document.documentElement.classList.toggle("dark", dark)
})()
