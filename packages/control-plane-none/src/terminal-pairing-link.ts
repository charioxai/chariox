// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A terminal pairing link is what a kernel on a self-hosted relay hands out
// (the TUI's pairing dialog, `CreateTerminalPairingLink`): the relay URL, the
// relay's token, the kernel and a one-time terminal id, base64url JSON behind
// a version prefix. The client joins with it once; the kernel then admits
// this client's relay key.

export type TerminalPairingLink = {
  readonly link: string
  readonly relayUrl: string
  readonly relayToken: string
  readonly kernelId: string
  readonly kernelAlias: string | null
  readonly terminalId: string
}

const prefix = "chariox-terminal-pair-v1."

// A relay with scoped credentials never puts its kernel credential in the
// link; the link carries this placeholder and the operator hands the client a
// separate client token.
export const clientTokenPlaceholder = "operator-client-token-required"

export type TerminalPairingLinkParse =
  | { readonly ok: true; readonly link: TerminalPairingLink }
  | { readonly ok: false; readonly reason: string }

export function isValidRelayUrl(relayUrl: string): boolean {
  if (/[\s\u0000-\u001f\u007f]/.test(relayUrl)) return false
  let parsed: URL
  try {
    parsed = new URL(relayUrl)
  } catch {
    return false
  }
  return (parsed.protocol === "ws:" || parsed.protocol === "wss:")
    && parsed.hostname !== ""
    && parsed.username === ""
    && parsed.password === ""
}

export function parseTerminalPairingLink(text: string): TerminalPairingLinkParse {
  const link = text.trim()
  if (!link.startsWith(prefix)) {
    return { ok: false, reason: "This is not a terminal pairing link. Create a terminal pairing link on the machine and paste it whole." }
  }
  const encoded = link.slice(prefix.length)
  let decoded: unknown
  try {
    decoded = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(base64UrlBytes(encoded)))
  } catch {
    return { ok: false, reason: "The pairing link is damaged. Copy it again from the machine." }
  }
  if (!decoded || typeof decoded !== "object" || Array.isArray(decoded)) {
    return { ok: false, reason: "The pairing link is damaged. Copy it again from the machine." }
  }
  const field = (name: string) => {
    const value = (decoded as Record<string, unknown>)[name]
    return typeof value === "string" && value.trim() ? value.trim() : null
  }
  const relayUrl = field("relay_url"), relayToken = field("relay_token"), kernelId = field("target_daemon_id"), terminalId = field("terminal_id")
  if (!relayUrl || !relayToken || !kernelId || !terminalId) {
    return { ok: false, reason: "The pairing link is missing its relay, machine or terminal. Create a new link on the machine." }
  }
  if (!isValidRelayUrl(relayUrl)) {
    return { ok: false, reason: `The pairing link's relay is not a WebSocket address (${relayUrl}).` }
  }
  return { ok: true, link: { link, relayUrl, relayToken, kernelId, kernelAlias: field("target_daemon_alias"), terminalId } }
}

function base64UrlBytes(text: string): Uint8Array {
  if (!/^[A-Za-z0-9_-]+={0,2}$/.test(text)) {
    throw new Error("invalid base64url payload")
  }
  const binary = atob(text.replace(/-/g, "+").replace(/_/g, "/").padEnd(Math.ceil(text.length / 4) * 4, "="))
  return Uint8Array.from(binary, character => character.charCodeAt(0))
}
