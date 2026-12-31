// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Follows the Chariox passkey prompts of the kernels whose Rooms are open. The
// classic terminal's registry does the kernel work (feed, clock, expiry,
// answers); this binds it to the shell's own kernel links.
import { createStore, type KernelEventRecord, type KernelId, type KernelLink, type KernelLinkStatus, type KernelRetryPolicy, type Store } from "@chariox/terminal-domain"
import { PasskeyPromptRegistry, passkeyPromptKey, type PasskeyPopupEntry, type PasskeyPopupState } from "@chariox/terminal-domain/passkeys/passkey-prompt-registry"
import type { PasskeyPrompt } from "@chariox/terminal-domain/passkeys/passkey-prompts"
import { reportUiError } from "../ui-error.js"

type PromptClient = Parameters<PasskeyPromptRegistry["bind"]>[0]

/** An App the owner approved that then did not start: what was asked and why it failed, until the owner has read it. */
export interface AppInstallFailure {
  readonly requestId: string
  readonly heading: string
  readonly reason: string
}

export type AfterAppInstall = (link: KernelLink, installationId: string) => Promise<{ readonly keySuffix: string; readonly reason: string } | null>

export interface PasskeyHub {
  readonly state: Store<PasskeyPopupState>
  /** App installs that failed after the owner approved them. */
  readonly installFailures: Store<readonly AppInstallFailure[]>
  /** Follows an App install this client approved to its end on the kernel that asked, then runs the optional post-install step the owner named on the card; a failure joins `installFailures`. */
  followInstall(kernelId: KernelId, prompt: PasskeyPrompt, afterInstall?: AfterAppInstall, displayName?: string): void
  /** Runs one short-lived kernel query over a freshly opened link and closes it when done. */
  withKernelLink<T>(kernelId: KernelId, run: (link: KernelLink) => Promise<T>): Promise<T>
  /** Claims inline display of an App install's failure while a surface (such as Store) is showing it, suppressing a duplicate popup until released. */
  claimInstallFailure?(kernelId: KernelId, requestId: string): () => void
  /** Marks an App install failure as already shown inline so a late poll does not raise a duplicate popup. */
  acknowledgeInstallFailure?(kernelId: KernelId, requestId: string): void
  dismissInstallFailure(requestId: string): void
  /** Ends every read of an install that is still being followed; the page is going away. */
  close(): void
  /** Refuses a prompt without a passkey; rejects when the kernel did not confirm it. */
  decline(sessionId: string, interactionId: string, kernelId?: KernelId): Promise<void>
  /** Follows a kernel's prompts until the returned release; several users of one kernel share its link. */
  retain(kernelId: KernelId): () => void
  /** Wakes a followed kernel immediately (for example after unlocking its device screen) so room_list and passkey prompts resume without waiting for retry backoff. */
  wake(kernelId: KernelId): void
  /** Brings a prompt's popup forward; false when no followed kernel sent it. */
  show(sessionId: string, interactionId: string, kernelId?: KernelId): boolean
}

export interface PasskeyHubDeps {
  readonly openLink: (kernelId: KernelId) => KernelLink
  readonly retryPolicy?: (kernelId: KernelId) => KernelRetryPolicy
  readonly userAppViews?: () => boolean
  readonly retryDelaysMs?: readonly number[]
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

const defaultRetryDelaysMs = [2_000, 4_000, 8_000, 10_000] as const
const defaultSchedule = (run: () => void, delayMs: number) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) }

interface Followed {
  readonly policy: KernelRetryPolicy | undefined
  stopPolicy: () => void
  users: number
  link: KernelLink | null
  stop: (() => void) | null
  failures: number
  cancelRetry: (() => void) | null
}

export function createPasskeyHub(deps: PasskeyHubDeps): PasskeyHub {
  const retryDelays = deps.retryDelaysMs ?? defaultRetryDelaysMs
  const schedule = deps.schedule ?? defaultSchedule
  const state = createStore<PasskeyPopupState>({ entries: [], focus: null })
  const installFailures = createStore<readonly AppInstallFailure[]>([])
  // Install cards this client has shown, and the installs it already follows; a card that goes away unanswered here was answered by another client.
  const shownInstalls = new Map<string, { readonly kernelId: KernelId; readonly prompt: PasskeyPrompt }>()
  // An install is one request on one kernel: two kernels can use the same request id, so everything about an install is keyed by both.
  const installKey = (kernelId: KernelId, requestId: string) => `${kernelId}\n${requestId}`
  const followedRequests = new Map<string, () => void>()
  // Installs whose failure was already told to the owner: an observer can finish before this client's own answer follows the same install.
  const toldFailures = new Set<string>()
  let closed = false
  const registry = new PasskeyPromptRegistry(next => { state.update(() => next); watchInstalls(next.entries) }, deps.userAppViews, {})
  // `stop` is null while no link follows the kernel: a link whose connection failed is dropped and replaced by a fresh one, on a timer while a Room still retains the kernel and at once when another Room retains it.
  const followed = new Map<KernelId, Followed>()
  const minimumDelay = (entry: Followed) => entry.policy ? entry.policy.delay() : 0
  const retry = (kernelId: KernelId, entry: Followed) => {
    const minimum = minimumDelay(entry)
    if (minimum === null || followed.get(kernelId) !== entry || entry.cancelRetry || entry.stop) return
    const delay = Math.max(minimum, retryDelays[Math.min(entry.failures++, retryDelays.length - 1)] ?? 10_000)
    entry.cancelRetry = schedule(() => {
      entry.cancelRetry = null
      const currentMinimum = minimumDelay(entry)
      if (currentMinimum === null || followed.get(kernelId) !== entry || entry.stop) return
      if (currentMinimum > delay) { retry(kernelId, entry); return }
      connect(kernelId, entry)
    }, delay)
  }
  const connect = (kernelId: KernelId, entry: Followed) => {
    if (minimumDelay(entry) === null) return
    const link = deps.openLink(kernelId)
    const stopRegistry = registry.bind(promptClient(link), kernelId)
    let stopStatus = () => {}
    const stop = () => {
      if (entry.link === link) entry.link = null
      stopStatus()
      stopRegistry()
      void link.close()
    }
    entry.link = link
    entry.stop = stop
    const onStatus = (status: KernelLinkStatus) => {
      if (entry.stop !== stop || (status.state !== "unreachable" && status.state !== "access-expired")) return
      entry.stop = null
      stop()
      retry(kernelId, entry)
    }
    stopStatus = link.onStatus(onStatus)
    onStatus(link.status())
    if (entry.stop !== stop) return
    // The kernel sends its pending prompts on each subscription, so a link that only follows prompts subscribes to the Room list.
    link.watchRoomList().then(() => { if (entry.stop === stop) { entry.failures = 0 } }, () => {
      if (entry.stop !== stop) return
      entry.stop = null
      stop()
      retry(kernelId, entry)
    })
  }
  const followedInstalls = new Set<() => void>()
  const claimedInstallFailures = new Map<string, number>()
  const deferredInstallFailures = new Map<string, AppInstallFailure>()
  function watchInstalls(entries: readonly PasskeyPopupEntry[]) {
    if (closed) return
    const present = new Set<string>()
    for (const entry of entries) {
      if (entry.prompt.kind !== "app_install" || !entry.prompt.appInstall || !entry.origin) continue
      present.add(entry.key)
      shownInstalls.set(entry.key, { kernelId: entry.origin as KernelId, prompt: entry.prompt })
    }
    for (const [key, shown] of [...shownInstalls]) {
      if (present.has(key)) continue
      shownInstalls.delete(key)
      followInstall(shown.kernelId, shown.prompt, undefined, false)
    }
  }
  const followInstall = (
    kernelId: KernelId,
    prompt: PasskeyPrompt,
    afterInstall?: AfterAppInstall,
    answeredHere = true,
    displayName?: string,
  ) => {
    const install = prompt.appInstall
    if (!install) return
    // The card can go away before this client's own answer is sent on, so a watch of it may already run: the answer's follow replaces it.
    const key = installKey(kernelId, install.requestId)
    const following = followedRequests.get(key)
    if (following) { if (!answeredHere) return; following() }
    let link: KernelLink | null = null
    let cancelNext = () => {}
    let ended = false
    const finish = () => { ended = true; followedInstalls.delete(stop); if (followedRequests.get(key) === stop) followedRequests.delete(key); if (link) void link.close().catch(() => undefined) }
    const stop = () => { if (ended) return; cancelNext(); finish() }
    followedInstalls.add(stop)
    followedRequests.set(key, stop)
    void import("@chariox/terminal-domain/passkeys/app-install-follow").then(({ runAppInstallFollow }) => {
      if (ended) return
      link = deps.openLink(kernelId)
      runAppInstallFollow({
        link,
        key,
        install,
        displayName,
        afterInstall,
        answeredHere,
        schedule,
        isEnded: () => ended,
        setCancelNext: cancel => { cancelNext = cancel },
        onFinish: finish,
        onFailure: failure => {
          if (claimedInstallFailures.has(failure.requestId)) {
            deferredInstallFailures.set(failure.requestId, failure)
            return
          }
          installFailures.update(known => [...known, failure])
        },
        onFailedCode: (requestId, code) => reportUiError("app-install", `${requestId} failed: ${code ?? "no reason"}`),
        toldFailures,
      })
    }, () => finish())
  }
  return {
    state,
    installFailures,
    followInstall: (kernelId, prompt, afterInstall, displayName) => followInstall(kernelId, prompt, afterInstall, true, displayName),
    async withKernelLink<T>(kernelId: KernelId, run: (link: KernelLink) => Promise<T>): Promise<T> {
      const link = deps.openLink(kernelId)
      try { return await run(link) } finally { void link.close().catch(() => undefined) }
    },
    claimInstallFailure(kernelId, requestId) {
      const key = installKey(kernelId, requestId)
      claimedInstallFailures.set(key, (claimedInstallFailures.get(key) ?? 0) + 1)
      const existing = installFailures.get().find(failure => failure.requestId === key)
      if (existing) deferredInstallFailures.set(key, existing)
      installFailures.update(known => known.filter(failure => failure.requestId !== key))
      let released = false
      return () => {
        if (released) return
        released = true
        const next = (claimedInstallFailures.get(key) ?? 0) - 1
        if (next > 0) {
          claimedInstallFailures.set(key, next)
          return
        }
        claimedInstallFailures.delete(key)
        const deferred = deferredInstallFailures.get(key)
        if (!deferred) return
        deferredInstallFailures.delete(key)
        if (closed) return
        installFailures.update(known => known.some(item => item.requestId === key) ? known : [...known, deferred])
      }
    },
    acknowledgeInstallFailure(kernelId, requestId) {
      const key = installKey(kernelId, requestId)
      toldFailures.add(key)
      deferredInstallFailures.delete(key)
      installFailures.update(known => known.filter(failure => failure.requestId !== key))
    },
    dismissInstallFailure: requestId => {
      deferredInstallFailures.delete(requestId)
      installFailures.update(known => known.filter(failure => failure.requestId !== requestId))
    },
    close: () => {
      closed = true
      deferredInstallFailures.clear()
      for (const stop of [...followedInstalls]) stop()
    },
    show: (sessionId, interactionId, kernelId) => registry.show(sessionId, interactionId, kernelId),
    async decline(sessionId, interactionId, kernelId) {
      const k = passkeyPromptKey({ sessionId, interactionId }, kernelId)
      const entry = state.get().entries.find(p => kernelId ? p.key === k : p.prompt.sessionId === sessionId && p.prompt.interactionId === interactionId)
      if (!entry) throw new Error("The machine no longer holds this decision.")
      await entry.answer(entry.prompt.refuseChoiceId)
    },
    retain(kernelId) {
      let entry = followed.get(kernelId)
      if (!entry) {
        const mine: Followed = { policy: deps.retryPolicy?.(kernelId), stopPolicy: () => {}, users: 0, link: null, stop: null, failures: 0, cancelRetry: null }
        entry = mine
        followed.set(kernelId, mine)
        mine.stopPolicy = mine.policy?.subscribe(() => {
          if (minimumDelay(mine) === null) { mine.cancelRetry?.(); mine.cancelRetry = null }
          else retry(kernelId, mine)
        }) ?? (() => {})
      }
      if (!entry.stop) { entry.cancelRetry?.(); entry.cancelRetry = null; connect(kernelId, entry) }
      entry.users++
      let released = false
      return () => {
        if (released) return
        released = true
        const current = followed.get(kernelId)
        if (!current || --current.users > 0) return
        followed.delete(kernelId)
        current.stopPolicy()
        current.cancelRetry?.()
        current.stop?.()
      }
    },
    wake(kernelId) {
      if (closed) return
      const entry = followed.get(kernelId)
      if (!entry) {
        const link = deps.openLink(kernelId)
        void link.watchRoomList().catch(() => {}).finally(() => { void link.close().catch(() => {}) })
        return
      }
      if (!entry.stop) {
        entry.cancelRetry?.()
        entry.cancelRetry = null
        entry.failures = 0
        connect(kernelId, entry)
        return
      }
      const activeStop = entry.stop
      const activeLink = entry.link
      if (!activeLink) return
      activeLink.watchRoomList().then(() => { if (entry.stop === activeStop) { entry.failures = 0 } }, () => {
        if (entry.stop !== activeStop) return
        entry.stop = null
        activeStop()
        retry(kernelId, entry)
      })
    },
  }
}

/** The part of the classic transport the registry reads, over a kernel link. */
function promptClient(link: KernelLink): PromptClient {
  return {
    onKernelEvent: (handler: (event: KernelEventRecord) => void) => link.onEvent(handler),
    // The hub releases this binding when the link reports a terminal status.
    onClose: () => () => {},
    send: (request: never, options?: never) => link.send(request, options),
    get localDaemonProtocolVersion() { const status = link.status(); return status.state === "ready" ? status.protocol ?? undefined : undefined },
  } as unknown as PromptClient
}
