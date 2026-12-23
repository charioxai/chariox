import { acceptAppHostActionRequest, appHostActionMinimumProtocolVersion } from "@chariox/kernel-client/ipc-requests"
import { copyTextToClipboard } from "./clipboard.js"
import { appHostOperationId, kernelApprovals } from "./kernel-approval-controller.js"
import type { RuntimeSession } from "./cli-types.js"
import { openExternalUrl } from "./external-url.js"
import { withProtocolMinimum } from "./protocol-minimum-diagnostic.js"

export type AppHostTerminal = {
  copy(text: string): Promise<void>
  openLink(url: string): Promise<boolean>
}

export function createAppHostTerminal(renderer: { copyToClipboardOSC52(text: string): boolean }): AppHostTerminal {
  return { copy: async text => { if (await copyTextToClipboard(text, renderer) === "unavailable") throw new Error("Clipboard unavailable") }, openLink: openExternalUrl }
}

export function appHostOperationIds(session: RuntimeSession): string[] {
  return kernelApprovals(session).flatMap(interaction => {
    const operation = appHostOperationId(interaction)
    return operation ? [operation] : []
  })
}

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function readOwnRecord(value: unknown, key: string): Record<string, unknown> | null {
  if (!isPlainRecord(value) || !Object.prototype.hasOwnProperty.call(value, key)) {
    return null
  }
  const nested = value[key]
  return isPlainRecord(nested) ? nested : null
}

function hasUnsafeAppLinkChar(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (
      code <= 0x20
      || code === 0x5c
      || code === 0x7f
      || (code >= 0x80 && code <= 0x9f)
      || /\s/.test(value[i]!)
    ) {
      return true
    }
  }
  return false
}

/** Render a complete, reversible representation without terminal controls or
 * hidden Unicode formatting. OSC 52 receives the original text unchanged. */
export function visibleAppClipboardText(text: string): string {
  return JSON.stringify(text).replace(/[\u0080-\u009f\u00ad\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff\ufff9-\ufffb]/g,
    c => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`)
}

export async function acceptAppHostOffer(
  sessionId: string,
  operationId: string,
  send: (request: Record<string, unknown>) => Promise<Record<string, unknown>>,
  notice: (message: string) => void,
  host?: AppHostTerminal,
): Promise<void> {
  if (typeof operationId !== "string" || operationId.trim().length === 0) {
    throw new Error("App host offer operation id must not be empty")
  }
  const response = await withProtocolMinimum(() => send(acceptAppHostActionRequest(sessionId, operationId)), {
    capability: "App host actions", requestVariant: "AcceptAppHostAction",
    minimumProtocolVersion: appHostActionMinimumProtocolVersion,
  })
  const failed = readOwnRecord(response, "AppRequestFailed")
  if (failed?.code === "not_found") {
    throw new Error("That App host offer is missing, already answered, expired, or belongs to another session")
  }
  const accepted = readOwnRecord(response, "AppHostActionAccepted")
  if (accepted?.operation_id !== operationId) throw new Error("That App host request is unavailable, already answered, or expired")
  const action = readOwnRecord(accepted, "action")
  if (action?.kind === "clipboard_write" && typeof action.text === "string") {
    let copied = false
    try { if (host) { await host.copy(action.text); copied = true } } catch { /* the visible fallback remains available */ }
    // OSC 52 has no acknowledgement. Keep a visible fallback even after
    // the renderer/native helper succeeds.
    notice(`${copied ? "Clipboard copy requested. If your terminal cannot copy, use" : "Clipboard copy unavailable. Use"} this text: ${visibleAppClipboardText(action.text)}`)
    return
  }
  if (action?.kind === "open_link" && typeof action.url === "string") {
    // Defence at the terminal boundary as well; no shell or alternate scheme.
    if (hasUnsafeAppLinkChar(action.url)) throw new Error("Invalid App link")
    let parsed: URL
    try {
      parsed = new URL(action.url)
    } catch {
      throw new Error("Invalid App link")
    }
    if (!["http:", "https:"].includes(parsed.protocol) || parsed.hostname.length === 0 || parsed.username || parsed.password) {
      throw new Error("Invalid App link")
    }
    let opened = false
    try { opened = await host?.openLink(action.url) ?? false } catch { /* show the exact URL below */ }
    notice(`${opened ? "Opening" : "Open this link in your browser:"} ${action.url}`)
    return
  }
  throw new Error("Invalid App host response")
}
