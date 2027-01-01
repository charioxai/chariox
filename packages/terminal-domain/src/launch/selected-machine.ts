// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine chosen in the top bar, saved at once: a tab keeps its own across reloads, a new tab starts on the one chosen last.
import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import { listedKernels, type KernelsState } from "../navigator/kernels-store.js"
import type { OutlineKernel } from "../navigator/outline.js"

export const selectedMachineStoragePrefix = "chariox.os.v1.selected-machine."

export interface StoredSelectedMachine {
  readonly id: KernelId
  readonly name?: string
}

const key = (principal: string): ClientStorageKey<StoredSelectedMachine | null> => ({
  name: selectedMachineStoragePrefix + principal,
  perTab: true,
  serialize: value => JSON.stringify(value ? { kernel: value.id, ...(value.name ? { name: value.name } : {}) } : { kernel: null }),
  parse: stored => {
    try {
      const parsed = JSON.parse(stored) as { kernel?: unknown; name?: unknown }
      if (typeof parsed.kernel !== "string" || parsed.kernel === "") return null
      return { id: parsed.kernel as KernelId, ...(typeof parsed.name === "string" && parsed.name !== "" ? { name: parsed.name } : {}) }
    } catch { return undefined }
  },
})

export const readSelectedMachineEntry = (storage: ClientStorage, principal: string): StoredSelectedMachine | null => storage.read(key(principal)) ?? null
export const readSelectedMachine = (storage: ClientStorage, principal: string): KernelId | null => readSelectedMachineEntry(storage, principal)?.id ?? null
export const saveSelectedMachine = (storage: ClientStorage, principal: string, kernel: KernelId, name?: string): void => {
  const prev = name ? undefined : readSelectedMachineEntry(storage, principal)
  const kept = name || (prev?.id === kernel ? prev.name : undefined)
  storage.write(key(principal), { id: kernel, ...(kept ? { name: kept } : {}) })
}

function firstByName<T extends Pick<OutlineKernel, "id" | "name">>(kernels: readonly T[]): T | undefined {
  let best: T | undefined
  for (const kernel of kernels) {
    if (!best || (kernel.name.localeCompare(best.name, undefined, { sensitivity: "base" }) || kernel.id.localeCompare(best.id)) < 0) best = kernel
  }
  return best
}

/**
 * The machine every service shows. A chosen or saved machine stays while it exists (including offline, connecting,
 * reconnecting, or unlisted) and waits while the directory is still loading (`!directoryReady`). With no choice saved
 * (or after the full directory confirms the saved machine was removed), picks `own`, else the default assistant's
 * machine, else the first listed machine by name — never racing on which link connects first (row 3107).
 * Only a machine a person can choose (`availability.listed`) is picked this way: never one a picker shows disabled.
 */
export function resolveSelectedMachine<T extends Pick<OutlineKernel, "id" | "name" | "connectivity" | "availability">>(picked: KernelId | null, kernels: readonly T[], own: KernelId | null = null, remembered: KernelId | null = null, directoryReady = true, defaultAssistantKernel: KernelId | null = null, defaultSettled = true): T | null {
  const has = (id: KernelId | null, list: readonly T[] = kernels) => id ? list.find(k => k.id === id) : undefined
  const want = picked ?? remembered
  if (want) {
    const found = has(want)
    if (found) return found
    if (!directoryReady) return null
  }
  const usable = (kernel: T | undefined) => kernel?.availability.listed ? kernel : undefined
  const ownFound = usable(has(own))
  if (ownFound) return ownFound
  // Another machine may still bring a newer default, or the news that it was cleared.
  if (!defaultSettled) return null
  const assistantFound = usable(has(defaultAssistantKernel))
  if (assistantFound) return assistantFound
  const open = listedKernels(kernels).filter(k => k.availability.listed)
  return firstByName(open.filter(k => k.connectivity.state !== "unreachable" && k.connectivity.state !== "offline")) ?? firstByName(open) ?? null
}

/** A machine that proved to be one nobody can choose: too old for this page, or its sign-in ended. One that only stopped answering may come back. */
export const machineProvedUnusable = (kernel: Pick<OutlineKernel, "connectivity"> | undefined): boolean =>
  kernel?.connectivity.state === "needs-update" || kernel?.connectivity.state === "access-expired"

/** Whether the machine has answered this page, so it is known to be one that can be used. */
export const machineAnswered = (kernel: Pick<OutlineKernel, "connectivity">): boolean => kernel.connectivity.state === "connected"

/** Whether every machine has said which assistants it has, or is not going to say it now: only then is "no default assistant" an answer. */
export const assistantListsSettled = (kernels: readonly Pick<OutlineKernel, "id" | "connectivity" | "availability" | "roomList">[], assistantsByKernel: Readonly<Record<string, unknown>>): boolean =>
  kernels.length > 0 && kernels.every(kernel => {
    const { state } = kernel.connectivity
    return (kernel.roomList.state === "ready" && kernel.id in assistantsByKernel)
      || state === "offline" || state === "unreachable" || machineProvedUnusable(kernel)
      || (!kernel.availability.listed && state !== "connecting" && state !== "unknown")
  })

/**
 * Default target machine for the Store window: prefer a connected own machine that has not failed
 * Store setup/reachability, falling back to any connected own machine, then preferred/initial/first own machine.
 */
export function pickDefaultStoreKernel<T extends Pick<OutlineKernel, "id" | "connectivity">>(
  ownKernels: readonly T[],
  kernelStore: KernelsState,
  preferredId: KernelId | null,
  initialKernelId: KernelId | null,
  unusableIds: ReadonlySet<KernelId>,
): KernelId | null {
  const isConnected = (kernel: T) => (kernelStore.byId[kernel.id]?.connectivity ?? kernel.connectivity).state === "connected"
  const ownById = (id: KernelId | null) => (id ? ownKernels.find(k => k.id === id) ?? null : null)
  const preferred = ownById(preferredId)
  if (preferred && isConnected(preferred) && !unusableIds.has(preferred.id)) return preferred.id
  const initial = ownById(initialKernelId)
  if (initial && isConnected(initial) && !unusableIds.has(initial.id)) return initial.id
  const connectedUsable = ownKernels.find(k => isConnected(k) && !unusableIds.has(k.id))
  if (connectedUsable) return connectedUsable.id
  if (preferred && isConnected(preferred)) return preferred.id
  if (initial && isConnected(initial)) return initial.id
  const connected = ownKernels.find(k => isConnected(k))
  if (connected) return connected.id
  if (preferred) return preferred.id
  if (initial) return initial.id
  return ownKernels[0]?.id ?? null
}
