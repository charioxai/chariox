// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The client carries the person document between the person's kernels: kernels never talk to each other
// about it. With every kernel whose link is ready it runs `SyncPersonDoc` on connect, a moment after a local edit and whenever that
// kernel's `person_doc` resource moves past the sequence it synced. The first sync with a kernel on a page sends no entries: a kernel that
// is not the person's (a shared Room's) answers `not_owner` without having been sent any of the document, and is left alone for the rest of
// the page; one that answers `PersonDocSynced` is the person's, and gets the entries it lacks in the next request. The same resource carries the appearance preview an agent shows on that kernel's open clients; the carrier hands
// it on, and its end (or the kernel's link going) as null.
// Every answer's `missing` goes to the asset carrier (person-asset-carrier.ts), which brings those kernels the person's files.
// Failures are background ones (UI rule 1): the copy keeps what it has, the sync is tried again later, and the reason is logged.
import { PERSON_DOC_NOT_OWNER, readPersonDocResource, readPersonDocSynced, syncPersonDocRequest, type PersonDocPreview, type PersonDocSynced } from "@chariox/kernel-client/person-doc"

import { withheldByDeviceLock, type KernelId, type KernelRequest } from "../platform/kernel-link.js"
import { startPersonAssetCarrier, type CarriedFiles } from "./person-asset-carrier.js"
import type { PersonDocOutgoing } from "./person-doc-copy.js"
import { supportsPersonDoc } from "./person-doc-protocol.js"

/** The person's kernels as the carrier reaches them: the page's live kernel links. */
export interface PersonDocKernels {
  /** The kernels whose link is ready now, with the protocol each reported. */
  ready(): ReadonlyMap<KernelId, number | null>
  onChange(listener: () => void): () => void
  send(kernel: KernelId, request: KernelRequest): Promise<unknown>
  /** Follows the kernel's `person_doc` resource; `moved` gets its data at once and after every change. */
  watch(kernel: KernelId, moved: (data: unknown) => void): () => void
  /** Called when the kernel unlocks or misses events so a sync paused by `device_locked` can resume. */
  onUnlock?(kernel: KernelId, listener: () => void): () => void
}

/** The client's copy as the carrier changes it. Both return null when nobody is signed in. */
export interface CarriedCopy {
  outgoing(kernel: KernelId, firstContact?: boolean): Promise<PersonDocOutgoing | null>
  /** `received`: the answer brought entries this copy did not hold. `hasUnsent`: local entries remain to push to this kernel. */
  synced(kernel: KernelId, upTo: number, synced: PersonDocSynced): Promise<{ readonly kernelReset: boolean; readonly received: boolean; readonly hasUnsent?: boolean } | null>
}

export interface PersonDocCarrier {
  /** A local edit: every ready kernel is synced once edits have paused for `editPauseMs`. */
  edited(): void
  /** A file of the person: from this browser's store, or read from one of the person's linked kernels into it; null when none has it. */
  assetBytes(sha256: string): Promise<Uint8Array<ArrayBuffer> | null>
  close(): void
}

/** How long after a local edit the kernels are synced: a burst of edits goes in one request. */
export const editPauseMs = 300
const retryDelaysMs = [1_000, 2_000, 5_000, 10_000, 30_000]

interface KernelState {
  stopWatch: () => void
  stopUnlock: () => void
  /** The kernel's sequence this page last synced up to; a resource change to it needs no sync. */
  after: number | null
  running: boolean
  again: boolean
  /** True while this kernel withholds `SyncPersonDoc` behind a screen lock; cleared when unlock is announced. */
  locked: boolean
  /** A sequence the kernel's resource reported while a sync was running; another sync follows when it is not the one that sync reached. */
  heard: number | null
  failures: number
  cancelRetry: (() => void) | null
}

export function startPersonDocCarrier(options: {
  readonly kernels: PersonDocKernels
  readonly copy: CarriedCopy
  /** The signed-in person's files in this browser. */
  readonly files: CarriedFiles
  /** The preview a kernel's resource shows now, null when it ends or the kernel is no longer synced. */
  readonly onPreview?: (kernel: KernelId, preview: PersonDocPreview | null) => void
  /** Fires once after the first sync attempt finishes (either an owned kernel synced, or all ready kernels failed/refused/locked). */
  readonly onInitialAttempt?: () => void
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly report?: (message: string, error?: unknown) => void
}): PersonDocCarrier {
  const { kernels, copy } = options
  const schedule = options.schedule ?? ((run, delayMs) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) })
  const report = options.report ?? ((message, error) => { console.debug(`[chariox:person-doc] ${message}`, error ?? "") })
  const linked = new Map<KernelId, KernelState>()
  /** Kernels that answered `not_owner`: not the person's, so not synced again while this page lives. */
  const refused = new Set<KernelId>()
  /** Kernels that answered `PersonDocSynced` on this page: the person's, so a sync sends them entries. */
  const owned = new Set<KernelId>()
  let cancelEdit: (() => void) | null = null
  let closed = false
  let initialSettled = false
  const settleInitial = () => {
    if (initialSettled) return
    initialSettled = true
    options.onInitialAttempt?.()
  }
  const settleIfIdle = () => {
    if (initialSettled) return
    for (const candidate of linked.values()) if (candidate.running) return
    settleInitial()
  }
  const notOwner = (kernel: KernelId) => {
    if (refused.has(kernel)) return
    refused.add(kernel)
    report(`kernel ${kernel} is not the person's: its person document is not synced on this page`)
    drop(kernel)
  }
  const assets = startPersonAssetCarrier({
    send: kernels.send,
    sources: () => [...linked.keys()].filter(kernel => owned.has(kernel)),
    notOwner,
    files: options.files,
    schedule,
    report,
  })

  const sync = async (kernel: KernelId): Promise<void> => {
    const state = linked.get(kernel)
    if (!state || closed) return
    if (state.running) { state.again = true; return }
    state.running = true
    state.cancelRetry?.(); state.cancelRetry = null
    let kernelReset = false
    try {
      const firstContact = !owned.has(kernel)
      const outgoing = await copy.outgoing(kernel, firstContact)
      if (!outgoing) return
      const answer = await kernels.send(kernel, syncPersonDocRequest(outgoing.after, firstContact ? [] : outgoing.entries))
      const synced = readPersonDocSynced((answer as { readonly PersonDocSynced?: unknown } | null)?.PersonDocSynced)
      // Mark the kernel owned as soon as PersonDocSynced succeeds so immediate asset reads (e.g. a custom background painted on first contact) see it as a source.
      owned.add(kernel)
      // Nothing was sent on first contact, so the kernel's cursor keeps what it had been sent (upTo 0 moves it nowhere).
      const result = await copy.synced(kernel, firstContact ? 0 : outgoing.upTo, synced)
      settleInitial()
      if (firstContact && (outgoing.entries.length > 0 || result?.hasUnsent === true)) state.again = true
      state.failures = 0
      state.locked = false
      state.after = synced.sequence
      kernelReset = result?.kernelReset === true
      if (kernelReset) report(`kernel ${kernel} lost its copy of the person document; it gets this one again`)
      if (linked.get(kernel) === state) assets.missing(kernel, synced.missing)
      // What one kernel had goes on to the others: kernels never sync with each other.
      if (result?.received) for (const other of linked.keys()) if (other !== kernel) void sync(other)
    } catch (error) {
      if ((error as { readonly code?: unknown } | null)?.code === PERSON_DOC_NOT_OWNER) { notOwner(kernel); return }
      if (withheldByDeviceLock(error)) {
        // The kernel withholds person_doc sync while its screen is locked; unlock announces missed events and resumes it.
        state.failures = 0
        if (!state.again) state.locked = true
        return
      }
      report(`the person document was not synced with kernel ${kernel}`, error)
      if (linked.get(kernel) === state) state.cancelRetry = schedule(() => { state.cancelRetry = null; void sync(kernel) }, retryDelaysMs[Math.min(state.failures++, retryDelaysMs.length - 1)]!)
    } finally {
      state.running = false
      settleIfIdle()
      const missed = state.heard !== null && state.heard !== state.after
      state.heard = null
      if (linked.get(kernel) === state && !state.locked && (state.again || kernelReset || missed)) { state.again = false; void sync(kernel) }
    }
  }

  const drop = (kernel: KernelId) => {
    const state = linked.get(kernel)
    if (!state) return
    linked.delete(kernel)
    assets.dropped(kernel)
    state.cancelRetry?.()
    state.stopWatch()
    state.stopUnlock()
    options.onPreview?.(kernel, null)
  }

  const follow = () => {
    if (closed) return
    const ready = kernels.ready()
    for (const kernel of [...linked.keys()]) if (!ready.has(kernel)) drop(kernel)
    let startedAny = false
    for (const [kernel, protocol] of ready) {
      if (linked.has(kernel) || refused.has(kernel) || !supportsPersonDoc(protocol)) continue
      startedAny = true
      const state: KernelState = { stopWatch: () => {}, stopUnlock: () => {}, after: null, running: false, again: false, locked: false, heard: null, failures: 0, cancelRetry: null }
      linked.set(kernel, state)
      // On connect; then each time the kernel's copy moves past what this page synced.
      void sync(kernel)
      state.stopUnlock = kernels.onUnlock?.(kernel, () => {
        if (linked.get(kernel) !== state) return
        state.locked = false
        if (state.running) state.again = true
        else void sync(kernel)
      }) ?? (() => {})
      state.stopWatch = kernels.watch(kernel, data => {
        let sequence: number
        try {
          const resource = readPersonDocResource(data)
          options.onPreview?.(kernel, resource.preview)
          sequence = resource.sequence
        } catch (error) { report(`kernel ${kernel} sent a person_doc resource this page does not read`, error); return }
        if (sequence === state.after) return
        if (state.running) state.heard = sequence
        else void sync(kernel)
      })
    }
    // If kernels are ready but none supports person_doc (older kernel) and nothing is syncing, don't wait for a timeout.
    if (ready.size > 0 && !startedAny) settleIfIdle()
  }
  const stopKernels = kernels.onChange(follow)
  follow()

  return {
    edited() {
      cancelEdit?.()
      cancelEdit = schedule(() => {
        cancelEdit = null
        for (const [kernel, state] of linked) if (!state.locked) void sync(kernel)
      }, editPauseMs)
    },
    assetBytes: sha256 => assets.bytes(sha256),
    close() {
      closed = true
      settleInitial()
      assets.close()
      stopKernels()
      cancelEdit?.(); cancelEdit = null
      for (const kernel of [...linked.keys()]) drop(kernel)
    },
  }
}
