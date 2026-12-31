// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Loads the passkey prompt hub and its registry/App-install/kernel-access parsers out of the initial bundle.
// Cold load holds only empty stores; the first kernel retain (or direct action) imports `./passkey-hub.js` once.
import { createStore, type KernelId, type KernelLink, type PasskeyPopupState } from "@chariox/terminal-domain"
import type { AppInstallFailure, PasskeyHub, PasskeyHubDeps } from "./data/passkey-hub.js"

type PasskeyHubModule = { readonly createPasskeyHub: (deps: PasskeyHubDeps) => PasskeyHub }
type RetainedKernel = { readonly kernelId: KernelId; release: (() => void) | null }
type ClaimedInstallFailure = { readonly kernelId: KernelId; readonly requestId: string; release: (() => void) | null }

const defaultRetryDelaysMs = [2_000, 4_000, 8_000, 10_000] as const
const defaultSchedule = (run: () => void, delayMs: number) => {
  const timer = setTimeout(run, delayMs)
  return () => clearTimeout(timer)
}

export function createDeferredPasskeyHub(
  deps: PasskeyHubDeps,
  load: () => Promise<PasskeyHubModule> = () => import("./data/passkey-hub.js"),
): PasskeyHub {
  const retryDelays = deps.retryDelaysMs ?? defaultRetryDelaysMs
  const schedule = deps.schedule ?? defaultSchedule
  const state = createStore<PasskeyPopupState>({ entries: [], focus: null })
  const installFailures = createStore<readonly AppInstallFailure[]>([])
  const retained = new Set<RetainedKernel>()
  const claimedFailures = new Set<ClaimedInstallFailure>()
  const acknowledgedFailures = new Set<string>()
  const acknowledgedPairs: Array<{ readonly kernelId: KernelId; readonly requestId: string }> = []
  let inner: PasskeyHub | null = null
  let loading: Promise<PasskeyHub | null> | null = null
  let stopMirrors: (() => void) | null = null
  let cancelRetry: (() => void) | null = null
  let failures = 0
  let closed = false

  const clearRetry = () => { cancelRetry?.(); cancelRetry = null }

  const scheduleRetry = () => {
    if (closed || inner || loading || cancelRetry || retained.size === 0) return
    const delay = retryDelays[Math.min(failures++, retryDelays.length - 1)] ?? 10_000
    cancelRetry = schedule(() => {
      cancelRetry = null
      if (!closed && !inner && retained.size > 0) void ensure()
    }, delay)
  }

  const ensure = (): Promise<PasskeyHub | null> => {
    if (closed) return Promise.resolve(null)
    if (inner) return Promise.resolve(inner)
    if (loading) return loading
    clearRetry()
    loading = load().then(({ createPasskeyHub }) => {
      loading = null
      if (closed) return null
      const created = createPasskeyHub(deps)
      failures = 0
      inner = created
      state.update(() => created.state.get())
      installFailures.update(() => created.installFailures.get())
      const stopState = created.state.subscribe(() => state.update(() => created.state.get()))
      const stopFailures = created.installFailures.subscribe(() => installFailures.update(() => created.installFailures.get()))
      stopMirrors = () => { stopState(); stopFailures() }
      for (const token of [...retained]) {
        if (retained.has(token) && !token.release) token.release = created.retain(token.kernelId)
      }
      for (const claim of [...claimedFailures]) {
        if (claimedFailures.has(claim) && !claim.release) {
          claim.release = created.claimInstallFailure?.(claim.kernelId, claim.requestId) ?? null
        }
      }
      for (const ack of acknowledgedPairs) {
        created.acknowledgeInstallFailure?.(ack.kernelId, ack.requestId)
      }
      acknowledgedPairs.length = 0
      return created
    }, () => {
      loading = null
      scheduleRetry()
      return null
    })
    return loading
  }

  return {
    state,
    installFailures,
    followInstall: (...args) => {
      if (closed) return
      if (inner) { inner.followInstall(...args); return }
      void ensure().then(hub => { if (hub && !closed) hub.followInstall(...args) })
    },
    async withKernelLink<T>(kernelId: KernelId, run: (link: KernelLink) => Promise<T>): Promise<T> {
      if (inner) return inner.withKernelLink(kernelId, run)
      const link = deps.openLink(kernelId)
      try { return await run(link) } finally { void link.close().catch(() => undefined) }
    },
    claimInstallFailure(kernelId, requestId) {
      if (closed) return () => {}
      const key = `${kernelId}\n${requestId}`
      installFailures.update(known => known.filter(failure => failure.requestId !== key))
      if (inner?.claimInstallFailure) return inner.claimInstallFailure(kernelId, requestId)
      const claim: ClaimedInstallFailure = { kernelId, requestId, release: null }
      claimedFailures.add(claim)
      let released = false
      return () => {
        if (released) return
        released = true
        claimedFailures.delete(claim)
        claim.release?.()
        claim.release = null
      }
    },
    acknowledgeInstallFailure(kernelId, requestId) {
      const key = `${kernelId}\n${requestId}`
      installFailures.update(known => known.filter(failure => failure.requestId !== key))
      if (inner?.acknowledgeInstallFailure) { inner.acknowledgeInstallFailure(kernelId, requestId); return }
      if (!acknowledgedFailures.has(key)) {
        acknowledgedFailures.add(key)
        acknowledgedPairs.push({ kernelId, requestId })
      }
    },
    dismissInstallFailure: requestId => {
      installFailures.update(known => known.filter(failure => failure.requestId !== requestId))
      inner?.dismissInstallFailure(requestId)
    },
    close: () => {
      if (closed) return
      closed = true
      clearRetry()
      for (const token of [...retained]) {
        token.release?.()
        token.release = null
      }
      retained.clear()
      for (const claim of [...claimedFailures]) {
        claim.release?.()
        claim.release = null
      }
      claimedFailures.clear()
      acknowledgedFailures.clear()
      acknowledgedPairs.length = 0
      stopMirrors?.()
      stopMirrors = null
      inner?.close()
    },
    show: (sessionId, interactionId, kernelId) => (inner ? inner.show(sessionId, interactionId, kernelId) : false),
    async decline(sessionId, interactionId, kernelId) {
      const hub = inner ?? await ensure()
      if (!hub || closed) throw new Error("The machine no longer holds this decision.")
      return hub.decline(sessionId, interactionId, kernelId)
    },
    retain(kernelId) {
      if (closed) return () => {}
      if (inner) return inner.retain(kernelId)
      const token: RetainedKernel = { kernelId, release: null }
      retained.add(token)
      void ensure()
      let released = false
      return () => {
        if (released) return
        released = true
        retained.delete(token)
        token.release?.()
        token.release = null
        if (retained.size === 0) clearRetry()
      }
    },
    wake(kernelId) {
      if (closed) return
      if (inner) { inner.wake(kernelId); return }
      if (retained.size > 0) void ensure().then(hub => { if (hub && !closed) hub.wake(kernelId) })
    },
  }
}
