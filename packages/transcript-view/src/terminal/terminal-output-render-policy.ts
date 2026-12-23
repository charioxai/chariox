import type {
  TerminalOutputEntry,
} from "./runtime-state.js"
import { terminalRuntimeNoticeIsTaskStatus } from "../terminal-runtime-notice.js"

type RenderableEntry = Pick<TerminalOutputEntry, "role" | "source" | "externalObservation" | "key" | "text">

export function terminalOutputEntryShouldRenderInAgentPane(
  entry: RenderableEntry,
): boolean {
  if (!entry || typeof entry !== "object") {
    return false
  }
  return entry.role !== "status"
    || (entry.source !== "local_terminal_status"
      && !entry.externalObservation
      && typeof entry.key === "string"
      && entry.key.startsWith("runtime-notice:")
      && typeof entry.text === "string"
      && terminalRuntimeNoticeIsTaskStatus(entry.text))
}

export function terminalOutputEntryShouldRenderInTurn(
  entry: RenderableEntry,
): boolean {
  return terminalOutputEntryShouldRenderInAgentPane(entry)
}
