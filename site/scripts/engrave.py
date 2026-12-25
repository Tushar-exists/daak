"""Cuts the Daak post box as a line engraving, the way a postage stamp is cut.

A small 3D model is ray-marched for light and shape; horizontal cuts follow its surface and swell where it is
dark, with a second, crossing set in the deepest shade. Writes postbox-engraving.svg and its -on-dark twin:
one colour each, so pages use them as a mask and choose the ink. Needs numpy, contourpy and pillow:  python scripts/engrave.py
"""
import sys
from pathlib import Path
import numpy as np
from contourpy import contour_generator
from PIL import Image, ImageDraw, ImageFilter, ImageFont

W, H = 720, 944
SCALE = 209.6                      # pixels per model unit
PITCH = 0.0335                     # distance between cuts
LIGHT = np.array([-0.62, 0.62, 0.55]); LIGHT /= np.linalg.norm(LIGHT)
TILT = np.radians(13)              # looking slightly down
FWD = np.array([0, -np.sin(TILT), -np.cos(TILT)]); UP = np.array([0, np.cos(TILT), -np.sin(TILT)])

LETTER, LEAN = [0.02, 2.2, 1.06], -0.62   # the envelope on its way in
BODY, DEEP, SLOT, PLATE, PAPER, GROUND = 1, 2, 3, 4, 5, 6

def cyl(p, r, y0, y1, e=0.015):
    d = np.stack([np.hypot(p[..., 0], p[..., 2]) - r + e, np.abs(p[..., 1] - (y0 + y1) / 2) - (y1 - y0) / 2 + e], -1)
    return np.minimum(d.max(-1), 0) + np.linalg.norm(np.maximum(d, 0), axis=-1) - e
def box(p, c, h, e=0.01):
    d = np.abs(p - np.array(c)) - np.array(h) + e
    return np.minimum(d.max(-1), 0) + np.linalg.norm(np.maximum(d, 0), axis=-1) - e
def rot_x(p, c, a):
    q = p - np.array(c); s, k = np.sin(a), np.cos(a)
    return np.stack([q[..., 0], k * q[..., 1] - s * q[..., 2], s * q[..., 1] + k * q[..., 2]], -1)

def scene(p):
    dome = p - np.array([0, 2.94, 0])
    k = np.array([1 / 0.9, 1 / 0.5, 1 / 0.9])
    q = dome * k
    dome = np.maximum((np.linalg.norm(q, axis=-1) - 1) * 0.5, -(p[..., 1] - 2.94))
    parts = [
        (cyl(p, 0.86, 0.2, 2.8), BODY), (dome, BODY),
        (cyl(p, 1.04, 0.0, 0.14), DEEP), (cyl(p, 0.96, 0.14, 0.26), DEEP),
        (cyl(p, 1.0, 2.74, 2.86), DEEP), (cyl(p, 0.94, 2.86, 2.97), BODY), (cyl(p, 0.89, 2.55, 2.6), BODY),
        (cyl(p, 0.17, 3.36, 3.48), DEEP), (np.linalg.norm(p - np.array([0, 3.53, 0]), axis=-1) - 0.11, DEEP),
        (box(p, [0, 2.385, 0.8], [0.5, 0.04, 0.2]), DEEP), (box(p, [0, 2.26, 0.74], [0.43, 0.075, 0.15]), SLOT),
        (box(rot_x(p, LETTER, LEAN), [0, 0, 0], [0.36, 0.014, 0.36], 0.004), PAPER),
    ]
    d = np.stack([x for x, _ in parts], -1); i = d.argmin(-1)
    d0 = np.take_along_axis(d, i[..., None], -1)[..., 0]; m = np.array([m for _, m in parts])[i]
    g = p[..., 1]
    return np.where(g < d0, g, d0), np.where(g < d0, GROUND, m)

def march(o, d, steps, far, t0=0.0):
    """Walk each ray to the surface. Finished rays drop out, so the cost falls as it goes."""
    t = np.full(len(o), t0, o.dtype); near = np.ones(len(o), o.dtype); live = np.arange(len(o))
    for _ in range(steps):
        if not len(live): break
        s = scene(o[live] + (d if d.ndim == 1 else d[live]) * t[live, None])[0]
        near[live] = np.minimum(near[live], 9 * s / np.maximum(t[live] - t0, 0.06))
        t[live] += np.clip(s, 0.002, 0.8)
        live = live[(s > 0.0015) & (t[live] < far)]
    return t, np.clip(near, 0, 1)

def plaque():
    """The word on the box, as a flat picture wrapped round the cylinder."""
    im = Image.new("L", (640, 360), 0); g = ImageDraw.Draw(im)
    f = ImageFont.truetype(sys.argv[1] if len(sys.argv) > 1 else "C:/Windows/Fonts/Nirmala.ttc", 250, index=1)
    g.text((320, 178), "डाक", font=f, fill=255, anchor="mm")
    return np.asarray(im, float) / 255, np.asarray(im.filter(ImageFilter.MaxFilter(21)), float) / 255

def main():
    xs = (np.arange(W) - W * 0.5) / SCALE; ys = (H * 0.5 - np.arange(H)) / SCALE
    X, Y = np.meshgrid(xs, ys)
    o = (np.array([0, 1.68, 0]) + X[..., None] * np.array([1.0, 0, 0]) + Y[..., None] * UP - FWD * 8).reshape(-1, 3).astype(np.float32)
    t, _ = march(o, FWD.astype(np.float32), 80, 13, 5.2); p = o + FWD * t[:, None]
    s, mat = scene(p); sky = (t > 12.9) | (s > 0.05)
    e = 0.004; n = np.stack([scene(p + e * v)[0] - scene(p - e * v)[0] for v in np.eye(3)], -1)
    n /= np.linalg.norm(n, axis=-1, keepdims=True) + 1e-9
    _, lit = march((p + n * 0.02).astype(np.float32), LIGHT.astype(np.float32), 30, 4.5)
    ao = np.clip(np.minimum(scene(p + n * 0.09)[0] / 0.09, scene(p + n * 0.22)[0] / 0.22), 0, 1)
    diff = np.clip(n @ LIGHT, 0, 1) * lit
    half = LIGHT - FWD; half /= np.linalg.norm(half)
    spec = np.clip(n @ half, 0, 1) ** 26 * lit
    bounce = np.clip(n @ np.array([0.95, 0.1, 0.3]), 0, 1) * 0.2      # light off the wall, so the dark edge still turns
    tone = {BODY: 0.1, DEEP: 0.02, PLATE: 0.6, PAPER: 0.66}
    base = np.select([mat == k for k in tone], list(tone.values()), 0.0)
    light = base + 0.78 * diff + 0.55 * spec + bounce + 0.06
    light = np.clip(light, 0, 1) * (0.5 + 0.5 * ao)
    # Even out the light a little inside each part, so cuts swell smoothly.
    L = light.reshape(H, W); M = mat.reshape(H, W); acc = L.copy(); cnt = np.ones_like(L)
    for ax in (0, 1):
        for k in (-3, -2, -1, 1, 2, 3):
            same = np.roll(M, k, ax) == M; acc += np.where(same, np.roll(L, k, ax), 0); cnt += same
    light = (acc / cnt).ravel()

    # The word, wrapped on the front of the body.
    ang = np.arctan2(p[:, 0], p[:, 2]); (pl, halo) = plaque()
    u = ((ang / 0.62 + 1) / 2 * 639); v = ((1.82 - p[:, 1]) / 0.62 * 359)
    on = (mat == BODY) & (u >= 0) & (u <= 639) & (v >= 0) & (v <= 359) & (np.abs(np.hypot(p[:, 0], p[:, 2]) - 0.86) < 0.03)
    word = np.zeros(len(p)); word[on] = pl[v[on].astype(int), u[on].astype(int)]
    clear = np.zeros(len(p), bool); clear[on] = halo[v[on].astype(int), u[on].astype(int)] > 0.5
    frame = (mat == BODY) & (np.hypot(p[:, 0], p[:, 2]) < 0.87) & (np.abs(ang) < 0.56) & (p[:, 1] < 1.08) & (p[:, 1] > 0.42)
    door = np.minimum(0.56 - np.abs(ang), np.minimum(1.08 - p[:, 1], p[:, 1] - 0.42) / 0.86)
    doorline = np.where(frame | (np.abs(door) < 0.03), 1 - np.abs(door) / 0.011, -1) * (mat == BODY)

    ground = mat == GROUND
    # On the envelope: a stamp, its perforated edge and three lines of address.
    q = rot_x(p, LETTER, LEAN); qx, qz = q[:, 0], q[:, 2]
    top = (mat == PAPER) & (q[:, 1] > 0.008)
    inset = lambda cx, cz, hx, hz: np.minimum(hx - np.abs(qx - cx), hz - np.abs(qz - cz))
    marks = np.maximum.reduce([inset(0.23, 0.04, 0.075, 0.08)] + [inset(-0.12 - k / 2, z, 0.16 - k / 2, 0.011) for k, z in ((0, 0.1), (0, 0.17), (0.08, 0.24))])
    # Cuts follow height on upright surfaces, depth on flat ones.
    flat = (n[:, 1] > 0.93) & (mat != PAPER)
    F = np.where(flat | ground, p[:, 2] * np.sin(TILT) * 1.0 + 0.01, p[:, 1]) / PITCH
    dome = (mat == BODY) & (p[:, 1] > 2.97)
    F = np.where(dome, 0.72 * np.arctan2((p[:, 1] - 2.94) / 0.5, np.hypot(p[:, 0], p[:, 2]) / 0.9) / PITCH, F)
    F = np.where(mat == PAPER, (p[:, 0] * 0.9 + p[:, 2]) / (PITCH * 1.5), F)
    swell = np.clip(1.02 - light * 1.12, 0, 0.9)
    fall = np.exp(-((p[:, 0] - 0.55) ** 2 / 0.62 + p[:, 2] ** 2 / 0.9))  # the cast shadow fades out
    swell = np.where(ground, np.clip((1 - lit) * 0.95 * fall * 1.5, 0, 0.78), swell)
    cut = swell / 2 - np.abs(F - np.floor(F) - 0.5)
    G = (p[:, 1] * 0.75 + ang * 0.86) / (PITCH * 1.15)                   # crossing set, deep shade only
    cross = np.clip((0.27 - light) * 2.1, 0, 0.5) / 2 - np.abs(G - np.floor(G) - 0.5)
    cross = np.where((mat == BODY) | (mat == DEEP), cross, -1)
    field = np.maximum(np.where(swell > 0.03, cut, -0.1), np.where(cross > -0.5, cross, -0.1))
    field = np.where(mat == SLOT, 0.4, field)
    field = np.maximum(field, np.where(doorline > -1, doorline * 0.25, -0.1))
    field = np.where(clear, np.minimum(field, -0.05), field)
    field = np.where(word > 0.02, np.maximum(0.45 - np.abs(word - 1) * 0.9, np.minimum(field, -0.02)), field)
    field = np.where(mat == PAPER, np.where(top, np.clip(marks * 25, -0.1, 0.3), np.minimum(field, 0.1)), field)
    field = np.where(sky, -0.1, field); t = np.where(sky, 20, t); mat = np.where(sky, GROUND, mat)
    field = field.reshape(H, W); m = mat.reshape(H, W)

    # Outlines wherever one part passes in front of another.
    depth = t.reshape(H, W); edge = np.zeros((H, W), bool); sky2 = sky.reshape(H, W)
    for ax in (0, 1):
        j = (np.abs(np.diff(depth, axis=ax)) > 0.07) | ((np.diff(m, axis=ax) != 0))
        a, b = (slice(None),) * ax + (slice(None, -1),), (slice(None),) * ax + (slice(1, None),)
        j &= ~((sky2[a] ^ sky2[b]) & (m[a] == m[b]))                     # no horizon line
        edge |= np.pad(j, [(0, 1), (0, 0)] if ax == 0 else [(0, 0), (0, 1)])
    d = Image.fromarray((edge * 255).astype("uint8")); blur = np.asarray(d.resize((W, H)), float) / 255
    for _ in range(2):
        blur = (blur + np.roll(blur, 1, 0) + np.roll(blur, -1, 0) + np.roll(blur, 1, 1) + np.roll(blur, -1, 1)) / 3
    field = np.maximum(field, np.clip(blur, 0, 1.2) * 0.5 - 0.24)
    write("postbox-engraving.svg", field)
    # On a dark ground the ink is the light: cuts swell where it is bright, and lines drawn above become gaps.
    glow = np.clip(0.24 + light * 0.74, 0.26, 0.94) / 2 - np.abs(F - np.floor(F) - 0.5)
    glow = np.where(mat == PAPER, np.where(top, np.clip(0.2 - marks * 25, -0.3, 0.3), 0.1), glow)
    glow = np.where(doorline > 0, np.minimum(glow, -doorline * 0.25), glow)
    glow = np.where(clear, 0.2, glow); glow = np.where(word > 0.02, 0.45 - word * 0.9, glow)
    glow = np.where((mat == SLOT) | (mat == GROUND), -0.1, glow).reshape(H, W)
    inner = edge & (ndmax(m == GROUND) == 0)
    write("postbox-engraving-on-dark.svg", np.where(inner, -0.1, glow))

def ndmax(a):
    """True within two pixels of a true one."""
    return np.asarray(Image.fromarray((a * 255).astype("uint8")).filter(ImageFilter.MaxFilter(5))) > 0

def write(name, field):
    """Trace the edge of the ink and save it as one path, without the points that don't bend a line."""
    field[[0, -1]] = -0.1; field[:, [0, -1]] = -0.1
    out = []
    for line in contour_generator(z=field).lines(0):
        if len(line) < 5: continue
        if abs(np.dot(line[:-1, 0], line[1:, 1]) - np.dot(line[1:, 0], line[:-1, 1])) < 6: continue
        keep = [0]
        for i in range(1, len(line) - 1):
            a, b, c = line[keep[-1]], line[i], line[i + 1]
            dev = abs((c[0] - a[0]) * (a[1] - b[1]) - (a[0] - b[0]) * (c[1] - a[1])) / (np.hypot(*(c - a)) + 1e-9)
            if dev > 0.13 or np.hypot(*(b - a)) > 22: keep.append(i)
        pts = np.round(line[keep] * 10).astype(int)
        pts = pts[np.r_[True, np.diff(pts, axis=0).any(1)]]
        if len(pts) < 3: continue                                       # an empty segment would end the whole path
        out.append(f"M{pts[0][0]} {pts[0][1]}l" + " ".join(f"{a} {b}" for a, b in np.diff(pts, axis=0)) + "z")
    svg = f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W * 10} {H * 10}"><path fill="#c8371d" fill-rule="evenodd" d="{"".join(out)}"/></svg>\n'
    root = Path(__file__).resolve().parent.parent
    for dest in (root / "brand", root.parent / "web" / "src" / "assets"):   # the site and the dashboard's sign-in page
        dest.mkdir(exist_ok=True); (dest / name).write_text(svg.replace(" -", "-"), encoding="utf-8")
    print(name, round(len(svg) / 1024), "KB", len(out), "cuts")

main()
