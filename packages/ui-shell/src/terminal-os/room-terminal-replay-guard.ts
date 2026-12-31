// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { Terminal } from "@xterm/xterm"
import type { RoomTerminalScreen } from "./data/room-terminal-session.js"

/** XTWINOPS parameter codes that report terminal dimensions back to the PTY. */
const XTWINOPS_QUERY_PARAMS = new Set([11, 13, 14, 15, 16, 18, 19, 20, 21])

/** Suppresses ANSI terminal queries during replay via xterm's public parser API so live user typing is never dropped. */
export function installReplayQuerySuppressors(terminal: Pick<Terminal, "parser">, isReplaying: () => boolean): void {
  const suppressIfReplaying = () => isReplaying()
  terminal.parser.registerCsiHandler({ final: "c" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ prefix: ">", final: "c" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ final: "n" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ prefix: "?", final: "n" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ intermediates: "$", final: "p" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ prefix: "?", intermediates: "$", final: "p" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ prefix: ">", final: "q" }, suppressIfReplaying)
  terminal.parser.registerCsiHandler({ final: "t" }, params => {
    if (!isReplaying()) return false
    const first = params[0]
    return typeof first === "number" && XTWINOPS_QUERY_PARAMS.has(first)
  })
  for (const osc of [4, 10, 11, 12]) {
    terminal.parser.registerOscHandler(osc, data => isReplaying() && data.includes("?"))
  }
  terminal.parser.registerDcsHandler({ intermediates: "$", final: "q" }, suppressIfReplaying)
}

/** Serializes terminal reset/write operations in strict FIFO order while toggling replay query suppression per chunk. */
export function createSerializedTerminalScreen(
  terminal: Pick<Terminal, "parser" | "reset" | "write">,
  host: HTMLElement,
  isDisposed: () => boolean,
): RoomTerminalScreen {
  let replaying = false
  let writeQueue: Promise<void> = Promise.resolve()
  installReplayQuerySuppressors(terminal, () => replaying)
  return {
    reset: () => {
      host.style.visibility = "hidden"
      writeQueue = writeQueue.then(() => {
        if (isDisposed()) return
        replaying = false
        terminal.reset()
      })
    },
    ready: () => { host.style.visibility = "" },
    write: (data, isReplayed = false) => {
      const job = writeQueue.then(() => new Promise<void>(resolve => {
        if (isDisposed()) { resolve(); return }
        replaying = isReplayed
        terminal.write(data, () => {
          replaying = false
          resolve()
        })
      }))
      writeQueue = job.catch(() => {})
      return job
    },
  }
}
