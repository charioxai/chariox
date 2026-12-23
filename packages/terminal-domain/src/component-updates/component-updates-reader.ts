// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Reads one kernel's Software Update lines and follows its `component_updates_changed` pushes. A read that fails is read again on a growing
// pause while the link is up; what was shown stays until a read or a push replaces it.
import { announcesMissedEvents, type KernelEventRecord, type KernelLink } from "../platform/kernel-link.js"
import { boundedSend } from "../navigator/bounded-send.js"
import { listComponentUpdatesRequest, readComponentUpdates, readComponentUpdatesChanged, applyComponentUpdateRequest, type ComponentUpdateEntry } from "./component-updates.js"

export interface ComponentUpdatesReaderDeps {
  readonly link: KernelLink
  readonly schedule: (run: () => void, delayMs: number) => () => void
  /** Pauses between reads that failed; the last repeats. */
  readonly retryDelaysMs: readonly number[]
  readonly apply: (entries: readonly ComponentUpdateEntry[]) => void
  /** A read that failed, for the log: the view keeps what it shows. */
  readonly failed: (error: unknown) => void
}

export interface ComponentUpdatesReader {
  /** Asks the kernel to look for new releases now; a check already on its way is not asked again. */
  check(): void
  /** Installs the release the person saw; resolves once the kernel answered with its list, which is applied. */
  apply(installId: string, expectedAvailableVersion: string): Promise<void>
  stop(): void
}

const unknownShape = () => new Error("The Software Update list came back in an unknown shape.")

function sameEntry(a: ComponentUpdateEntry, b: ComponentUpdateEntry): boolean {
  return a.installId === b.installId
    && a.machineId === b.machineId
    && a.componentId === b.componentId
    && a.installedVersion === b.installedVersion
    && a.availableVersion === b.availableVersion
    && a.status === b.status
    && a.manualInstruction === b.manualInstruction
    && a.failure === b.failure
    && a.revision === b.revision
    && a.servingKernelIds.length === b.servingKernelIds.length
    && a.servingKernelIds.every((id, index) => id === b.servingKernelIds[index])
}

export function startComponentUpdatesReader(deps: ComponentUpdatesReaderDeps): ComponentUpdatesReader {
  const send = boundedSend(deps.link, deps.schedule)
  let stopped = false, reading = false, checking = false, failures = 0
  let cancelRetry: (() => void) | null = null
  /** Counts what the kernel pushed; an answer to a list/check sent before the latest push is older than it and is dropped. */
  let pushed = 0
  /** Highest known revision per install on this kernel, so late Apply answers or out-of-order Update all responses never regress newer state. */
  let latest = new Map<string, ComponentUpdateEntry>()
  let hasReported = false
  const merge = (entries: readonly ComponentUpdateEntry[], authoritative: boolean) => {
    const next = authoritative ? new Map<string, ComponentUpdateEntry>() : new Map(latest)
    for (const entry of entries) {
      const known = latest.get(entry.installId)
      next.set(entry.installId, known && known.revision > entry.revision ? known : entry)
    }
    const unchanged = hasReported
      && next.size === latest.size
      && [...next.entries()].every(([id, entry]) => {
        const previous = latest.get(id)
        return previous !== undefined && sameEntry(previous, entry)
      })
    if (unchanged) return
    latest = next
    hasReported = true
    deps.apply([...latest.values()])
  }
  const ask = async (checkNow: boolean) => {
    const askedAt = pushed
    const entries = readComponentUpdates(await send<Record<string, unknown>>(listComponentUpdatesRequest(checkNow)))
    if (!entries) throw unknownShape()
    if (!stopped && pushed === askedAt) merge(entries, true)
  }
  const read = () => {
    if (stopped || reading || deps.link.status().state !== "ready") return
    cancelRetry?.(); cancelRetry = null
    reading = true
    ask(false).then(() => { reading = false; failures = 0 }, (error: unknown) => {
      reading = false
      if (stopped) return
      deps.failed(error)
      const pause = deps.retryDelaysMs[Math.min(failures++, deps.retryDelaysMs.length - 1)] ?? 10_000
      cancelRetry = deps.schedule(() => { cancelRetry = null; read() }, pause)
    })
  }
  const hear = (event: KernelEventRecord) => {
    const entries = readComponentUpdatesChanged(event)
    if (entries) { pushed++; merge(entries, true); return }
    if (announcesMissedEvents(event)) read()
  }
  const stopEvents = deps.link.onEvent(hear)
  const stopStatus = deps.link.onStatus(status => { if (status.state === "ready") read() })
  read()
  return {
    check() {
      if (stopped || checking || deps.link.status().state !== "ready") return
      checking = true
      ask(true).catch(deps.failed).finally(() => { checking = false })
    },
    async apply(installId, expectedAvailableVersion) {
      const entries = readComponentUpdates(await send<Record<string, unknown>>(applyComponentUpdateRequest(installId, expectedAvailableVersion)))
      if (!entries) throw unknownShape()
      if (!stopped) merge(entries, false)
    },
    stop() { stopped = true; stopEvents(); stopStatus(); cancelRetry?.(); cancelRetry = null },
  }
}
