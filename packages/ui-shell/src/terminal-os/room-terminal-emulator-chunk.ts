// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { structure } from "@chariox/terminal-os-model"
import { FitAddon } from "@xterm/addon-fit"
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { Terminal } from "@xterm/xterm"
import xtermStyles from "@xterm/xterm/css/xterm.css"
import type { CreateRoomTerminalEmulator } from "./room-terminal-emulator.js"
import { createSerializedTerminalScreen } from "./room-terminal-replay-guard.js"
import { terminalFontSize, terminalLineHeight, terminalTheme } from "./room-terminal-theme.js"

function ensureStyles(): void {
  if (document.querySelector("style[data-chariox-xterm]")) return
  const style = document.createElement("style")
  style.dataset.charioxXterm = "true"
  style.textContent = xtermStyles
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
  let syncingLineHeight = false
  let lastLineHeightKey: string | null = null
  let lastLineHeight = 1
  const syncLineHeight = (allowRefit: boolean, force = false) => {
    if (disposed || syncingLineHeight) return
    const fontFamily = terminal.options.fontFamily
    const fontSize = terminal.options.fontSize
    if (!fontFamily || !(typeof fontSize === "number" && fontSize > 0)) return
    const scale = effectivePixelScale(host)
    const key = `${fontFamily}|${fontSize}|${scale}`
    if (!force && key === lastLineHeightKey && terminal.options.lineHeight === lastLineHeight) return
    const ctx = underscoreMeasureContext()
    if (!ctx) return
    syncingLineHeight = true
    try {
      const prevLineHeight = terminal.options.lineHeight ?? 1
      if (prevLineHeight !== 1) terminal.options.lineHeight = 1
      const row = host.querySelector<HTMLElement>(".xterm-rows > div")
      const baseCellHeight = row ? Number.parseFloat(row.style.height) : Number.NaN
      if (!(baseCellHeight > 0)) {
        if (prevLineHeight !== 1) terminal.options.lineHeight = prevLineHeight
        return
      }
      ctx.font = `${fontSize * scale}px ${fontFamily}`
      const nextLineHeight = terminalLineHeight(baseCellHeight, scale, ctx.measureText("_"))
      if (terminal.options.lineHeight !== nextLineHeight) terminal.options.lineHeight = nextLineHeight
      lastLineHeightKey = key
      lastLineHeight = nextLineHeight
      if (allowRefit && nextLineHeight !== prevLineHeight && host.clientWidth > 0 && host.clientHeight > 0) {
        fitAddon.fit()
      }
    } finally {
      syncingLineHeight = false
    }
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
      syncLineHeight(true)
      watchResolution()
    }
    query.addEventListener?.("change", onChange, { once: true })
    stopResolutionWatch = () => query.removeEventListener?.("change", onChange)
  }
  syncLineHeight(false)
  watchResolution()
  const onFontsLoaded = () => { if (!disposed) syncLineHeight(true, true) }
  document.fonts?.addEventListener?.("loadingdone", onFontsLoaded)
  void document.fonts?.ready?.then(onFontsLoaded)
  // Output replayed from the past asks questions nobody is waiting for any more; suppress those queries in the parser
  // while keeping terminal.onData always live so keystrokes typed during replay are never lost.
  const screen = createSerializedTerminalScreen(terminal, host, () => disposed)
  terminal.onData(data => { if (!disposed) handlers.onInput(encoder.encode(data)) })
  terminal.onBinary(data => { if (!disposed) handlers.onInput(Uint8Array.from(data, character => character.charCodeAt(0))) })
  terminal.onResize(({ cols, rows }) => {
    if (disposed) return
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
      syncLineHeight(false)
      fitAddon.fit()
      syncLineHeight(true)
      return { cols: terminal.cols, rows: terminal.rows }
    },
    focus: () => terminal.focus(),
    applyTheme: () => {
      const next = getComputedStyle(host)
      terminal.options.theme = terminalTheme(next)
      const typographyChanged = syncTypography(next)
      syncLineHeight(true)
      if (typographyChanged && host.clientWidth > 0 && host.clientHeight > 0) fitAddon.fit()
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
      terminal.dispose()
    },
  }
}
