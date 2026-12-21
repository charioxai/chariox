// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
// DNS, TCP, TLS and the WebSocket upgrade (~3 RTT) do not wait for the bootstrap.
// The authenticated document supplies the currently admitted relay hint. The
// connection later adopts the socket and sends its client_connect.
import { pageRuntimeState } from "./page-runtime-state.js"
import { openRelaySocket, relayTransportUrl } from "./browser-relay-frame-transport.js"

// The relay waits 10 s for the first frame; an unclaimed socket is closed before that.
const unclaimedLifetimeMs = 8_000
type Entry = { readonly transportUrl: string; readonly socket: WebSocket; readonly timer: ReturnType<typeof setTimeout>; readonly detach: () => void }
const state = () => pageRuntimeState<{ entry: Entry | null }>("early-relay-socket", () => ({ entry: null }))

function credentialFreeRelayUrl(value: string | null | undefined): string | null {
  try {
    const url = new URL(value ?? "")
    return /^wss?:$/.test(url.protocol) && !url.username && !url.password && !url.search && !url.hash ? url.href : null
  } catch { return null }
}

const isUsable = (socket: WebSocket): boolean => socket.readyState === WebSocket.CONNECTING || socket.readyState === WebSocket.OPEN

export function openEarlyRelaySocket(): void {
  const existing = state().entry
  if (existing) {
    if (isUsable(existing.socket)) return
    releaseEntry(existing)
  }
  const hint = credentialFreeRelayUrl(document.querySelector<HTMLMetaElement>('meta[name="chariox-relay-hint"]')?.content)
  if (!hint) return
  try {
    const transportUrl = relayTransportUrl(hint)
    const socket = openRelaySocket(hint)
    const onGone = () => releaseEntry(entry)
    const detach = () => {
      socket.removeEventListener("close", onGone)
      socket.removeEventListener("error", onGone)
    }
    const entry: Entry = { transportUrl, socket, timer: setTimeout(() => discard(entry), unclaimedLifetimeMs), detach }
    socket.addEventListener("close", onGone)
    socket.addEventListener("error", onGone)
    state().entry = entry
  } catch { /* The normal connection opens its own socket. */ }
}

/** The admitted connection takes the socket only if it is for the same relay and still usable. */
export function claimEarlyRelaySocket(relayUrl: string): WebSocket | null {
  const entry = state().entry
  if (!entry) return null
  let transportUrl: string
  try { transportUrl = relayTransportUrl(relayUrl) } catch { return null }
  if (entry.transportUrl !== transportUrl) return null
  releaseEntry(entry)
  return isUsable(entry.socket) ? entry.socket : null
}

function releaseEntry(entry: Entry): void {
  if (state().entry === entry) state().entry = null
  clearTimeout(entry.timer)
  entry.detach()
}

function discard(entry: Entry): void {
  releaseEntry(entry)
  entry.socket.close()
}
