---
version: 2.3
name: Lunarix — Candy Orbit, desktop webview
source: /work/…/design/lunarix-style.md (shared with lunarix-site)
colors:
  bg: "#100C1C"
  bg-2: "#151026"
  surface-1: "#1C1630"
  surface-2: "#251E3D"
  surface-3: "#30284D"
  text: "#F7F4FF"
  muted: "#B8AFD6"
  faint: "#8179A6"
  lime: "#C6FF3D"        # the one primary action per region; active drawer row; focus ring
  lime-ink: "#141021"
  pink: "#FF5FB0"        # fun accent: badges, hero tag, in-game presence
  lilac: "#9D8CFF"       # links, info, progress, code badges
  peach: "#FFB36B"       # gradient stop only
  ok: "#5BE89A"
  err: "#FF6B7F"
  warn: "#FFC94D"
gradients:
  candy: "linear-gradient(120deg, #9D8CFF, #FF5FB0 55%, #FFB36B)"  # hero word, avatar ring, crescent sticker
typography:
  display: Unbounded 600–800 (OFL, bundled woff2)
  ui: Onest 400–700, 15px / 1.45 (OFL, bundled)
  mono: JetBrains Mono (OFL, bundled)
  scale: [44 H1, 28 H2, 20 card title, 15 UI, 14 label, 12 chip]
rounded: { xs: 10, sm: 14, md: 22, lg: 32, pill: 999 }
motion: 160–220ms cubic-bezier(.2,.8,.2,1); drawer spring 420ms; reduced-motion respected
---

# Lunarix Launcher 2.3 — Candy Orbit

Youthful, smooth, rounded game-lobby look shared with the site. Night Arena (navy ground, cyan
accent, Oswald caps) is retired.

- **Navigation:** a lime "Меню" pill top-right opens a glass drawer from the right
  (380px, 12px inset, radius 32, scrim + blur). 52px rows, active row = lime fill. Closes on
  scrim, Esc or item pick; focus trapped inside and returned to the Menu pill.
- **Header:** glass pill with the crescent sticker + `lunarix` wordmark (Unbounded 800
  lowercase), current section chip, status, account chip, Menu.
- **Surfaces:** fill steps + soft shadow, never a border stroke on a rounded surface.
  Inputs 52px, radius 14, lime focus ring. All buttons are pills; primary = lime.
- **Hero:** candy-gradient wordmark, floating candy blobs behind the sticker.
- **Signature:** the chunky rounded crescent sticker (candy gradient + lime star).

Fonts and licences: `ui/assets/fonts/` (`OFL-unbounded.txt`, `OFL-onest.txt`,
`OFL-jetbrains-mono.txt`); `ui/fonts.css` declares the faces; no network font loading.
