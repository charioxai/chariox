// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { isKernelAwayMessage, plainFailureText, plainKernelFailure, savingStopped, type RoomState } from "@chariox/terminal-domain"

const CONNECTING_MESSAGE = "Connecting to the machine…"
const NEEDS_UPDATE_MESSAGE = "This machine needs an update, so this Room cannot be opened. Update Chariox on this machine."
const SESSION_NOT_FOUND_MESSAGE = "This Room is no longer available. Close it and reopen it from the Sidebar."

const KNOWN_COMPLETE_ERRORS = new Set([
  "Chariox was restarted. Open it again to go on.",
  "Machine access expired. Reconnect from the Navigator.",
  "The machine did not attach this Room. Retry opening it.",
  NEEDS_UPDATE_MESSAGE,
  SESSION_NOT_FOUND_MESSAGE,
])

/** Plain sentence shown in place of the loading skeleton when a Room cannot be opened. */
export function roomOpenFailureText(phase: RoomState["phase"], error: string | null): string | null {
  if (phase !== "failed" && phase !== "offline") return null
  if (!error || error === CONNECTING_MESSAGE || savingStopped(error)) return null
  if (/\(code=session_not_found\b|with code `session_not_found`/i.test(error)) {
    return /\(code=session_not_found\b/i.test(error) ? plainKernelFailure(error) : SESSION_NOT_FOUND_MESSAGE
  }
  if (KNOWN_COMPLETE_ERRORS.has(error)) return error
  if (/\bUpdate the machine\b/i.test(error)) return NEEDS_UPDATE_MESSAGE
  if (error === "This device is offline.") {
    return "This Room could not be opened because this device is offline; it will open when you are back online."
  }
  if (phase === "offline" || isKernelAwayMessage(error)) {
    return "This Room could not be opened because this machine cannot be reached right now; it will open when the machine is back."
  }
  const why = plainFailureText(error, "")
  if (why) {
    if (/^This Room (?:could not|cannot|is no longer)\b/i.test(why)) return why
    return `This Room could not be opened: ${why}`
  }
  return "This Room could not be opened; close it and reopen it from the Sidebar."
}
