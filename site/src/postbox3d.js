// The closing band's 3D Indian pillar post box: envelopes spiral in and drop through the slot, one after
// another. Built from primitives (no model files). Pauses offscreen and in hidden tabs; the page only loads
// this with WebGL and without prefers-reduced-motion.
import {
  ACESFilmicToneMapping, BoxGeometry, CanvasTexture, CircleGeometry, CylinderGeometry, DirectionalLight, Group,
  HemisphereLight, MathUtils, Mesh, MeshBasicMaterial, MeshStandardMaterial, PerspectiveCamera, Quaternion, Scene,
  SphereGeometry, SRGBColorSpace, Vector3, WebGLRenderer,
} from "three"

const RED = 0xc8371d, DEEP = 0x8f2410, SLOT = 0x22100a, PAPER = 0xf6efe3
const PERIOD = 7.5, LETTERS = 5

function envelopeTexture() {
  const c = document.createElement("canvas")
  c.width = 256; c.height = 164
  const g = c.getContext("2d")
  g.fillStyle = "#f6efe3"; g.fillRect(0, 0, 256, 164)
  g.strokeStyle = "#cdbda5"; g.lineWidth = 4; g.lineJoin = "round"
  g.beginPath(); g.moveTo(6, 8); g.lineTo(128, 96); g.lineTo(250, 8); g.stroke()
  g.beginPath(); g.moveTo(6, 158); g.lineTo(100, 80); g.moveTo(250, 158); g.lineTo(156, 80); g.stroke()
  g.fillStyle = "#c8371d"; g.fillRect(200, 112, 36, 36) // the stamp
  g.strokeStyle = "#f6efe3"; g.lineWidth = 3; g.setLineDash([4, 4]); g.strokeRect(204, 116, 28, 28)
  const t = new CanvasTexture(c)
  t.colorSpace = SRGBColorSpace
  t.anisotropy = 4
  return t
}

function shadowTexture() {
  const c = document.createElement("canvas")
  c.width = c.height = 128
  const g = c.getContext("2d")
  const grad = g.createRadialGradient(64, 64, 0, 64, 64, 64)
  grad.addColorStop(0, "rgba(0,0,0,0.55)"); grad.addColorStop(1, "rgba(0,0,0,0)")
  g.fillStyle = grad; g.fillRect(0, 0, 128, 128)
  return new CanvasTexture(c)
}

function postBox() {
  const red = new MeshStandardMaterial({ color: RED, roughness: 0.42, metalness: 0.08 })
  const deep = new MeshStandardMaterial({ color: DEEP, roughness: 0.5, metalness: 0.08 })
  const dark = new MeshStandardMaterial({ color: SLOT, roughness: 0.9 })
  const plate = new MeshStandardMaterial({ color: PAPER, roughness: 0.7 })
  const box = new Group()
  const add = (geo, mat, x, y, z) => { const m = new Mesh(geo, mat); m.position.set(x, y, z); box.add(m); return m }
  add(new CylinderGeometry(1.06, 1.14, 0.26, 72), deep, 0, 0.13, 0)                 // plinth
  add(new CylinderGeometry(0.9, 0.9, 2.2, 72), red, 0, 1.36, 0)                     // body
  add(new SphereGeometry(0.9, 72, 36, 0, Math.PI * 2, 0, Math.PI / 2), red, 0, 2.46, 0) // dome
  add(new CylinderGeometry(0.95, 0.95, 0.16, 72), deep, 0, 2.42, 0)                 // crown band
  add(new SphereGeometry(0.13, 24, 16), deep, 0, 3.38, 0)                           // finial
  add(new BoxGeometry(0.98, 0.07, 0.2), red, 0, 2.08, 0.84)                         // slot lip
  const slot = add(new BoxGeometry(0.8, 0.09, 0.2), dark, 0, 1.98, 0.8)             // the slot
  add(new BoxGeometry(0.56, 0.34, 0.05), plate, 0, 1.3, 0.89)                       // collection plate
  add(new BoxGeometry(0.4, 0.03, 0.06), deep, 0, 1.36, 0.915)
  add(new BoxGeometry(0.3, 0.03, 0.06), deep, 0, 1.26, 0.915)
  const shadow = new Mesh(new CircleGeometry(1.7, 48), new MeshBasicMaterial({ map: shadowTexture(), transparent: true, depthWrite: false }))
  shadow.rotation.x = -Math.PI / 2
  shadow.position.y = 0.002
  box.add(shadow)
  return { box, slot }
}

const smooth = (t) => t * t * (3 - 2 * t)

export function mount(container) {
  const canvas = document.createElement("canvas")
  container.prepend(canvas)
  const renderer = new WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: "low-power" })
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2))
  renderer.toneMapping = ACESFilmicToneMapping

  const scene = new Scene()
  const camera = new PerspectiveCamera(28, 1, 0.1, 100)
  camera.position.set(0, 2.2, 10.5)
  camera.lookAt(0, 1.55, 0)
  scene.add(new HemisphereLight(0xfff1e2, 0x2a1810, 1.4))
  const key = new DirectionalLight(0xffffff, 2.4); key.position.set(3.5, 5, 5); scene.add(key)
  const rim = new DirectionalLight(0xff9a80, 1.6); rim.position.set(-5, 3, -3); scene.add(rim)

  const { box, slot } = postBox()
  scene.add(box)

  const envGeo = new BoxGeometry(0.66, 0.42, 0.012)
  const paperSide = new MeshStandardMaterial({ color: PAPER, roughness: 0.8 })
  const face = new MeshStandardMaterial({ map: envelopeTexture(), roughness: 0.75 })
  const letters = Array.from({ length: LETTERS }, (_, i) => {
    const m = new Mesh(envGeo, [paperSide, paperSide, paperSide, paperSide, face, face])
    scene.add(m)
    return { m, phase: i / LETTERS, start: (i * 2.399) % (Math.PI * 2), spin: (i % 2 ? 1 : -1) * (2.2 + i * 0.3) }
  })

  const slotPos = new Vector3(), into = new Quaternion(), q = new Quaternion(), tmp = new Vector3()
  const flat = new Quaternion().setFromAxisAngle(new Vector3(1, 0, 0), -Math.PI / 2) // edge-on into a horizontal slot
  let pointer = 0, sway = 0

  function place(l, t) {
    const s = ((t / PERIOD + l.phase) % 1)
    slot.getWorldPosition(slotPos)
    const e = smooth(s)
    // Spiral in around the box's axis, ending at the slot's angle and height.
    const endAngle = Math.atan2(slotPos.x, slotPos.z)
    const angle = l.start + (endAngle + Math.PI * 2 * 1.25 - l.start) * e
    const r = MathUtils.lerp(2.7, Math.hypot(slotPos.x, slotPos.z) + 0.15, Math.pow(s, 1.35))
    const y = MathUtils.lerp(0.5, slotPos.y, e) + Math.sin(s * Math.PI) * 0.6
    l.m.position.set(Math.sin(angle) * r, y, Math.cos(angle) * r)
    // Tumble on the way, then line up flat with the slot for the last stretch.
    q.setFromAxisAngle(tmp.set(0.3, 1, 0.2).normalize(), s * l.spin * Math.PI)
    into.copy(box.quaternion).multiply(flat)
    l.m.quaternion.slerpQuaternions(q, into, smooth(MathUtils.clamp((s - 0.7) / 0.25, 0, 1)))
    const fade = s < 0.08 ? s / 0.08 : s > 0.94 ? (1 - s) / 0.06 : 1
    l.m.scale.setScalar(Math.max(0.001, fade))
  }

  function resize() {
    const { clientWidth: w, clientHeight: h } = canvas
    if (!w || !h) return
    renderer.setSize(w, h, false)
    camera.aspect = w / h
    camera.updateProjectionMatrix()
  }
  new ResizeObserver(resize).observe(canvas)
  resize()

  const band = container.closest(".band") || container
  band.addEventListener("pointermove", (e) => {
    const r = band.getBoundingClientRect()
    pointer = ((e.clientX - r.left) / r.width - 0.5) * 0.5
  })
  band.addEventListener("pointerleave", () => (pointer = 0))

  let running = false, raf = 0, last = performance.now(), t = 0
  function frame(now) {
    t += Math.min(0.05, (now - last) / 1000)
    last = now
    sway += (pointer - sway) * 0.05
    box.rotation.y = Math.sin(t * 0.3) * 0.28 + sway
    for (const l of letters) place(l, t)
    renderer.render(scene, camera)
    raf = requestAnimationFrame(frame)
  }
  const setRunning = (on) => {
    if (on === running) return
    running = on
    if (on) { last = performance.now(); raf = requestAnimationFrame(frame) } else cancelAnimationFrame(raf)
  }
  let visible = false
  new IntersectionObserver(([e]) => { visible = e.isIntersecting; setRunning(visible && !document.hidden) }).observe(container)
  document.addEventListener("visibilitychange", () => setRunning(visible && !document.hidden))

  container.classList.add("webgl")
}
