// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { KernelLink } from "@chariox/terminal-domain"
import type { StoredKernel } from "./stored-kernels.js"

export type KernelPairing = { readonly paired: true } | { readonly paired: false; readonly reason: string }

/**
 * Joins the kernel's terminal pairing link with this client's relay key. The
 * relay token only opens the relay; after this the kernel admits the key, the
 * way it admits a remote TUI that joined the same kind of link.
 */
export async function pairKernel(link: KernelLink, kernel: StoredKernel, publicKeyThumbprint: string): Promise<KernelPairing> {
  if (kernel.admission.state === "paired") return { paired: true }
  const thumbprint = publicKeyThumbprint.trim()
  if (!thumbprint) {
    return { paired: false, reason: "This browser has no relay key ready to pair. Reload the page and add the machine again." }
  }
  let response: unknown
  try {
    response = await link.send({ JoinTerminalPairingLink: {
      pairing_link: kernel.admission.link,
      terminal_id: kernel.terminalId,
      terminal_type: "web",
      alias: null,
      public_key_thumbprint: thumbprint,
    } })
  } catch (error) {
    // Not reaching the kernel is not a refusal: the link is still unspent and the caller retries.
    if (link.status().state !== "ready") throw error
    return { paired: false, reason: `The machine refused the pairing link (${error instanceof Error ? error.message : String(error)}). Create a new link on the machine and add it again.` }
  }
  const joined = (response as { TerminalPairingLinkJoined?: { pairing?: unknown } } | null)?.TerminalPairingLinkJoined
  const pairing = joined?.pairing
  if (!pairing || typeof pairing !== "object" || Array.isArray(pairing)) {
    return { paired: false, reason: "The machine answered the pairing link with something other than a pairing. Check that the machine is up to date." }
  }
  const record = pairing as Record<string, unknown>
  if (record.public_key_thumbprint !== thumbprint) return { paired: false, reason: "The machine paired a different key than this browser's. Add the machine again." }
  if (record.target_daemon_id !== kernel.kernelId || record.relay_url !== kernel.relayUrl) {
    return { paired: false, reason: "The pairing link answered for another machine or relay. Add the machine again with a link from that machine." }
  }
  return { paired: true }
}
