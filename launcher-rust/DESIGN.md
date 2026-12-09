---
version: alpha
name: Lunarix — Night Arena, desktop webview
colors:
  background: "#0a0c11"
  sidebar: "#0e1117"
  panel: "#12151c"
  input: "#0c0f14"
  raised: "#1a1e28"
  hover: "#232936"
  primary: "#3dd6ff"
  primary-hover: "#22c3f0"
  primary-text: "#6fe3ff"
  selected: "#0f2330"
  on-primary: "#04131a"
  text: "#ecf0f6"
  muted: "#9aa3b5"
  faint: "#6b7385"
  success: "#6cdda3"
  error: "#ff8b96"
  warning: "#edca7d"
typography:
  display: { fontFamily: Lunarix Display, fontSize: 76px, fontWeight: 600, lineHeight: 1.05 }
  title: { fontFamily: Lunarix Display, fontSize: 32px, fontWeight: 600, lineHeight: 1.2 }
  heading: { fontFamily: Segoe UI, fontSize: 18px, fontWeight: 600, lineHeight: 1.35 }
  body: { fontFamily: Segoe UI, fontSize: 14px, lineHeight: 1.5 }
  label: { fontFamily: Segoe UI, fontSize: 12px, lineHeight: 1.5 }
  code: { fontFamily: Consolas, fontSize: 11px, lineHeight: 1.7 }
rounded:
  input: 8px
  control: 10px
  panel: 16px
  hero: 18px
spacing:
  unit: 4px
  control-gap: 8px
  section-gap: 20px
  panel-padding: 24px
  workspace-padding: 32px
voice:
  tone: calm, direct, Ukrainian, game-focused
  person: informal singular
  formality: casual
messaging:
  product-name: Lunarix Launcher
licensing:
  assets-path: ui/assets
  logo: Exact repository assets/icon.png, retained without recoloring or redrawing.
  fonts: Exact bundled LunarixDisplay-Regular.ttf (Oswald derivative); SIL OFL 1.1, bundled OFL-Oswald.txt and README.txt.
---

## Overview

This is a port of the approved Python Night Arena interface, not a new visual
identity. Its job is repeated operation: authenticate, confirm subscription,
install/update, launch, inspect progress. Mood: focused, familiar and quietly
energetic. Graphite chrome recedes; the existing crescent and condensed Lunarix
wordmark carry the brand. All assets are local; no CDN, external font or image.

## Structure

1. **Головна:** orient with installed version and access; install/update/launch
   is the sole primary action. Persistent operation progress follows. A native
   disclosure contains the readable, bounded, redacted runtime log.
2. **Налаштування:** game/files → Java/performance → window → explicit save.
   All eight Settings fields are present. Unsaved changes block install/launch.
3. **Акаунт:** one form with login/signup/recovery modes; after login, identity
   and subscription replace the form. Refresh confirms session plus entitlement.

The rail and navigation remain usable while commands are pending and while the
game is running. Settings, auth and other commands are locked; only installation
exposes cancellation. Launch remains pending until the game process exits.
An explicit “Перевірити й оновити” action remains available for installed clients,
so a user can refresh an existing installation using the backend's latest release.
It uses the same fresh subscription gate as the primary install/update action.
An installed client's primary action always remains launch: the manifest's
`client_version` is stale metadata, not a release tag, so it is never compared.

## Colors

Exact graphite and cyan values come from root `DESIGN.md` and Python
`_apply_lunarix_theme` at main `871070e` (2026-12-09). Pale cyan identifies
selection and links; solid cyan is reserved for the primary action. State-only
warning/error colors are semantic additions, not a second brand palette.
Faint text is limited to nonessential footers; all operating labels use muted
or full-contrast text. Inputs are recessed fills with a square bottom hairline,
not outlined rounded boxes.

## Typography

The actual 600-weight Lunarix Display binary renders the brand and page titles;
no substitute download. Body uses the Windows-native Segoe UI stack (system-ui
on other platforms). Paths and logs use Consolas/Cascadia Code/monospace.
Operational numbers are tabular. The home wordmark steps to 68/64px at the
minimum width/height instead of compressing controls.

## Layout

Default host window: **1180 × 760**; host minimum: **960 × 620**. A 216px fixed rail
becomes 192px at compact widths; the remaining workspace scrolls independently.
At short heights content stays accessible by scrolling, not clipping or shrinking
input targets. Twelve and fourteen pixel UI text, a 4px spacing rhythm, 20px
section gaps and 24px panel padding maintain the original app's density.
Web content intentionally does not duplicate the native titlebar/window buttons.

## Elevation and Depth

Four graphite levels separate canvas, rail, panel and controls. Rounded panels
have no perimeter stroke. Only the home artwork has a quiet cyan ambient field;
it groups the real brand artwork, never sits behind operational form text.

## Components

- Shared buttons: neutral, primary, quiet, text; explicit disabled and focus states.
- Native form semantics, visible labels, required/numeric constraints, autocomplete.
- Native details/summary for logs, progress element, live status and dismissible alert.
- All user/server text uses textContent; error messages use curated Ukrainian copy.
- Tauri core invoke and event listen only; absent bridge shows a disabled app state.
- No password, session, entitlement or token is stored in browser storage.
- No live authentication/network action was used in browser validation.

## References

- **Primary: approved Lunarix Python Night Arena.** Identity, exact colors,
  76px condensed wordmark, graphite surface ladder, 16–18px panel radii,
  10–12px control radii. Preserved original crescent binary and font.
- **Modern app baseline (Linear/Notion primitives).** Borrowed only operating
  patterns: fixed orientation rail, fill-separated surfaces, 4px spacing,
  2px keyboard focus ring, 150–180ms state transitions, reduced-motion support.
- Considered directions: cinematic oversized hero; dense technical console;
  faithful Night Arena working surface. Chose the last; deliberate deviation
  from generic dashboards is the existing Lunarix crescent/display lockup,
  with auth/access gating next to the action rather than unrelated metric cards.

## Validation

Offline Playwright harness is kept outside the shipped UI; it injects the fixture
Tauri bridge before app execution. Proof includes 1180×760 and 960×620 captures
of home, auth, account, settings, installing and running states, plus exact
command payload checks and pending-operation interaction tests.
Two review passes reduced the short-window hero so the primary action fits at
960×620, moved alerts out of document flow without covering working controls,
improved spacing between Java and memory settings, and restored keyboard focus
after auth view changes. Signup handles both confirmation-required and immediate
session responses. Logout clears the local account view even if remote revocation
reports a network error, matching the backend's local-first contract.
After login, immediate signup and refresh, Settings is re-read in parallel with
the subscription RPC; the authenticated nickname is synchronized immediately.
A final Settings read after the startup batch prevents restore/get-settings races.
Duplicate-email errors use the required exact “акаунт уже існує” copy.
An active `lifetime` plan displays “Назавжди”, remaining days “∞”, and no false
zero-day expiration. The Java auto-path hint documents portable Java 21 on Windows.
Native Windows WebView2 font metrics, OS titlebar and packaged Tauri behavior
still require the integrator's native smoke check.
