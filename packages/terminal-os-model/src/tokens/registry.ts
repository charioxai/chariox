// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell's one token system: every design value the shell reads is a token named here, with its type
// and its default. The CSS defaults (`tokenDeclarations`), the theme-document check and the design-tokens lint
// (scripts/checks/design-tokens.mjs, which reads the `global(`, `service(` and `component(` calls and `layers` below from this source)
// all come from this list. Global tokens default to a value or another token; a service's tokens default to a global token. A theme
// document sets any of them (theme-document.ts). Stacking (the layers) is not a token: it decides what is hidden, so a theme cannot change it.

/** What a token's value is. A theme value is checked against it (theme-document.ts); there are no bounds. */
export type TokenType = "colour" | "length" | "font" | "duration" | "percentage" | "shadow" | "border"

export type Token = {
  /** The custom property without its leading `--`. */
  readonly name: string
  readonly layer: "global" | "service" | "component"
  /** The service a service or component token belongs to: its name in a theme document is the name without the service's prefix. */
  readonly service: ServiceId | null
  readonly type: TokenType
  /** A value of its type, or CSS that reads other tokens (`var(--panel)`, a `color-mix()` of them). */
  readonly default: string
}

/** The services with their own tokens, and the prefix of those tokens' names. */
export const services = { panes: "pane-", "agent-pane": "ap-" } as const
export type ServiceId = keyof typeof services

const global = (name: string, type: TokenType, value: string): Token => ({ name, layer: "global", service: null, type, default: value })
const service = (id: ServiceId, name: string, type: TokenType, value: string): Token => ({ name, layer: "service", service: id, type, default: value })

export const tokens: readonly Token[] = [
  // Colour roles. A built-in theme sets the plain ones; the derived ones follow them unless a theme sets them too.
  global("ink", "colour", "#25211f"),
  global("muted", "colour", "#685f58"),
  global("paper", "colour", "#f8f7ef"),
  global("panel", "colour", "#fffef5"),
  global("desktop", "colour", "#ffffeb"),
  global("line", "colour", "#ccc5bc"),
  global("accent", "colour", "#75513c"),
  global("on-accent", "colour", "#25211f"),
  global("action-fill", "colour", "#25211f"),
  global("action-label", "colour", "#fffef5"),
  global("warning", "colour", "#c2410c"),
  global("surface-selected", "colour", "#eee5dc"),
  global("status-idle", "colour", "#38a970"),
  global("status-unread", "colour", "#438bd3"),
  global("status-waiting", "colour", "#e0872a"),
  global("danger", "colour", "#bf4038"),
  global("call-accept-fill", "colour", "#18834b"),
  global("call-decline-fill", "colour", "#bf4038"),
  global("call-action-label", "colour", "#ffffff"),
  global("danger-fill", "colour", "#bf4038"),
  global("danger-label", "colour", "#ffffff"),
  global("terminal-prompt", "colour", "#c7538d"),
  global("pink", "colour", "var(--accent)"),
  global("pink-strong", "colour", "var(--accent)"),
  global("pink-soft", "colour", "var(--surface-selected)"),
  global("accent-soft", "colour", "var(--surface-selected)"),
  global("surface-hover", "colour", "color-mix(in srgb, var(--ink) 5.5%, transparent)"),
  global("chrome", "colour", "var(--paper)"),
  global("frame-surface", "colour", "var(--panel)"),
  global("window-header-surface", "colour", "var(--panel)"),
  global("room", "colour", "var(--paper)"),
  global("room-panel", "colour", "var(--panel)"),
  global("page", "colour", "var(--paper)"),
  global("text", "colour", "var(--ink)"),
  // Type: the two sizes of UI rule 7 and the UI font.
  global("ui-font", "font", "\"Instrument Sans\", \"Avenir Next\", sans-serif"),
  // The prototype's serif headings (Overview, Shortcuts) and monospace key bindings.
  global("serif-font", "font", "\"Newsreader\", Georgia, serif"),
  global("mono-font", "font", "\"SFMono-Regular\", Consolas, monospace"),
  global("ui-text", "length", "14px"),
  global("ui-text-small", "length", "12px"),
  // Sizes and spacing of the shell's frame.
  global("top-h", "length", "34px"),
  global("system-row-h", "length", "var(--top-h)"),
  global("prompt-h", "length", "76px"),
  global("prompt-overlay-extra", "length", "0px"),
  global("density-row", "length", "30px"),
  global("density-row-compact", "length", "28px"),
  global("density-pad-block", "length", "4px"),
  global("density-pad-inline", "length", "8px"),
  global("density-gap", "length", "8px"),
  global("density-radius", "length", "8px"),
  global("agent-pane-radius", "length", "8px"),
  global("nav-section-height", "length", "28px"),
  global("nav-icon-size", "length", "17px"),
  global("nav-compact-icon-size", "length", "15px"),
  global("room-panel-w", "length", "180px"),
  global("workflow-panel-w", "length", "148px"),
  global("workflow-settings-width", "length", "324px"),
  global("tooltip-offset", "length", "5px"),
  global("tooltip-radius", "length", "5px"),
  global("tooltip-pad-block", "length", "4px"),
  global("tooltip-pad-inline", "length", "7px"),
  global("text-fade-width", "length", "12px"),
  global("overlay-scrollbar-gutter", "length", "12px"),
  global("rule", "border", "1px solid var(--line)"),
  global("window-shadow", "shadow", "0 12px 32px rgba(27, 21, 18, 0.16), 0 2px 6px rgba(27, 21, 18, 0.08)"),
  global("desk-slide-duration", "duration", "260ms"),
  // Panes: their surfaces and the skin-native syntax and terminal hues.
  service("panes", "pane-surface", "colour", "var(--panel)"),
  service("panes", "pane-terminal-surface", "colour", "var(--panel)"),
  service("panes", "pane-active-surface", "colour", "var(--surface-hover)"),
  service("panes", "pane-active-header-surface", "colour", "var(--surface-selected)"),
  service("panes", "pane-focus-border", "colour", "var(--accent)"),
  service("panes", "pane-prompt-surface", "colour", "color-mix(in srgb, var(--panel) 62%, var(--surface-selected))"),
  service("panes", "pane-active-shadow-deep", "percentage", "32%"),
  service("panes", "pane-active-shadow-side", "percentage", "18%"),
  service("panes", "pane-active-shadow-lift", "percentage", "82%"),
  service("panes", "pane-active-shadow-edge", "percentage", "28%"),
  service("panes", "pane-keyword", "colour", "#75513c"),
  service("panes", "pane-string", "colour", "#306d4c"),
  service("panes", "pane-number", "colour", "#9a456e"),
  service("panes", "pane-type", "colour", "#386592"),
  service("panes", "pane-comment", "colour", "#68615a"),
  service("panes", "pane-ansi-black", "colour", "var(--pane-comment)"),
  service("panes", "pane-ansi-red", "colour", "#a64039"),
  service("panes", "pane-ansi-green", "colour", "var(--pane-string)"),
  service("panes", "pane-ansi-yellow", "colour", "#7b5d2e"),
  service("panes", "pane-ansi-blue", "colour", "#386592"),
  service("panes", "pane-ansi-magenta", "colour", "#9a456e"),
  service("panes", "pane-ansi-cyan", "colour", "#316b6c"),
  service("panes", "pane-ansi-white", "colour", "var(--ink)"),
  service("panes", "pane-link", "colour", "var(--pane-ansi-blue)"),
  service("panes", "pane-added", "colour", "var(--pane-ansi-green)"),
  service("panes", "pane-removed", "colour", "var(--pane-ansi-red)"),
  // The agent pane keeps its own type scale (UI rule 7's approved exception) and rhythm.
  service("agent-pane", "ap-text", "length", "15px"),
  service("agent-pane", "ap-small", "length", "13px"),
  service("agent-pane", "ap-meta", "length", "12px"),
  service("agent-pane", "ap-code-size", "length", "var(--ap-meta)"),
  service("agent-pane", "ap-chrome", "length", "11px"),
  service("agent-pane", "ap-chrome-small", "length", "9px"),
  service("agent-pane", "ap-kind", "length", "10px"),
  service("agent-pane", "ap-gap", "length", "12px"),
  service("agent-pane", "ap-gap-small", "length", "4px"),
  service("agent-pane", "ap-icon", "length", "12px"),
  service("agent-pane", "ap-shimmer-duration", "duration", "4s"),
]

/** The stacking layers, lowest first: fixed, not themeable (they decide what covers what). */
export const layers = { "z-raised": 1, "z-overlay": 5, "z-sidebar": 10, "z-dropdown": 20, "z-modal": 50, "z-toast": 100 } as const

export const phoneTypeScale = {
  text: "16px",
  small: "14px",
  caption: "12px",
  prompt: "17px",
  title: "20px",
  titleLarge: "24px",
  lineHeight: "1.5",
  target: "44px",
} as const

/** Media query matching the compact phone breakpoint shared by CSS sheets and landscape crop selection. */
export const phoneMediaQuery = "(max-width: 700px)"

/** Fixed non-themeable structural constants: base geometry/motion units, the phone touch target, monospace stack, interactive cursors, and background grid opacity. */
export const structure = {
  "px": "1px",
  // Laid over whatever a control already shows while it is held down.
  "press-shade": "color-mix(in srgb, currentColor 14%, transparent)",
  // The same shade over a field, whose background may hold the arrow of a select.
  "press-shade-inset": "inset 0 0 0 100vmax var(--press-shade)",
  // A phone control is at least 44 CSS px; rem is 14 px here (html font), so this is not a rem.
  "touch-target": "44px",
  "ms": "1ms",
  // The scales: lengths, corners, line widths and times the shell uses again and again. The number is the value.
  "size-1": "1px", "size-2": "2px", "size-3": "3px", "size-4": "4px", "size-5": "5px", "size-6": "6px", "size-7": "7px", "size-8": "8px", "size-9": "9px", "size-10": "10px", "size-12": "12px", "size-13": "13px", "size-14": "14px", "size-16": "16px", "size-18": "18px", "size-20": "20px", "size-22": "22px", "size-24": "24px", "size-26": "26px", "size-28": "28px", "size-30": "30px", "size-32": "32px", "size-48": "48px", "size-200": "200px",
  "radius-4": "4px", "radius-5": "5px", "radius-6": "6px", "radius-7": "7px", "radius-8": "8px", "radius-10": "10px", "radius-12": "12px", "radius-999": "999px",
  "line-1": "1px", "line-2": "2px",
  "motion-0": "0s", "motion-100": "100ms", "motion-120": "120ms", "motion-140": "140ms", "motion-160": "160ms", "motion-200": "200ms", "motion-260": "260ms",
  "caller-scale": "2",
  "font-mono": "\"SFMono-Regular\", \"JetBrains Mono\", ui-monospace, monospace",
  "phone-dock-height": "4rem",
  "cursor-default": "default",
  "cursor-pointer": "pointer",
  "cursor-progress": "progress",
  "fullscreen-backdrop": "#000",
  "update-code-font": "ui-monospace, SFMono-Regular, Menlo, monospace",
  "talk-notice-shadow": "0 8px 24px rgba(0, 0, 0, 0.35)",
  "talk-notice-line": "rgba(255, 255, 255, 0.18)",
  "talk-notice-panel": "#1b1d22",
  "talk-notice-ink": "#f5f5f7",
  "cursor-grab": "grab",
  "cursor-grabbing": "grabbing",
  "cursor-col-resize": "col-resize",
  "cursor-row-resize": "row-resize",
  "cursor-ns-resize": "ns-resize",
  "grid-main": "16%",
  "grid-cross": "12%",
  // Opal Glass material system defaults & registered custom-property slots (re-evaluated on .terminal-os[data-look]).
  "glass-frame-curve": "16px",
  "glass-pane-curve": "12px",
  "glass-frost": "blur(12px)",
  "glass-shine": "light-dark(#ffffffde, #ffffff35)",
  "glass-sheet-shade": "light-dark(#00000047, #0000008f)",
  "glass-lift-shadow-base": "#12092966",
  "glass-card-shadow-base": "#10101e12",
  "glass-tile-shadow-base": "#16112944",
  "glass-lift-non-opal-deep": "#0d081544",
  "glass-lift-non-opal-soft": "#0d08151a",
  "glass-wall-dark-top": "#08081740",
  "glass-wall-dark-mid": "#08081799",
  "glass-wall-dark-glow": "#08081788",
  "glass-caption-base": "light-dark(#fffffc, #070914)",
  "glass-cool-base": "#1cdaee",
  "glass-warm-base": "#ff70ac",
  "glass-sky-base": "#6481ff",
  "glass-sun-base": "#ffb043",
  "tile-caption-shadow": "0 1px 5px #0505121a",
  "icon-dark-outline": "drop-shadow(0 0 1px #fffd) drop-shadow(0 0 4px #fffb)",
  "frame-curve": "initial",
  "pane-curve": "initial",
  "button-curve": "initial",
  "cut": "initial",
  "opal-tile-corner": "initial",
  "tile-cut": "initial",
  "tile-radius": "initial",
  "sheet-shade": "var(--glass-sheet-shade)",
  "mist": "initial",
  "card-glass": "initial",
  "body-glass": "initial",
  "glass-secondary": "initial",
  "glass-danger": "initial",
  "glass": "initial",
  "lens": "initial",
  "edge": "initial",
  "panel-edge": "initial",
  "shine": "initial",
  "lift": "initial",
  "cool": "initial",
  "warm": "initial",
  "sky": "initial",
  "sun": "initial",
  "wall": "initial",
  "landscape": "initial",
  "frost": "initial",
  "caption-wash": "initial",
  "tint": "initial",
  "sheet": "initial",
  "highlight": "initial",
  "finish": "initial",
  "tone": "initial",
  "tile-face": "initial",
  "tile-ink": "initial",
  "tile-depth": "initial",
  "desktop-tile-gap": "initial",
  "glass-edge-ring": "initial",
  "glass-edge-bottom": "initial",
  "glass-shine-top": "initial",
  "glass-menu-shadow": "initial",
  "glass-card-shadow": "initial",
  "glass-accent-bar": "initial",
  // Runtime-measured / per-instance custom-property slots (set via style.setProperty or contextual rules; omitted from static declarations).
  "phone-sheet-height": "initial",
  "phone-sheet-top": "initial",
  "phone-sheet-level": "initial",
  "files-list-share": "initial",
  "call-banners-top": "initial",
  "call-dock-h": "initial",
  "ui-text-user": "initial",
  "ui-text-small-user": "initial",
  "band-toolbar-bg": "initial",
  "center-value-gap": "initial",
  "landscape-frosted": "initial",
  "move-duration": "initial",
  "page-soft": "initial",
  "panel-compact": "initial",
  "prompt-desk-place": "initial",
  "scroll-rail-h": "initial",
  "scroll-thumb-h": "initial",
  "scroll-thumb-y": "initial",
  "sheet-way": "initial",
  "surface-raised": "initial",
  "wall-frosted": "initial",
  "wash": "initial",
} as const

const byName = new Map(tokens.map(token => [token.name, token]))
export const tokenByName = (name: string): Token | undefined => byName.get(name)

let cachedTokenDeclarations: string | undefined
let cachedLayerDeclarations: string | undefined
let cachedStructureDeclarations: string | undefined

/** The CSS declarations of every token's default, for the shell root's rule. */
export function tokenDeclarations(): string {
  return (cachedTokenDeclarations ??= tokens.map(token => `--${token.name}: ${token.default};`).join(" "))
}

/** The CSS declarations of the stacking layers, for the page root. */
export function layerDeclarations(): string {
  return (cachedLayerDeclarations ??= Object.entries(layers).map(([name, value]) => `--${name}: ${value};`).join(" "))
}

/** The CSS declarations of the fixed non-themeable structural constants, for the page root. */
export function structureDeclarations(): string {
  return (cachedStructureDeclarations ??= Object.entries(structure).filter(([, value]) => value !== "initial").map(([name, value]) => `--${name}: ${value};`).join(" "))
}
