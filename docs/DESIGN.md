# Daak design

How the dashboard (`web/`) and the public site (`site/`) look and behave, and why. Names, logo and colours are in
[BRAND.md](BRAND.md).

## The idea

Daak's difference is that it talks to the recipient's mail server itself. So the interface shows **the actual
conversation**: the server's reply, the time between steps, the limit you are close to. If a screen could belong to
any SaaS product, it isn't finished.

## Rules

1. **Show the real thing.** A server reply, a DNS record, a chart of your days. Not an icon standing in for it.
2. **One container deep.** `.surface` holds a panel, table or strip, and never another `.surface`. Elsewhere, use space and hairlines.
3. **Colour means something.** Ink and neutral by default. Red is trouble, amber needs a look, green went well. The brand red is for the mark and the engraving.
4. **Figures that belong together sit together**, in one strip with shared hairlines.
5. **Say the consequence.** "Daak pauses sending above 5%", not "High bounce rate".
6. **Frequent things don't move.** The command menu and list navigation have no animation.
7. **Plain words, sentence case.** Keep the server's exact words next to the explanation.

Don't use: labels above headings, rows of icon cards, gradient or single-word italic headlines, stat cards,
numbered sections, sparkles, glows, or `transition: all`.

## Dashboard

| Piece | Where | Behaviour |
|---|---|---|
| Delivery chart | `components/delivery-chart.tsx` | Choosing a figure plots it. Pointing at a day, or using the arrow keys, makes every figure read that day. 7 and 30 days compare with the period before; 90 can't, because the API returns 90 days at most. The pause limit is drawn once the data comes near it |
| Attention list | `pages/overview.tsx` | Only what needs someone, worst first. Nothing to do means nothing shown |
| Message trace | `pages/messages.tsx` | Each step with the time since the last. Refusals are explained from their status code (`lib/smtp.ts`, RFC 3463) with the original reply beneath. Up and down arrows move between messages |
| Command menu | `components/command-menu.tsx` | Ctrl or Cmd K: pages, a recipient, or a pasted message ID |
| Tokens | `index.css` | `bad`, `warn`, `good`, `brand`, `chart-bar`, `chart-ink`, `shadow-surface`, `shadow-pop` |

The limits in the chart (5% bounces, 0.1% complaints) mirror `src/health.rs`. Change both together.

**Motion:** `--ease-out-quart` for entrances, `--ease-swap` for things that change in place. Controls 150 ms, drawers
200 to 300 ms, the chart 500 ms once. Everything stops under `prefers-reduced-motion`.

### Preview without the backend

```
cd web
npm run mock      # example API on 127.0.0.1:8090
npm run dev       # in a second terminal
```

`MOCK=empty`, `MOCK=pending`, `MOCK=customer` and `MOCK=signedout` show other accounts.

## Public site

- White page, one type family (Geist), headings at 600. Sections are separated by space, not by coloured bands.
- **The engraving** is the signature. `site/scripts/engrave.py` ray-marches a small model of the post box and cuts it
  into lines that swell with shade. There are two plates, because ink is shadow on white and light on black. They are
  masks, so the page picks the colour.
- One loud moment: the red panel at the end.
- One staged motion: the engraving prints on load. The delivery log also plays once when you reach it.
- Every figure must already be true in the code or measured, with the conditions stated.

After changing the dashboard, retake `site/img/dashboard-light.png` and `-dark.png` at 1440 × 900 with `MOCK=customer`.

## Before shipping a screen

- [ ] Light and dark, at 1440, 768 and 390 wide, with no sideways scroll
- [ ] Loading, empty, error and very long content
- [ ] Keyboard only, with focus always visible
- [ ] Text contrast 4.5:1 or better
- [ ] Reduced motion
