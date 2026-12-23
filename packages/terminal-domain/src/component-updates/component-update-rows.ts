// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The lines Software Update shows: every kernel's report merged into one line per install, machine by machine.
import type { KernelId } from "../platform/kernel-link.js"
import { providerRank } from "../launch/provider-catalog.js"
import { knownComponent, type ComponentUpdateEntry } from "./component-updates.js"

/** A kernel as the merge needs it: its id, name and the machine name the directory gives it. */
export interface ComponentUpdateKernel {
  readonly id: KernelId
  readonly name: string
  readonly machineName: string | null
}

export interface ComponentUpdateLine {
  readonly entry: ComponentUpdateEntry
  /** The kernel whose report this is (the newest of the install's reports). */
  readonly reportedBy: KernelId
  readonly machineName: string
}

export interface ComponentUpdateMachine {
  readonly machineId: string
  readonly name: string
}

export interface ComponentUpdatesView {
  /** Every machine some kernel reports installs of, in the directory's order: the choices of the machine filter. */
  readonly machines: readonly ComponentUpdateMachine[]
  readonly lines: readonly ComponentUpdateLine[]
  /** The lines that wait for the person: an update to install or to try again. */
  readonly count: number
}

/** A line the kernel can install automatically: a newer release, or one whose last install did not finish. */
export const updatable = (entry: ComponentUpdateEntry): boolean => entry.status === "available" || entry.status === "failed"

/** A line with an update waiting for the person: automatic, manual, or failed (not currently applying). */
export const waitingUpdate = (entry: ComponentUpdateEntry): boolean =>
  entry.status === "available" || entry.status === "manual" || entry.status === "failed"

/** Lines the person sees: something to install, to run by hand, running or failed. A skipped release reads as current. */
const shown = (entry: ComponentUpdateEntry) => entry.status !== "current"

/**
 * One line per install from the lists of `kernels` (in the directory's order); a shared install keeps its highest revision. Machines
 * keep the order of their first kernel and lines follow them, by component, then install.
 */
export function componentUpdatesView(lists: ReadonlyMap<KernelId, readonly ComponentUpdateEntry[]>, kernels: readonly ComponentUpdateKernel[]): ComponentUpdatesView {
  const newest = new Map<string, { readonly entry: ComponentUpdateEntry; readonly reportedBy: ComponentUpdateKernel; readonly order: number }>()
  kernels.forEach((kernel, order) => {
    for (const entry of lists.get(kernel.id) ?? []) {
      if (!knownComponent(entry.componentId)) continue
      const known = newest.get(entry.installId)
      if (!known || entry.revision > known.entry.revision) newest.set(entry.installId, { entry, reportedBy: kernel, order })
    }
  })
  const byId = new Map(kernels.map((kernel, order) => [kernel.id, { kernel, order }]))
  const machines = new Map<string, { name: string; first: number }>()
  for (const { entry, reportedBy, order } of newest.values()) {
    const known = entry.servingKernelIds.flatMap(id => byId.get(id) ?? [])
    const first = Math.min(order, ...known.map(serving => serving.order))
    const name = [...known.map(serving => serving.kernel), reportedBy].find(kernel => kernel.machineName)?.machineName ?? reportedBy.name
    const machine = machines.get(entry.machineId)
    if (!machine) machines.set(entry.machineId, { name, first })
    else if (first < machine.first) machine.first = first
  }
  const ordered = [...machines.entries()].sort(([, left], [, right]) => left.first - right.first).map(([machineId, { name }]) => ({ machineId, name }))
  const machineOrder = (machineId: string) => ordered.findIndex(machine => machine.machineId === machineId)
  const lines = [...newest.values()].filter(report => shown(report.entry))
    .map(({ entry, reportedBy }) => ({ entry, reportedBy: reportedBy.id, machineName: machines.get(entry.machineId)!.name }))
    .sort((left, right) => machineOrder(left.entry.machineId) - machineOrder(right.entry.machineId)
      || providerRank(left.entry.componentId) - providerRank(right.entry.componentId) || left.entry.installId.localeCompare(right.entry.installId))
  return { machines: ordered, lines, count: lines.filter(line => waitingUpdate(line.entry)).length }
}

/** The kernel a change of the install is sent to: one it serves that can take it now, else the kernel that reported it; null when none can. */
export function kernelForInstall(line: ComponentUpdateLine, reachable: ReadonlySet<KernelId>): KernelId | null {
  return line.entry.servingKernelIds.find(id => reachable.has(id)) ?? (reachable.has(line.reportedBy) ? line.reportedBy : null)
}

/**
 * Lines for the selected machine's waiting auto-updatable components across EVERY own machine (`Update all machines`,
 * Owner 12-11 13:20): applies the same components everywhere; machines without a component have no line and are skipped silently.
 */
export function matchingUpdatesAcrossMachines(
  allLines: readonly ComponentUpdateLine[],
  selectedLines: readonly ComponentUpdateLine[],
  isBusy: (line: ComponentUpdateLine) => boolean,
): readonly ComponentUpdateLine[] {
  const targetComponents = new Set(
    selectedLines
      .filter(line => updatable(line.entry) && !isBusy(line))
      .map(line => line.entry.componentId),
  )
  if (targetComponents.size === 0) return []
  return allLines.filter(line => targetComponents.has(line.entry.componentId) && updatable(line.entry) && !isBusy(line))
}
