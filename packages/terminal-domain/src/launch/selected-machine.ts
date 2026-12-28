// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine the person picked in the top bar. One value per client and person: every machine service reads it, a Room follows its agent.
// Kept in client storage with the person's other picks, so a reload shows the same machine; the default is never stored.
import type { ClientStorage, ClientStorageKey } from "../platform/client-storage.js"
import type { KernelId } from "../platform/kernel-link.js"
import { listedKernels, type KernelsState } from "../navigator/kernels-store.js"
import type { OutlineKernel } from "../navigator/outline.js"

export const selectedMachineStoragePrefix = "chariox.os.v1.selected-machine."

const key = (principal: string): ClientStorageKey<KernelId | null> => ({
  name: selectedMachineStoragePrefix + principal,
  serialize: value => JSON.stringify({ kernel: value }),
  parse: stored => {
    try {
      const kernel = (JSON.parse(stored) as { kernel?: unknown }).kernel
      return typeof kernel === "string" && kernel !== "" ? kernel as KernelId : null
    } catch { return undefined }
  },
})

export const readSelectedMachine = (storage: ClientStorage, principal: string): KernelId | null => storage.read(key(principal)) ?? null
export const saveSelectedMachine = (storage: ClientStorage, principal: string, kernel: KernelId): void => { storage.write(key(principal), kernel) }

/**
 * The machine every service shows. The picked one stays while the person has it, even when a list no longer shows it (a machine given up as asleep): a machine that stops answering
 * keeps its place and the top bar's dot says so. Without a pick, or after the picked one was removed, the default is the machine
 * this client itself runs on (`own`, when the person has it), else a previously active session default while it remains connected or reconnecting, else the first connected machine, else the first listed one.
 */
export function resolveSelectedMachine<T extends Pick<OutlineKernel, "id" | "name" | "connectivity" | "availability">>(picked: KernelId | null, kernels: readonly T[], own: KernelId | null = null, remembered: KernelId | null = null, previousDefault: KernelId | null = null): T | null {
  const listed = listedKernels(kernels)
  const has = (id: KernelId | null, list: readonly T[] = kernels) => id ? list.find(k => k.id === id) : undefined
  const mem = has(remembered)
  const prev = has(previousDefault, listed)
  return has(picked)
    ?? has(remembered, listed)
    ?? (mem?.connectivity.state === "unreachable" ? mem : undefined)
    ?? has(own)
    ?? (prev && (prev.connectivity.state === "connected" || prev.connectivity.state === "reconnecting") ? prev : undefined)
    ?? listed.find(k => k.connectivity.state === "connected")
    ?? listed[0]
    ?? null
}

/** Retains the session's active default machine across transient reconnects without persisting it to storage. */
export function retainSelectedMachineDefault<T extends Pick<OutlineKernel, "id" | "connectivity">>(previous: KernelId | null, current: T | null): KernelId | null {
  if (!current) return null
  if (current.connectivity.state === "connected") return current.id
  if (previous === current.id && current.connectivity.state === "reconnecting") return current.id
  return null
}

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
