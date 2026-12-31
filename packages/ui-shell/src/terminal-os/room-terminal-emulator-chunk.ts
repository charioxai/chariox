// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { structure } from "@chariox/terminal-os-model"
import { FitAddon } from "@xterm/addon-fit"
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { Terminal } from "@xterm/xterm"
import xtermStyles from "@xterm/xterm/css/xterm.css"
import type { CreateRoomTerminalEmulator } from "./room-terminal-emulator.js"
import { createSerializedTerminalScreen } from "./room-terminal-replay-guard.js"
import { terminalFontSize, terminalTheme } from "./room-terminal-theme.js"

function ensureStyles(): void {
  if (document.querySelector("style[data-chariox-xterm]")) return
  const style = document.createElement("style")
  style.dataset.charioxXterm = "true"
  style.textContent = xtermStyles
  document.head.append(style)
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
  // Output replayed from the past asks questions nobody is waiting for any more; suppress those queries in the parser
  // while keeping terminal.onData always live so keystrokes typed during replay are never lost.
  const screen = createSerializedTerminalScreen(terminal, host, () => disposed)
  terminal.onData(data => { if (!disposed) handlers.onInput(encoder.encode(data)) })
  terminal.onBinary(data => { if (!disposed) handlers.onInput(Uint8Array.from(data, character => character.charCodeAt(0))) })
  terminal.onResize(({ cols, rows }) => { if (!disposed) handlers.onResize(cols, rows) })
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
      return { cols: terminal.cols, rows: terminal.rows }
    },
    focus: () => terminal.focus(),
    applyTheme: () => {
      const next = getComputedStyle(host)
      terminal.options.theme = terminalTheme(next)
      if (syncTypography(next) && host.clientWidth > 0 && host.clientHeight > 0) fitAddon.fit()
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
    dispose: () => { disposed = true; terminal.dispose() },
  }
}
