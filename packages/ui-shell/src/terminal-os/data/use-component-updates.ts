// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Software Update over the person's own machines (row 989): every connected kernel new enough for it reports its installs and pushes
// each change; the lines merge every kernel's report and stay as last reported while a kernel is away or the page reloads.
import { useCallback, useEffect, useMemo, useRef, useState } from "react"
import {
  componentUpdatesResource, componentUpdatesView, kernelForInstall, kernelLinkRetryDelaysMs, startComponentUpdatesReader, supportsComponentUpdates,
  type ClientStorage, type ClientStorageKey, type ComponentUpdateLine, type ComponentUpdatesReader, type ComponentUpdatesView, type KernelId, type KernelLink, type Navigator, type OutlineKernel,
} from "@chariox/terminal-domain"

import { reportBackgroundReadError } from "../ui-error.js"
import { useProviderRegistry } from "../use-provider-registry.js"
import { useKeyedAction } from "./use-action.js"
import { useDataStore } from "./data-context.js"
import { useHolders } from "./use-resource.js"

/** Where this page's Update of a line stands until the kernel's list says more: on its way, or not taken by the machine. */
export type ApplyOutcome = "sending" | "unsent"

export interface ComponentUpdates {
  readonly view: ComponentUpdatesView
  /** Some machine of the person reports its installs, now or remembered. */
  readonly reported: boolean
  /** Distinct own machines known to this client (used to decide whether "Update all machines" is offered). */
  readonly ownMachinesCount: number
  /** Maps a selected kernel to its machine id (falling back to the kernel's reported entries or its own id). */
  readonly machineIdForKernel: (kernelId: KernelId | null) => string | null
  /** Whether the selected machine (all of its currently connected capable kernels, and at least one report) has answered. */
  readonly reportedForMachine: (machineId: string | null) => boolean
  /** Whether a connected capable kernel on the selected machine has been asked and has not yet answered. */
  readonly pendingForMachine: (machineId: string | null) => boolean
  /** Waiting update count for one selected kernel's machine (0 when that kernel has no machine reporting; all machines only when no kernel is asked about). */
  readonly countForKernel: (kernelId: KernelId | null) => number
  /** Whether a Chariox update is actually available to install on the given kernel's machine. */
  readonly hasCharioxUpdateForKernel?: (kernelId: KernelId | null) => boolean
  readonly outcomes: ReadonlyMap<string, ApplyOutcome>
  /** Asks every connected kernel to look for new releases now (Software Update opened). */
  readonly check: () => void
  /** Installs each line's release on one kernel that serves the install; a line already on its way is not sent again. */
  readonly apply: (lines: readonly ComponentUpdateLine[]) => void
  /** Skips this exact available version for the install so it leaves the badge and waiting list until a newer release arrives. */
  readonly skip: (line: ComponentUpdateLine) => void
}

const skippedUpdatesKey: ClientStorageKey<ReadonlyMap<string, string>> = {
  name: "chariox:skipped-component-updates:v1",
  parse(raw) {
    try {
      const parsed = JSON.parse(raw) as unknown
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return undefined
      const entries: [string, string][] = []
      for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
        if (typeof value === "string" && value.length > 0) entries.push([key, value])
      }
      return new Map(entries)
    } catch {
      return undefined
    }
  },
  serialize(value) {
    return JSON.stringify(Object.fromEntries(value))
  },
}

function readSkipped(storage?: ClientStorage): ReadonlyMap<string, string> {
  return storage?.read(skippedUpdatesKey) ?? new Map()
}

function writeSkipped(storage: ClientStorage | undefined, skipped: ReadonlyMap<string, string>): void {
  storage?.write(skippedUpdatesKey, skipped)
}

const schedule = (run: () => void, delayMs: number) => { const timer = setTimeout(run, delayMs); return () => clearTimeout(timer) }
const pendingLimitMs = 15_000

/** The lines without the releases the person skipped. A machine that can no longer save lists a skipped Chariox again: it is the way out (row 2135). */
export const withoutSkipped = (lines: readonly ComponentUpdateLine[], skipped: ReadonlyMap<string, string>, notSaving: ReadonlySet<string>): readonly ComponentUpdateLine[] =>
  lines.filter(({ entry, reportedBy }) => entry.availableVersion === null || skipped.get(entry.installId) !== entry.availableVersion
    || entry.componentId === "chariox" && [reportedBy, ...entry.servingKernelIds].some(id => notSaving.has(id)))

const allSaving: ReadonlySet<string> = new Set()

export function useComponentUpdates(navigator: Navigator, outline: readonly OutlineKernel[], storage?: ClientStorage, notSaving: ReadonlySet<string> = allSaving): ComponentUpdates {
  const store = useDataStore()
  const registry = useProviderRegistry()
  const remembered = useHolders(componentUpdatesResource)
  // The requests are the owner's: a machine another account shared with the person is not asked and not shown.
  const own = useMemo(() => outline.filter(kernel => !kernel.shared), [outline])
  const askedIds = useMemo(
    () => own.filter(kernel => kernel.connectivity.state === "connected" && supportsComponentUpdates(kernel.connectivity.protocol)).map(kernel => kernel.id),
    [own],
  )
  const asked = askedIds.join("\n")
  const [failedKernels, setFailedKernels] = useState<ReadonlySet<KernelId>>(() => new Set())
  // One reader per asked kernel for as long as it is asked: a kernel that connects starts its own, and the others keep theirs.
  const readers = useRef(new Map<KernelId, { readonly reader: ComponentUpdatesReader; readonly link: KernelLink; stopPendingTimer: (() => void) | null }>())
  useEffect(() => {
    const held = readers.current
    return () => { for (const { reader, link, stopPendingTimer } of held.values()) { stopPendingTimer?.(); reader.stop(); void link.close() } held.clear() }
  }, [navigator, store])
  useEffect(() => {
    const wanted = new Set(asked.split("\n").filter(Boolean) as KernelId[])
    for (const [kernelId, { reader, link, stopPendingTimer }] of readers.current) if (!wanted.has(kernelId)) { stopPendingTimer?.(); reader.stop(); void link.close(); readers.current.delete(kernelId) }
    setFailedKernels(current => {
      let changed = false
      for (const kernelId of current) if (!wanted.has(kernelId)) changed = true
      if (!changed) return current
      return new Set([...current].filter(kernelId => wanted.has(kernelId)))
    })
    for (const kernelId of wanted) {
      if (readers.current.has(kernelId)) continue
      const link = navigator.openViewLink(kernelId)
      const clearTimer = () => {
        const entry = readers.current.get(kernelId)
        if (!entry?.stopPendingTimer) return
        entry.stopPendingTimer()
        entry.stopPendingTimer = null
      }
      const entry = {
        link,
        stopPendingTimer: null as (() => void) | null,
        reader: startComponentUpdatesReader({
          link, schedule, retryDelaysMs: kernelLinkRetryDelaysMs,
          apply: entries => {
            clearTimer()
            setFailedKernels(current => {
              if (!current.has(kernelId)) return current
              const next = new Set(current)
              next.delete(kernelId)
              return next
            })
            store.put(componentUpdatesResource, kernelId, undefined, entries)
          },
          failed: error => {
            clearTimer()
            setFailedKernels(current => current.has(kernelId) ? current : new Set([...current, kernelId]))
            reportBackgroundReadError("software-update.read", error)
          },
        }),
      }
      // Match the reader's 15 s request bound so a connected machine whose own view link never becomes ready stops spinning.
      entry.stopPendingTimer = schedule(() => {
        entry.stopPendingTimer = null
        setFailedKernels(current => current.has(kernelId) ? current : new Set([...current, kernelId]))
      }, pendingLimitMs)
      readers.current.set(kernelId, entry)
    }
  }, [navigator, store, asked])
  const [outcomes, setOutcomes] = useState<ReadonlyMap<string, ApplyOutcome>>(new Map())
  const [skipped, setSkipped] = useState<ReadonlyMap<string, string>>(() => readSkipped(storage))
  const listsByKernel = useMemo(
    () => new Map(remembered.flatMap(holder => holder.kernel ? [[holder.kernel, holder.data] as const] : [])),
    [remembered],
  )
  const view = useMemo(() => {
    const base = componentUpdatesView(listsByKernel, own.map(kernel => ({ id: kernel.id, name: kernel.name, machineName: kernel.machineName })))
    const visibleLines = withoutSkipped(base.lines, skipped, notSaving)
    const visibleMachineIds = new Set(visibleLines.map(line => line.entry.machineId))
    const machines = visibleLines.length === base.lines.length ? base.machines : base.machines.filter(machine => visibleMachineIds.has(machine.machineId))
    const count = visibleLines.filter(line => line.entry.status !== "applying" && outcomes.get(line.entry.installId) !== "sending").length
    return visibleLines.length === base.lines.length && count === base.count ? base : { lines: visibleLines, machines, count }
  }, [listsByKernel, own, outcomes, skipped, notSaving, registry])

  const kernelMachineMap = useMemo(() => {
    const map = new Map<KernelId, string>()
    for (const kernel of own) {
      const fromEntries = listsByKernel.get(kernel.id)?.[0]?.machineId ?? null
      const resolved = fromEntries ?? kernel.id
      map.set(kernel.id, resolved)
    }
    return map
  }, [own, listsByKernel])

  const ownMachinesCount = useMemo(() => new Set(kernelMachineMap.values()).size, [kernelMachineMap])

  const machineIdForKernel = useCallback((kernelId: KernelId | null): string | null => {
    if (!kernelId) return null
    return kernelMachineMap.get(kernelId) ?? null
  }, [kernelMachineMap])

  // Only report "up to date" once at least one own machine has actually answered (or is remembered)
  // AND every currently-connected capable kernel has answered, so a slow or failed first read never claims up to date.
  const reportedKernels = useMemo(
    () => new Set(remembered.flatMap(holder => (holder.kernel ? [holder.kernel] : []))),
    [remembered],
  )
  const reported = own.some(kernel => reportedKernels.has(kernel.id))
    && askedIds.every(kernelId => reportedKernels.has(kernelId))

  const reportedForMachine = useCallback((machineId: string | null): boolean => {
    if (!machineId) return reported
    const machineKernels = own.filter(kernel => kernelMachineMap.get(kernel.id) === machineId)
    if (machineKernels.length === 0) return false
    const askedOnMachine = machineKernels.filter(kernel => askedIds.includes(kernel.id)).map(kernel => kernel.id)
    return machineKernels.some(kernel => reportedKernels.has(kernel.id))
      && askedOnMachine.every(kernelId => reportedKernels.has(kernelId))
  }, [own, kernelMachineMap, askedIds, reportedKernels, reported])

  const pendingForMachine = useCallback((machineId: string | null): boolean => {
    const isPending = (kernelId: KernelId) => !reportedKernels.has(kernelId) && !failedKernels.has(kernelId)
    if (!machineId) return askedIds.some(isPending)
    const machineKernels = own.filter(kernel => kernelMachineMap.get(kernel.id) === machineId)
    return machineKernels.some(kernel => askedIds.includes(kernel.id) && isPending(kernel.id))
  }, [own, kernelMachineMap, askedIds, reportedKernels, failedKernels])

  const countForKernel = useCallback((kernelId: KernelId | null): number => {
    if (kernelId === null) return view.count
    const machineId = machineIdForKernel(kernelId)
    if (!machineId) return 0
    return view.lines.filter(line =>
      line.entry.machineId === machineId
      && line.entry.status !== "applying"
      && outcomes.get(line.entry.installId) !== "sending",
    ).length
  }, [machineIdForKernel, view, outcomes])

  const hasCharioxUpdateForKernel = useCallback((kernelId: KernelId | null): boolean => {
    if (!kernelId) return false
    const machineId = machineIdForKernel(kernelId)
    if (!machineId) return false
    return view.lines.some(line =>
      line.entry.machineId === machineId
      && line.entry.componentId === "chariox"
      && line.entry.availableVersion !== null
      && line.entry.status !== "applying"
      && outcomes.get(line.entry.installId) !== "sending",
    )
  }, [machineIdForKernel, view, outcomes])

  const send = useKeyedAction<[ComponentUpdateLine]>("software-update.apply", line => line.entry.installId, async line => {
    const kernelId = kernelForInstall(line, new Set(readers.current.keys()))
    const version = line.entry.availableVersion
    if (!kernelId || !version) throw new Error("No connected machine serves this install. Update it again once the machine is back.")
    await readers.current.get(kernelId)!.reader.apply(line.entry.installId, version)
  })
  const sendRunRef = useRef(send.run)
  sendRunRef.current = send.run
  const inFlight = useRef(new Set<string>())
  const mark = useCallback((installId: string, outcome: ApplyOutcome | null) => setOutcomes(current => {
    const next = new Map(current)
    if (outcome) next.set(installId, outcome); else next.delete(installId)
    return next
  }), [])
  const apply = useCallback((lines: readonly ComponentUpdateLine[]) => {
    for (const line of lines) {
      const installId = line.entry.installId
      if (inFlight.current.has(installId)) continue
      inFlight.current.add(installId)
      mark(installId, "sending")
      void sendRunRef.current(line).then(sent => { inFlight.current.delete(installId); mark(installId, sent ? null : "unsent") })
    }
  }, [mark])
  const skip = useCallback((line: ComponentUpdateLine) => {
    const version = line.entry.availableVersion
    if (!version) return
    setSkipped(current => {
      if (current.get(line.entry.installId) === version) return current
      const next = new Map(current)
      next.set(line.entry.installId, version)
      writeSkipped(storage, next)
      return next
    })
  }, [storage])
  const check = useCallback(() => { for (const { reader } of readers.current.values()) reader.check() }, [])
  return useMemo(
    () => ({ view, reported, ownMachinesCount, machineIdForKernel, reportedForMachine, pendingForMachine, countForKernel, hasCharioxUpdateForKernel, outcomes, check, apply, skip }),
    [view, reported, ownMachinesCount, machineIdForKernel, reportedForMachine, pendingForMachine, countForKernel, hasCharioxUpdateForKernel, outcomes, check, apply, skip],
  )
}
