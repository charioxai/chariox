// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** the open Browser view holds its kernel client. Closing the shared client while the
 * kernel is momentarily offline would reject every key the person is typing; a held client keeps
 * its own reconnect and replay instead. */
const holds = new WeakMap<object, number>()

export function holdBrowserClient(client: object): () => void {
  holds.set(client, (holds.get(client) ?? 0) + 1)
  let released = false
  return () => {
    if (released) return
    released = true
    const remaining = (holds.get(client) ?? 1) - 1
    if (remaining > 0) holds.set(client, remaining)
    else holds.delete(client)
  }
}

export const browserHoldsClient = (client: object): boolean => holds.has(client)
