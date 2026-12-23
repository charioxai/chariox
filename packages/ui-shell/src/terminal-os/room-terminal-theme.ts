// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ITheme } from "@xterm/xterm"

const HEX6 = /^#([0-9a-f]{6})$/i

function channels(color: string): readonly [number, number, number] | null {
  const match = HEX6.exec(color.trim())
  if (!match) return null
  const hex = match[1]!
  return [parseInt(hex.slice(0, 2), 16), parseInt(hex.slice(2, 4), 16), parseInt(hex.slice(4, 6), 16)]
}

function linearChannel(value: number): number {
  const c = value / 255
  return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
}

function luminance(r: number, g: number, b: number): number {
  return 0.2126 * linearChannel(r) + 0.7152 * linearChannel(g) + 0.0722 * linearChannel(b)
}

function contrastRatio(lumA: number, lumB: number): number {
  const light = lumA >= lumB ? lumA : lumB
  const dark = lumA >= lumB ? lumB : lumA
  return (light + 0.05) / (dark + 0.05)
}

function byteHex(value: number): string {
  const n = Math.round(value)
  return (n < 16 ? "0" : "") + n.toString(16)
}

/** Text must read at 4.5:1, the WCAG minimum for body text. */
const readableContrast = 4.5

/** A skin's accent drawn as terminal text: pulled toward the skin's ink, a step at a time, until it reads on the screen. Colours the skin already makes readable are returned as they are. */
export function readable(color: string, surface: string, ink: string): string {
  const from = channels(color), on = channels(surface), toward = channels(ink)
  if (!from || !on || !toward) return color
  const onLum = luminance(on[0], on[1], on[2])
  const [r0, g0, b0] = from
  const dr = toward[0] - r0, dg = toward[1] - g0, db = toward[2] - b0
  for (let step = 0; step <= 20; step++) {
    const t = step / 20
    const r = r0 + dr * t
    const g = g0 + dg * t
    const b = b0 + db * t
    if (contrastRatio(luminance(r, g, b), onLum) >= readableContrast) {
      return step === 0 ? color : `#${byteHex(r)}${byteHex(g)}${byteHex(b)}`
    }
  }
  return ink
}

// The screen takes its colours from the skin's own tokens (the prototype's terminal classes use the same ones).
export function terminalTheme(style: CSSStyleDeclaration): ITheme {
  const token = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback
  const surface = token("--pane-terminal-surface", "#ffffff")
  const ink = token("--ink", "#222222"), muted = token("--muted", "#777777")
  const text = (name: string, fallback: string) => readable(token(name, fallback), surface, ink)
  const red = text("--danger", "#c0392b"), green = text("--status-idle", "#2e8b57"), yellow = text("--accent", "#b8860b"), blue = text("--status-unread", "#2f6fbd"), magenta = text("--terminal-prompt", "#8e44ad"), grey = readable(muted, surface, ink)
  return {
    background: surface, foreground: ink, cursor: ink, cursorAccent: surface,
    selectionBackground: `color-mix(in srgb, ${blue} 30%, transparent)`,
    black: ink, red, green, yellow, blue, magenta, cyan: blue, white: grey,
    brightBlack: grey, brightRed: red, brightGreen: green, brightYellow: yellow, brightBlue: blue, brightMagenta: magenta, brightCyan: blue, brightWhite: ink,
  }
}

/** Really computed pixel size for the terminal screen; never parses raw custom-property text like `max(...)` or `rem`. */
export function terminalFontSize(style: CSSStyleDeclaration): number {
  const size = Number.parseFloat(style.fontSize)
  return Number.isFinite(size) && size > 0 ? size : 14
}
