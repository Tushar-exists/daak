# Daak brand

**Daak** (डाक) is Hindi and Urdu for *post*: the mail service, the letters it carries. The product is an email
API that delivers straight to the inbox with no relay in between, so the name says exactly what it does. The mark
is the red Indian pillar post box, which every Indian reader recognises and no email brand uses.

Internal names don't change: the binary is still `smtp-iq`, env variables are `SMTPIQ_*`/existing names, SDK
packages are `smtpiq`. Everything a customer sees says Daak.

## Files (`site/brand/`)

| File | Use |
|---|---|
| `daak-mark.svg` | The post box alone. Favicons at large sizes, the hero "O", stickers |
| `daak-icon.svg` | Red rounded square with a white post box. App icon, favicon, avatars, the dashboard |
| `daak-wordmark.svg` | Mark + "daak" in ink, letters outlined (no font needed). Light backgrounds |
| `daak-wordmark-on-dark.svg` | Same with warm white letters. Dark backgrounds, the footer |
| `og.png` | 1200 × 630 social card |

All SVGs open in Canva, Figma and Illustrator as editable vectors. Keep clear space of at least the post box's
width around the wordmark; never stretch, recolour or outline it, and don't put the red mark on red.

## Colour

| Token | Light | Dark | Use |
|---|---|---|---|
| Paper | `#faf7f2` | `#0f0d0b` | Page background |
| Tint | `#f2ede4` | `#15120f` | Alternate sections |
| Card | `#ffffff` | `#1b1714` | Cards, panels |
| Ink | `#17140f` | `#f4efe8` | Headings, text |
| Ink 2 | `#544d45` | `#b5aca1` | Body text |
| Ink 3 | `#6a6258` | `#978e83` | Small text |
| Line | `#e9e2d7` | `#2b2520` | Hairlines |
| **Daak red** | `#c8371d` | `#c8371d` | Primary buttons, the mark. White text on it is 5.2:1 |
| Red text | `#b5301a` | `#ff8a6e` | Serif accent words, links |
| Deep red | `#8f2410` | — | Mark details |
| Gold | `#e0a32a` | — | Sparkles and underlines, small doses only |
| Green | `#2e8b4a` | `#5fd07f` | Delivered, success |
| Band | `#1c1713` | `#1a1512` | Closing band, footer |

One accent: red is for action and the mark. Gold and green appear only in small doses with meaning. No
gradients behind text, no glows, no indigo or purple.

## Type (all OFL, self-hosted in `site/fonts/`)

| Role | Font | Notes |
|---|---|---|
| Display | Lexend 900 | H1 in caps, H2 in sentence case, big numbers. Wordmark is Lexend 800 |
| Accent | Instrument Serif italic | One word per headline, red in the hero |
| Handwriting | Caveat 600 | Short notes beside visuals, tilted chips |
| Body and UI | Geist | Paragraphs, buttons, nav |
| Code | Geist Mono | Code, logs, labels |

## Voice

Plain and specific. Say what happens ("delivered straight to the recipient's mail server"), not what it
"empowers". Numbers only when we measured them, and say where (the 111/s figure is from a 4-core laptop).
Sentence case everywhere except the hero headline. No emoji.

## Motion

Expo-out entrances (`cubic-bezier(.19,1,.22,1)`), 65 ms staggers, mask-rise headlines, doodles drawn in with
`stroke-dashoffset`, and a slow idle 3D post box in the closing band. Everything shows in its final state under
`prefers-reduced-motion`.
