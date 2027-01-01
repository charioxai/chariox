// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { structure } from "@chariox/terminal-os-model"
import { FitAddon } from "@xterm/addon-fit"
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { Terminal } from "@xterm/xterm"
import xtermStyles from "@xterm/xterm/css/xterm.css"
import type { CreateRoomTerminalEmulator } from "./room-terminal-emulator.js"
import { createSerializedTerminalScreen } from "./room-terminal-replay-guard.js"
import { terminalFontSize, terminalRowLineHeight, terminalTheme } from "./room-terminal-theme.js"

const ROW_LINE_HEIGHT_ATTR = "data-chariox-terminal-row-lh"
const ROW_LINE_HEIGHT_VAR = "--chariox-terminal-row-lh"
const ROW_LINE_HEIGHT_RULE = `\n[${ROW_LINE_HEIGHT_ATTR}] .xterm .xterm-rows > div { line-height: var(${ROW_LINE_HEIGHT_VAR}) !important; }`

function ensureStyles(): void {
  if (document.querySelector("style[data-chariox-xterm]")) return
  const style = document.createElement("style")
  style.dataset.charioxXterm = "true"
  style.textContent = xtermStyles + ROW_LINE_HEIGHT_RULE
  document.head.append(style)
}

let measureContext: CanvasRenderingContext2D | null | undefined

function underscoreMeasureContext(): CanvasRenderingContext2D | null {
  if (measureContext !== undefined) return measureContext
  try {
    measureContext = document.createElement("canvas").getContext("2d")
  } catch {
    measureContext = null
  }
  return measureContext
}

function effectivePixelScale(host: HTMLElement): number {
  const dpr = typeof window !== "undefined" && Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0
    ? window.devicePixelRatio
    : 1
  const cssZoom = (host as HTMLElement & { readonly currentCSSZoom?: number }).currentCSSZoom
  const zoom = typeof cssZoom === "number" && Number.isFinite(cssZoom) && cssZoom > 0 ? cssZoom : 1
  return dpr * zoom
}

export const createRoomTerminalEmulator: CreateRoomTerminalEmulator = (host, handlers) => {
  ensureStyles()
  const styles = getComputedStyle(host)
  const terminal = new Terminal({
    cursorBlink: true,
    ...(handlers.initialSize ? { cols: handlers.initialSize.cols, rows: handlers.initialSize.rows } : {}),
    fontFamily: styles.getPropertyValue("--font-mono").trim() || structure["font-mono"],
    fontSize: terminalFontSize(styles),
    scrollback: 5000,
    allowProposedApi: true,
    theme: terminalTheme(styles),
  })
  const fitAddon = new FitAddon()
  terminal.loadAddon(fitAddon)
  // Programs size wide characters and emoji by Unicode 11 widths; the default tables are older and would shift every column after one.
  terminal.loadAddon(new Unicode11Addon())
  terminal.unicode.activeVersion = "11"
  terminal.open(host)
  // Unpainted until the session has drawn the terminal (`ready`): an empty screen that fills line by line is not shown either.
  host.style.visibility = "hidden"
  const encoder = new TextEncoder()
  let disposed = false
  const clearRowLineHeight = () => {
    host.removeAttribute(ROW_LINE_HEIGHT_ATTR)
    host.style.removeProperty(ROW_LINE_HEIGHT_VAR)
  }
  const syncRowLineHeight = () => {
    if (disposed) return
    const row = host.querySelector<HTMLElement>(".xterm-rows > div")
    const cellHeight = row ? Number.parseFloat(row.style.height) : Number.NaN
    const fontFamily = terminal.options.fontFamily
    const fontSize = terminal.options.fontSize
    if (!(cellHeight > 0) || !fontFamily || !(typeof fontSize === "number" && fontSize > 0)) {
      clearRowLineHeight()
      return
    }
    const ctx = underscoreMeasureContext()
    if (!ctx) {
      clearRowLineHeight()
      return
    }
    const scale = effectivePixelScale(host)
    ctx.font = `${fontSize * scale}px ${fontFamily}`
    const override = terminalRowLineHeight(cellHeight, scale, ctx.measureText("_"))
    if (override === null) {
      clearRowLineHeight()
      return
    }
    host.style.setProperty(ROW_LINE_HEIGHT_VAR, `${override}px`)
    host.setAttribute(ROW_LINE_HEIGHT_ATTR, "true")
  }
  // Browser page zoom changes devicePixelRatio without necessarily mutating host CSS attributes.
  let stopResolutionWatch: (() => void) | null = null
  const watchResolution = () => {
    stopResolutionWatch?.()
    stopResolutionWatch = null
    if (disposed || typeof window === "undefined" || typeof window.matchMedia !== "function") return
    const dpr = Number.isFinite(window.devicePixelRatio) && window.devicePixelRatio > 0 ? window.devicePixelRatio : 1
    const query = window.matchMedia(`(resolution: ${dpr}dppx)`)
    const onChange = () => {
      if (disposed) return
      syncRowLineHeight()
      watchResolution()
    }
    query.addEventListener?.("change", onChange, { once: true })
    stopResolutionWatch = () => query.removeEventListener?.("change", onChange)
  }
  syncRowLineHeight()
  watchResolution()
  const onFontsLoaded = () => { if (!disposed) syncRowLineHeight() }
  document.fonts?.addEventListener?.("loadingdone", onFontsLoaded)
  void document.fonts?.ready?.then(onFontsLoaded)
  // Output replayed from the past asks questions nobody is waiting for any more; suppress those queries in the parser
  // while keeping terminal.onData always live so keystrokes typed during replay are never lost.
  const screen = createSerializedTerminalScreen(terminal, host, () => disposed)
  terminal.onData(data => { if (!disposed) handlers.onInput(encoder.encode(data)) })
  terminal.onBinary(data => { if (!disposed) handlers.onInput(Uint8Array.from(data, character => character.charCodeAt(0))) })
  terminal.onResize(({ cols, rows }) => {
    if (disposed) return
    syncRowLineHeight()
    handlers.onResize(cols, rows)
  })
  const syncTypography = (next: CSSStyleDeclaration = getComputedStyle(host)): boolean => {
    const nextFontFamily = next.getPropertyValue("--font-mono").trim() || structure["font-mono"]
    const nextFontSize = terminalFontSize(next)
    const changed = terminal.options.fontFamily !== nextFontFamily || terminal.options.fontSize !== nextFontSize
    if (terminal.options.fontFamily !== nextFontFamily) terminal.options.fontFamily = nextFontFamily
    if (terminal.options.fontSize !== nextFontSize) terminal.options.fontSize = nextFontSize
    return changed
  }
  return {
    screen,
    fit: () => {
      if (host.clientWidth === 0 || host.clientHeight === 0) return null
      // Crossing the phone/desktop media breakpoint (for example rotating 390x844 <-> 844x390) changes --ui-text without a DOM attribute mutation.
      syncTypography()
      fitAddon.fit()
      syncRowLineHeight()
      return { cols: terminal.cols, rows: terminal.rows }
    },
    focus: () => terminal.focus(),
    applyTheme: () => {
      const next = getComputedStyle(host)
      terminal.options.theme = terminalTheme(next)
      if (syncTypography(next) && host.clientWidth > 0 && host.clientHeight > 0) fitAddon.fit()
      syncRowLineHeight()
    },
    scrollState: () => {
      const active = terminal.buffer.active
      return {
        cols: terminal.cols,
        rows: terminal.rows,
        viewportY: active.viewportY,
        atBottom: active.viewportY >= active.baseY,
      }
    },
    restoreScroll: state => {
      if (disposed) return
      if (state.atBottom) terminal.scrollToBottom()
      else terminal.scrollToLine(state.viewportY)
    },
    dispose: () => {
      disposed = true
      stopResolutionWatch?.()
      stopResolutionWatch = null
      document.fonts?.removeEventListener?.("loadingdone", onFontsLoaded)
      clearRowLineHeight()
      terminal.dispose()
    },
  }
}
