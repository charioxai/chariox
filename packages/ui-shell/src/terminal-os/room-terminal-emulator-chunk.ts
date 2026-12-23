// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { structure } from "@chariox/terminal-os-model"
import { FitAddon } from "@xterm/addon-fit"
import { Unicode11Addon } from "@xterm/addon-unicode11"
import { Terminal } from "@xterm/xterm"
import xtermStyles from "@xterm/xterm/css/xterm.css"
import type { CreateRoomTerminalEmulator } from "./room-terminal-emulator.js"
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
  // Output replayed from the past asks questions nobody is waiting for any more; xterm's answers to them must not reach the shell as typing.
  let replaying = false
  terminal.onData(data => { if (!replaying) handlers.onInput(encoder.encode(data)) })
  terminal.onBinary(data => handlers.onInput(Uint8Array.from(data, character => character.charCodeAt(0))))
  terminal.onResize(({ cols, rows }) => handlers.onResize(cols, rows))
  const syncTypography = (next: CSSStyleDeclaration = getComputedStyle(host)): boolean => {
    const nextFontFamily = next.getPropertyValue("--font-mono").trim() || structure["font-mono"]
    const nextFontSize = terminalFontSize(next)
    const changed = terminal.options.fontFamily !== nextFontFamily || terminal.options.fontSize !== nextFontSize
    if (terminal.options.fontFamily !== nextFontFamily) terminal.options.fontFamily = nextFontFamily
    if (terminal.options.fontSize !== nextFontSize) terminal.options.fontSize = nextFontSize
    return changed
  }
  return {
    screen: {
      // Rebuilding draws many lines in a row: the surface stays unpainted (its box and size stay) until `ready`, then the finished screen appears at once. Not set to "visible": a tab hidden behind another keeps hiding it.
      reset: () => { terminal.reset(); host.style.visibility = "hidden" },
      ready: () => { host.style.visibility = "" },
      write: (data, replayed = false) => new Promise<void>(resolve => {
        replaying = replayed
        terminal.write(data, () => { replaying = false; resolve() })
      }),
    },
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
    dispose: () => terminal.dispose(),
  }
}
