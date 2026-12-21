// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Adding a kernel without Chariox Cloud: the kernels this browser was given a pairing link for, and the
// pairing of each one that the kernel has not yet admitted. A kernel whose pairing is done reaches the
// Navigator through the control plane's directory; this module only reports where the others stand.
import { createStore, type ClientStorageWrite, type KernelId, type KernelLink, type Store } from "@chariox/terminal-domain"
import { pairKernel, type KernelChange, type SelfHostedControlPlane, type StoredKernel } from "@chariox/control-plane-none"

export type SetupStatus =
  | { readonly state: "pairing" }
  /** The relay cannot reach the kernel yet (restarting, or just joining the relay); the pairing is tried again. */
  | { readonly state: "waiting"; readonly reason: string }
  | { readonly state: "refused"; readonly reason: string }
  | { readonly state: "paired" }

export type SetupKernel = { readonly kernelId: string; readonly name: string; readonly relay: string; readonly status: SetupStatus }

export interface KernelSetup {
  readonly kernels: Store<readonly SetupKernel[]>
  add(pairingLink: string, clientToken: string): KernelChange
  remove(kernelId: string): ClientStorageWrite
  close(): void
}

export type KernelSetupDeps = {
  readonly controlPlane: SelfHostedControlPlane
  /** `pairing` opens the link that joins the kernel's pairing link, the one request the kernel admits from a key it has not paired. */
  readonly openKernelLink: (kernelId: KernelId, options?: { readonly pairing?: boolean }) => KernelLink
  readonly publicKeyThumbprint: () => Promise<string>
  readonly retryMs?: number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

const defaultRetryMs = 3_000
const errorMessage = (error: unknown) => error instanceof Error ? error.message : String(error)
const relayHost = (relayUrl: string) => { try { return new URL(relayUrl).host } catch { return relayUrl } }
const defaultSchedule = (run: () => void, delayMs: number) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) }

export function createKernelSetup(deps: KernelSetupDeps): KernelSetup {
  const { controlPlane } = deps
  const retryMs = deps.retryMs ?? defaultRetryMs
  const schedule = deps.schedule ?? defaultSchedule
  const statuses = new Map<string, SetupStatus>()
  const runners = new Map<string, { readonly kernel: StoredKernel; readonly stop: () => void }>()
  const kernels = createStore<readonly SetupKernel[]>([])
  const publish = () => kernels.update(() => controlPlane.kernels().map(kernel => ({
    kernelId: kernel.kernelId, name: kernel.displayName, relay: relayHost(kernel.relayUrl),
    status: kernel.admission.state === "paired" ? { state: "paired" } : statuses.get(kernel.kernelId) ?? { state: "pairing" },
  })))
  const report = (kernelId: string, status: SetupStatus) => { statuses.set(kernelId, status); publish() }

  const pair = (kernel: StoredKernel): (() => void) => {
    let current = true
    let cancelRetry: (() => void) | null = null
    let link: KernelLink | null = null
    let stopStatus = () => {}
    let pairingNow = false
    const show = (status: SetupStatus) => { if (current) report(kernel.kernelId, status) }
    const waiting = (reason: string) => {
      show({ state: "waiting", reason })
      cancelRetry ??= schedule(() => { cancelRetry = null; if (current) attempt() }, retryMs)
    }
    const failed = (error: unknown) => {
      if (!current || !link) return
      const status = link.status()
      if (status.state === "unreachable") waiting(errorMessage(error))
      else if (status.state === "connecting" || status.state === "reconnecting") show({ state: "pairing" })
      else show({ state: "refused", reason: `The machine refused: ${errorMessage(error)}` })
    }
    const start = async (): Promise<void> => {
      if (pairingNow || !link) return
      pairingNow = true
      try {
        show({ state: "pairing" })
        const pairing = await pairKernel(link, kernel, await deps.publicKeyThumbprint())
        if (!current) return
        if (!pairing.paired) { show({ state: "refused", reason: pairing.reason }); return }
        const saved = controlPlane.markPaired(kernel.kernelId)
        if (!saved.saved) show({ state: "refused", reason: saved.reason })
      } catch (error) { failed(error) } finally { pairingNow = false }
    }
    const attempt = () => {
      stopStatus(); void link?.close()
      const opened = deps.openKernelLink(kernel.kernelId as KernelId, { pairing: true })
      link = opened
      stopStatus = opened.onStatus(status => {
        if (!current || link !== opened) return
        if (status.state === "unreachable") waiting(status.reason)
        else if (status.state === "access-expired") show({ state: "refused", reason: "The relay no longer accepts this browser's token. Add the machine again with a new pairing link." })
        // A control connection lost mid-pairing is not a refusal: pairing starts again when the link is ready.
        else if (status.state === "ready") void start()
      })
      void start()
    }
    attempt()
    return () => { current = false; cancelRetry?.(); stopStatus(); void link?.close() }
  }

  const reconcile = () => {
    const stored = controlPlane.kernels()
    for (const [kernelId, runner] of [...runners]) {
      const kernel = stored.find(candidate => candidate.kernelId === kernelId)
      if (kernel?.admission.state === "pairing" && JSON.stringify(kernel.admission) === JSON.stringify(runner.kernel.admission) && kernel.relayToken === runner.kernel.relayToken) continue
      runner.stop(); runners.delete(kernelId); statuses.delete(kernelId)
    }
    for (const kernel of stored) {
      if (kernel.admission.state === "pairing" && !runners.has(kernel.kernelId)) runners.set(kernel.kernelId, { kernel, stop: pair(kernel) })
    }
    publish()
  }
  const stopWatching = controlPlane.kernelDirectory.onChanged(reconcile)
  reconcile()
  return {
    kernels,
    add: (pairingLink, clientToken) => controlPlane.addKernel(pairingLink, clientToken),
    remove: kernelId => controlPlane.removeKernel(kernelId),
    close() { stopWatching(); for (const runner of runners.values()) runner.stop(); runners.clear() },
  }
}
