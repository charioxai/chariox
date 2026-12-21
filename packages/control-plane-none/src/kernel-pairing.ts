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
  let response: unknown
  try {
    response = await link.send({ JoinTerminalPairingLink: {
      pairing_link: kernel.admission.link,
      terminal_id: kernel.terminalId,
      terminal_type: "web",
      alias: null,
      public_key_thumbprint: publicKeyThumbprint,
    } })
  } catch (error) {
    // Not reaching the kernel is not a refusal: the link is still unspent and the caller retries.
    if (link.status().state !== "ready") throw error
    return { paired: false, reason: `The machine refused the pairing link (${error instanceof Error ? error.message : String(error)}). Create a new link on the machine and add it again.` }
  }
  const joined = (response as { TerminalPairingLinkJoined?: { pairing?: Record<string, unknown> } } | null)?.TerminalPairingLinkJoined
  if (!joined?.pairing) return { paired: false, reason: "The machine answered the pairing link with something other than a pairing. Check that the machine is up to date." }
  if (joined.pairing.public_key_thumbprint !== publicKeyThumbprint) return { paired: false, reason: "The machine paired a different key than this browser's. Add the machine again." }
  if (joined.pairing.target_daemon_id !== kernel.kernelId || joined.pairing.relay_url !== kernel.relayUrl) {
    return { paired: false, reason: "The pairing link answered for another machine or relay. Add the machine again with a link from that machine." }
  }
  return { paired: true }
}
