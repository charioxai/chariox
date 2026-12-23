// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel resource feed (OSS docs/PROTOCOL.md §4.1.1) on one kernel: the views name the resources they show and the
// revision of the copy they hold; the kernel answers each and pushes every later change. Nothing here polls.
import { kernelResourcesSentinel, type KernelEventRecord, type KernelLink, type KernelResourceWatch } from "../platform/kernel-link.js"

export type FeedParams = Readonly<Record<string, unknown>>

export interface FeedWatcher {
  /** The store discarded its copy. A sibling watch may still hold data from before the loss. */
  readonly requireFresh?: boolean
  /** New data from the kernel, with its revision. */
  readonly snapshot: (data: unknown, revision: string) => void
  /** The kernel confirmed the copy this client holds. */
  readonly unchanged?: (revision: string) => void
  /** The kernel refused this watch (for example, an ended call/conversation or a locked device). */
  readonly refused?: (refusal: { readonly code: string; readonly message: string }) => void
}

interface Watched {
  readonly resource: string
  readonly params: FeedParams
  readonly watchers: Set<FeedWatcher>
  revision: string | null
  data: { readonly value: unknown } | null
  needsSnapshot: boolean
  /** The kernel has answered this watch: `revision` is its word, not only the revision a view remembered. */
  answered: boolean
}

export interface KernelResourceFeed {
  /** Watches `resource` until the returned stop runs; `knownRevision` is the revision of the copy remembered from an earlier visit. */
  watch(resource: string, params: FeedParams, watcher: FeedWatcher, knownRevision?: string | null): () => void
  /** The link this kernel's feed runs on now; a new link of the same kernel gets the whole watch set. */
  attach(link: KernelLink): void
  detach(): void
}

interface ResourceChanged {
  readonly resource: string
  readonly params?: FeedParams
  readonly revision: string
  readonly body: { readonly unchanged?: object; readonly snapshot?: { readonly data: unknown } }
}

const retryDelaysMs = [1_000, 2_000, 5_000, 10_000]
// A refused watch is asked for again with growing gaps for as long as the page stays open.
const refusedDelaysMs = [...retryDelaysMs, 20_000]
// The kernel could not read the resource just now. Every other refusal (no right to it, unknown, ended) stays the same when asked
// again, and a locked device's watches are sent again when its link resumes.
const passingRefusals: ReadonlySet<string> = new Set(["local_transport_error", "storage_full", "too_many_open_files"])

const hasOwn = Object.prototype.hasOwnProperty

export function feedKey(resource: string, params: FeedParams): string {
  let firstKey: string | undefined
  let count = 0
  for (const name in params) {
    if (!hasOwn.call(params, name)) continue
    count += 1
    if (count === 1) firstKey = name
    else break
  }
  if (count === 0) return JSON.stringify([resource, []])
  if (count === 1) return JSON.stringify([resource, [[firstKey!, params[firstKey!]]]])
  return JSON.stringify([resource, Object.keys(params).sort().map(name => [name, params[name]])])
}

export function startKernelResourceFeed(options: {
  readonly schedule?: (run: () => void, delayMs: number) => () => void
  readonly report?: (message: string, error?: unknown) => void
} = {}): KernelResourceFeed {
  const schedule = options.schedule ?? ((run, delayMs) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) })
  const report = options.report ?? ((message, error) => { console.debug(`[chariox:feed] ${message}`, error ?? "") })
  const watched = new Map<string, Watched>()
  let link: KernelLink | null = null
  let stopLink: (() => void) | null = null
  let sending = false, again = false, queued = false, failures = 0, refusals = 0, refusalRetryFired = false
  let cancelRetry: (() => void) | null = null
  const resendAfter = (delayMs: number, isRefusalRetry = false) => {
    cancelRetry?.()
    cancelRetry = schedule(() => {
      cancelRetry = null
      if (isRefusalRetry) refusalRetryFired = true
      resend()
    }, delayMs)
  }

  const send = async () => {
    const current = link
    if (!current || current.status().state !== "ready") return
    if (sending) { again = true; return }
    sending = true
    const isRefusalRetry = refusalRetryFired
    refusalRetryFired = false
    cancelRetry?.(); cancelRetry = null
    const watches: KernelResourceWatch[] = []
    for (const entry of watched.values()) watches.push({ resource: entry.resource, params: entry.params, known_revision: entry.needsSnapshot ? null : entry.revision })
    try {
      const refused = await current.watchResources(watches)
      failures = 0
      let passing = false
      for (const refusal of refused) {
        report(`the machine refused to watch ${refusal.resource}: ${refusal.code} ${refusal.message}`)
        const params = refusal.params && typeof refusal.params === "object" && !Array.isArray(refusal.params)
          ? refusal.params as FeedParams
          : {}
        const entry = watched.get(feedKey(refusal.resource, params))
        if (!entry) continue
        if (passingRefusals.has(refusal.code)) passing = true
        for (const watcher of [...entry.watchers]) {
          watcher.refused?.({ code: refusal.code, message: refusal.message })
        }
      }
      if (!passing) refusals = 0
      else if (link === current) {
        if (isRefusalRetry) refusals = Math.min(refusals + 1, refusedDelaysMs.length - 1)
        resendAfter(refusedDelaysMs[refusals]!, true)
      }
    } catch (error) {
      // The views keep what they show; the set is sent again after a pause, or at once when the link comes back.
      report("the watch set was not accepted", error)
      if (link === current) resendAfter(retryDelaysMs[Math.min(failures++, retryDelaysMs.length - 1)]!)
    } finally {
      sending = false
      if (again) { again = false; resend() }
    }
  }
  const resend = () => {
    if (queued) return
    queued = true
    queueMicrotask(() => { queued = false; void send() })
  }

  const hear = (event: KernelEventRecord) => {
    if (event.event === "transport_resumed" && (event as { readonly session_id?: unknown }).session_id === kernelResourcesSentinel) { refusals = 0; resend(); return }
    // The transport gave the feed's subscription up: sending the set opens a new one.
    if (event.event === "transport_subscription_dropped" && (event as { readonly session_id?: unknown }).session_id === kernelResourcesSentinel) {
      if (watched.size > 0 && link) resendAfter(refusedDelaysMs[Math.min(failures++, refusedDelaysMs.length - 1)]!)
      return
    }
    if (event.event !== "kernel_resource_changed") return
    const change = event as unknown as ResourceChanged
    const entry = watched.get(feedKey(change.resource, change.params ?? {}))
    if (!entry || typeof change.revision !== "string") return
    if (change.body?.snapshot) {
      entry.revision = change.revision
      entry.data = { value: change.body.snapshot.data }
      entry.needsSnapshot = false
      entry.answered = true
      if (entry.watchers.size === 1) {
        for (const watcher of entry.watchers) { watcher.snapshot(change.body.snapshot.data, change.revision); break }
      } else {
        for (const watcher of [...entry.watchers]) watcher.snapshot(change.body.snapshot.data, change.revision)
      }
    } else {
      if (!entry.needsSnapshot) {
        entry.revision = change.revision
        entry.answered = true
      }
      if (entry.watchers.size === 1) {
        for (const watcher of entry.watchers) { watcher.unchanged?.(change.revision); break }
      } else {
        for (const watcher of [...entry.watchers]) watcher.unchanged?.(change.revision)
      }
    }
  }

  return {
    watch(resource, params, watcher, knownRevision = null) {
      const key = feedKey(resource, params)
      let entry = watched.get(key)
      if (!entry) {
        entry = { resource, params, watchers: new Set(), revision: knownRevision, data: null, needsSnapshot: knownRevision === null, answered: false }
        watched.set(key, entry)
        resend()
      } else if (entry.data && watcher.requireFresh) {
        entry.data = null
        entry.revision = null
        entry.needsSnapshot = true
        resend()
      } else if (entry.data && entry.revision) {
        watcher.snapshot(entry.data.value, entry.revision)
      } else if (!entry.needsSnapshot && knownRevision !== entry.revision) {
        entry.revision = null
        entry.needsSnapshot = true
        entry.answered = false
        resend()
      } else if (entry.answered && entry.revision) {
        // The kernel confirmed the copy the first view remembered and sent no data: a view that joins later hears that same answer.
        watcher.unchanged?.(entry.revision)
      }
      entry.watchers.add(watcher)
      const held = entry
      return () => {
        held.watchers.delete(watcher)
        if (held.watchers.size > 0 || watched.get(key) !== held) return
        watched.delete(key)
        resend()
      }
    },
    attach(next) {
      stopLink?.()
      cancelRetry?.(); cancelRetry = null
      link = next
      failures = 0
      refusals = 0
      refusalRetryFired = false
      const stopEvents = next.onEvent(hear)
      const stopStatus = next.onStatus(status => { if (status.state === "ready") { refusals = 0; resend() } })
      stopLink = () => { stopEvents(); stopStatus() }
      resend()
    },
    detach() {
      stopLink?.(); stopLink = null
      cancelRetry?.(); cancelRetry = null
      failures = 0
      refusals = 0
      refusalRetryFired = false
      link = null
    },
  }
}
