# Lunarix — Night Arena

Port of the existing `launcher-redesign` direction (PR #2), not a new visual identity.
The launcher is a repeat-use desktop app: navigation, installation, launch, mods,
configuration and community are the working surfaces.

## Structure

- Persistent left navigation and account block; scroll at smaller window heights.
- Home: current account/version, Lunarix hero, primary launch/install/update action,
  persistent progress and status.
- Download: Minecraft folder, equal LabyMod/Fabric installers, persistent progress.
  This installs a standalone JAR; the Home button keeps the full game install flow.
- Existing profile, mods, configs, resource packs, friends, chat and settings remain.

## Tokens (main.py)

Graphite grounds `#0a0c11`, rail `#0e1117`, cards `#12151c`, input recess
`#0c0f14`, raised controls `#1a1e28`, hover `#232936`.
One action accent `#3dd6ff`, hover `#22c3f0`, selected tint `#0f2330`,
ink on accent `#04131a`. Text `#ecf0f6`, muted `#9aa3b5`, faint `#6b7385`.
Error/destructive and success retain semantic colors.

Surface fills separate rounded panels; input outlines show editable fields.
Cards use 16–18 px radii, buttons 10–12 px; spacing uses 4 px steps,
with 16–20 px internal padding. Body is Segoe UI, code/paths Consolas.
Bundled OFL Lunarix Display (Oswald derivative) carries headings at 28 px,
the home wordmark at 76 px. System bold is the display fallback.

## References and retained identity

The approved earlier Lunarix Night Arena implementation is the visual reference:
condensed game-display headings, a calm graphite working surface, cyan primary
actions, a fixed navigation rail, and the original crescent artwork/brand.
All binary fonts and icon colors are carried from that branch, with a matching
download arrow. No new external assets or network dependency are introduced.

## Validation

Headless screenshots at 1140×670 and the minimum 1000×620, with real CustomTkinter
widgets and fixture data, use Python 3.11/Tk 8 and Noto Sans as a Linux substitute
for Segoe UI. Windows system font metrics, DWM titlebar and the packaged exe still
need a native Windows check.
