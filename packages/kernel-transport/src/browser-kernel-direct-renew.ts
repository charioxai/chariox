// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { LocalBrowserLease } from "./browser-kernel-local-lease.js"

export type DirectRenewal = {
  kind: "direct_renewed"
  next_sequence?: number
  expires_in_ms?: number
  expires_at_ms?: number
}

const pending = new WeakMap<WebSocket, (reply?: DirectRenewal) => void>()

export function acceptDirectRenewal(socket: WebSocket, reply: DirectRenewal): void {
  pending.get(socket)?.(reply)
}

/** The channel identifies its own lease. A reply can settle only that socket's outstanding sequence. */
export function renewDirect(lease: LocalBrowserLease & { sequence: number }, proof: string): Promise<boolean> {
  const { socket } = lease
  const sequence = lease.sequence++
  return new Promise(resolve => {
    const closed = () => finish()
    const timer = setTimeout(closed, 5_000)
    function finish(reply?: DirectRenewal) {
      clearTimeout(timer)
      pending.delete(socket)
      socket.removeEventListener("close", closed)
      if (reply?.next_sequence !== sequence + 1
        || typeof reply.expires_in_ms !== "number" || !Number.isSafeInteger(reply.expires_in_ms)
        || reply.expires_in_ms <= 0 || reply.expires_in_ms > 300_000
        || typeof reply.expires_at_ms !== "number" || !Number.isSafeInteger(reply.expires_at_ms)
        || reply.expires_at_ms <= 0) {
        resolve(false)
        return
      }
      lease.expiresAtMs = reply.expires_at_ms
      lease.lifetimeMs = reply.expires_in_ms
      resolve(true)
    }
    pending.set(socket, finish)
    socket.addEventListener("close", closed, { once: true })
    try {
      socket.send(JSON.stringify({ kind: "direct_renew", sequence, proof }))
    } catch {
      finish()
    }
  })
}
