// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ClientStorage, ClientStorageWrite, ControlPlane, KernelId, RelayGrant } from "@chariox/terminal-domain"
import { storedKernelsKey, type StoredKernel } from "./stored-kernels.js"
import { clientTokenPlaceholder, parseTerminalPairingLink } from "./terminal-pairing-link.js"

// A self-hosted relay's token does not expire; the grant is re-read from
// storage on this interval, so a link replaced by the person takes effect.
const missingClientToken = "This relay uses scoped credentials, so its pairing link carries no token. Ask the relay's operator for a client token and add the machine with it."

const grantLifetimeMs = 24 * 60 * 60 * 1000

export type KernelChange = { readonly saved: true; readonly kernel: StoredKernel } | { readonly saved: false; readonly reason: string }

export interface SelfHostedControlPlane extends ControlPlane<RelayGrant> {
  readonly kind: "none"
  /**
   * Adds (or replaces) the kernel a pasted terminal pairing link names. A
   * scoped relay's link carries no token, so its client token comes with it.
   */
  addKernel(pairingLink: string, clientToken?: string): KernelChange
  removeKernel(kernelId: string): ClientStorageWrite
  kernels(): readonly StoredKernel[]
  kernel(kernelId: string): StoredKernel | undefined
  /** The kernel admitted this client's relay key; the pairing link is spent. */
  markPaired(kernelId: string): KernelChange
}

export function createSelfHostedControlPlane(storage: ClientStorage, nowMs: () => number = Date.now): SelfHostedControlPlane {
  const listeners = new Set<() => void>()
  const kernels = () => storage.read(storedKernelsKey) ?? []
  const save = (next: readonly StoredKernel[], kernel: StoredKernel): KernelChange => {
    const written = storage.write(storedKernelsKey, next)
    if (!written.saved) return { saved: false, reason: `This browser did not keep the machine: ${written.reason}` }
    for (const listener of listeners) listener()
    return { saved: true, kernel }
  }
  const find = (kernelId: string) => kernels().find(kernel => kernel.kernelId === kernelId)
  const removeKernel = (kernelId: string): ClientStorageWrite => {
    const written = storage.write(storedKernelsKey, kernels().filter(kernel => kernel.kernelId !== kernelId))
    if (written.saved) for (const listener of listeners) listener()
    return written
  }
  return {
    kind: "none",
    // Nobody signs in, so everything a browser profile keeps belongs to the one local person.
    identity: { ensureSession: async () => {}, generation: () => 0, principal: async () => "self-hosted", lastPrincipal: () => "self-hosted", userId: () => null },
    kernelDirectory: {
      // A kernel joins the Navigator once it admitted this browser; before that its pairing is the setup's business.
      list: async () => kernels().filter(kernel => kernel.admission.state === "paired").map(kernel => ({ kernelId: kernel.kernelId as KernelId, displayName: kernel.displayName, issuer: "pasted", presence: "unknown" as const })),
      async forget(kernelId) { const result = removeKernel(kernelId); if (!result.saved) throw new Error(result.reason) },
      onChanged(listener) { listeners.add(listener); return () => { listeners.delete(listener) } },
    },
    relayAccess: {
      issuer: "pasted",
      async grant(request) {
        const kernelId = request.targetDaemonId
        const kernel = kernelId ? find(kernelId) : undefined
        if (!kernel) throw new Error(`No machine ${kernelId ?? "(none named)"} is added in this browser. Add it with its terminal pairing link.`)
        const relayToken = kernel.relayToken.trim()
        if (!relayToken || relayToken === clientTokenPlaceholder) throw new Error(missingClientToken)
        const now = nowMs()
        if (!Number.isFinite(now)) throw new Error("self-hosted relay grant clock returned a non-finite timestamp")
        return {
          relayUrl: kernel.relayUrl,
          relayToken,
          relayTokenExpiresAt: new Date(now + grantLifetimeMs).toISOString(),
          target: { kernelRef: kernel.kernelId, daemonId: kernel.kernelId, status: "online" },
        }
      },
      async localLease() {
        throw new Error("Same-machine connections are offered by Chariox Cloud; this machine is reached through its relay.")
      },
    },
    entitlements: { hosted: false },
    collaboration: { crossAccountInvites: false },
    hostedPrograms: { programs: [] },
    firstPaintCache: { available: false },
    addKernel(pairingLink, clientToken) {
      const parsed = parseTerminalPairingLink(pairingLink)
      if (!parsed.ok) return { saved: false, reason: parsed.reason }
      const { link } = parsed
      const relayToken = clientToken?.trim() || link.relayToken
      if (relayToken === clientTokenPlaceholder) return { saved: false, reason: missingClientToken }
      const kernel: StoredKernel = {
        kernelId: link.kernelId, displayName: link.kernelAlias ?? link.kernelId, relayUrl: link.relayUrl,
        relayToken, terminalId: link.terminalId, admission: { state: "pairing", link: link.link },
      }
      return save([...kernels().filter(other => other.kernelId !== kernel.kernelId), kernel], kernel)
    },
    removeKernel,
    kernels,
    kernel: find,
    markPaired(kernelId) {
      const kernel = find(kernelId)
      if (!kernel) return { saved: false, reason: `Machine ${kernelId} is no longer added in this browser.` }
      const paired: StoredKernel = { ...kernel, admission: { state: "paired" } }
      return save(kernels().map(other => other.kernelId === kernelId ? paired : other), paired)
    },
  }
}
