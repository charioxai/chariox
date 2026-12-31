// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel-backed AssistantsController (Row 1134, protocol 1041; Row 2739 offline default clear, protocol 1134).
// Projects live assistants from Navigator's reactive stores and lazy-loads action RPCs on demand.
import { noAssistantDefaultCleared, personAssistantRows } from "../navigator/assistants-store.js"
import type { Navigator } from "../navigator/navigator.js"
import { roomsOf } from "../navigator/rooms-store.js"
import type { KernelId } from "../platform/kernel-link.js"
import { kernelEntrySupportsAssistants, kernelSupportsAssistantDefaultClear } from "../requests/assistants-support.js"
import { createStore } from "../store.js"
import {
  assistantKey, DEFAULT_ASSISTANT_AWAY_GRACE_MS, defaultAssistantOf,
  type AssistantCreateOptions, type AssistantEnsureDefaultResult, type AssistantsController, type PersonAssistantRow,
} from "./assistants.js"

const loadActions = () => import("./kernel-assistants-actions.js")

export interface KernelAssistantsOptions {
  readonly now?: () => number
  readonly awayGraceMs?: number
  readonly schedule?: (run: () => void, delayMs: number) => () => void
}

const defaultSchedule = (run: () => void, delayMs: number): (() => void) => {
  const timer = setTimeout(run, delayMs)
  return () => clearTimeout(timer)
}

export function createKernelAssistantsController(
  navigator: Pick<Navigator, "assistants" | "kernels" | "requestKernel" | "applyAssistantResult" | "onClose"> & {
    readonly rooms?: Navigator["rooms"]
    readonly assistantDefaultCleared?: Navigator["assistantDefaultCleared"]
  },
  options: KernelAssistantsOptions = {},
): AssistantsController & { readonly dispose: () => void } {
  const now = options.now ?? Date.now
  const awayGraceMs = options.awayGraceMs ?? DEFAULT_ASSISTANT_AWAY_GRACE_MS
  const schedule = options.schedule ?? defaultSchedule
  let heldDefault: { row: PersonAssistantRow; sinceMs: number; awaySinceMs: number | null } | null = null
  let heldClear: { kernelId: KernelId; clearedAtMs: number; awaySinceMs: number | null } | null = null
  let cancelExpiry: (() => void) | null = null
  let expiryAtMs: number | null = null
  let disposed = false
  const syncedClear = new Map<KernelId, number>()

  const clearExpiry = () => { cancelExpiry?.(); cancelExpiry = null; expiryAtMs = null }
  const ensureExpiry = (remainingMs: number) => {
    const targetMs = now() + Math.max(0, remainingMs)
    if (cancelExpiry && expiryAtMs !== null && expiryAtMs <= targetMs) return
    clearExpiry()
    expiryAtMs = targetMs
    cancelExpiry = schedule(() => { cancelExpiry = null; expiryAtMs = null; sync() }, Math.max(0, remainingMs))
  }

  const kernelSettledWithout = (kernelId: KernelId): boolean => {
    const entry = navigator.kernels.get().byId[kernelId]
    if (!entry || entry.connectivity.state !== "connected") return false
    if (!navigator.rooms) return false
    return roomsOf(navigator.rooms.get(), kernelId).phase.state === "ready"
  }

  const propagateClearToConnectedMachines = (connectedMaxClear: number) => {
    const kernels = navigator.kernels.get()
    const clearedByKernel = navigator.assistantDefaultCleared?.get() ?? noAssistantDefaultCleared
    const assistantsByKernel = navigator.assistants.get()
    for (const [id] of syncedClear) {
      if (kernels.byId[id]?.connectivity.state !== "connected") syncedClear.delete(id)
    }
    if (connectedMaxClear <= 0 || disposed) return
    for (const kid of kernels.order) {
      const entry = kernels.byId[kid]
      if (!entry || entry.connectivity.state !== "connected" || !kernelEntrySupportsAssistants(entry)) continue
      const settled = kid in assistantsByKernel || (navigator.rooms ? roomsOf(navigator.rooms.get(), kid).phase.state === "ready" : false)
      if (!settled) continue
      const views = assistantsByKernel[kid] ?? []
      if (kernelSupportsAssistantDefaultClear(entry.connectivity.protocol)) {
        if ((clearedByKernel[kid] ?? 0) >= connectedMaxClear) continue
        if ((syncedClear.get(kid) ?? 0) >= connectedMaxClear) continue
        syncedClear.set(kid, connectedMaxClear)
        void loadActions()
          .then(actions => actions.syncClearedDefaultToKernel(navigator, kid, connectedMaxClear))
          .then(ok => {
            if (!ok && syncedClear.get(kid) === connectedMaxClear) syncedClear.delete(kid)
          })
          .catch(() => {
            if (syncedClear.get(kid) === connectedMaxClear) syncedClear.delete(kid)
          })
      } else {
        const stale = views.find(view => view.is_default && (view.default_since_ms ?? 0) <= connectedMaxClear)
        if (!stale) continue
        if ((syncedClear.get(kid) ?? 0) >= connectedMaxClear) continue
        syncedClear.set(kid, connectedMaxClear)
        void loadActions()
          .then(actions => actions.syncClearedDefaultToKernel(navigator, kid, connectedMaxClear, stale.assistant_id))
          .then(ok => {
            if (!ok && syncedClear.get(kid) === connectedMaxClear) syncedClear.delete(kid)
          })
          .catch(() => {
            if (syncedClear.get(kid) === connectedMaxClear) syncedClear.delete(kid)
          })
      }
    }
  }

  const derive = (): readonly PersonAssistantRow[] => {
    const kernels = navigator.kernels.get()
    const liveRows = personAssistantRows(navigator.assistants.get(), kernels)
    const clearedByKernel = navigator.assistantDefaultCleared?.get() ?? noAssistantDefaultCleared

    let liveMaxClear: { kernelId: KernelId; clearedAtMs: number } | null = null
    let connectedMaxClear = 0
    for (const [kid, stamp] of Object.entries(clearedByKernel)) {
      if (typeof stamp !== "number" || stamp <= 0) continue
      if (!liveMaxClear || stamp > liveMaxClear.clearedAtMs) {
        liveMaxClear = { kernelId: kid as KernelId, clearedAtMs: stamp }
      }
      if (kernels.byId[kid]?.connectivity.state === "connected" && stamp > connectedMaxClear) {
        connectedMaxClear = stamp
      }
    }

    // Hold a newer clear decision from a machine across a short absence (same grace window as a held default).
    let nextClearDelay: number | null = null
    if (liveMaxClear && (!heldClear || liveMaxClear.clearedAtMs >= heldClear.clearedAtMs || liveMaxClear.kernelId === heldClear.kernelId)) {
      heldClear = { kernelId: liveMaxClear.kernelId, clearedAtMs: liveMaxClear.clearedAtMs, awaySinceMs: null }
    } else if (heldClear) {
      if (kernelSettledWithout(heldClear.kernelId)) {
        heldClear = liveMaxClear ? { kernelId: liveMaxClear.kernelId, clearedAtMs: liveMaxClear.clearedAtMs, awaySinceMs: null } : null
      } else {
        const awaySince = heldClear.awaySinceMs ?? now()
        const remaining = awayGraceMs - (now() - awaySince)
        if (remaining <= 0) {
          heldClear = liveMaxClear ? { kernelId: liveMaxClear.kernelId, clearedAtMs: liveMaxClear.clearedAtMs, awaySinceMs: null } : null
        } else {
          heldClear = { ...heldClear, awaySinceMs: awaySince }
          nextClearDelay = remaining
        }
      }
    }

    const effectiveClearedMs = Math.max(liveMaxClear?.clearedAtMs ?? 0, heldClear?.clearedAtMs ?? 0)
    const projectedLiveRows = effectiveClearedMs > 0
      ? liveRows.map(row => (row.is_default && (row.default_since_ms ?? 0) <= effectiveClearedMs ? { ...row, is_default: false } : row))
      : liveRows

    if (heldDefault && effectiveClearedMs > 0 && heldDefault.sinceMs <= effectiveClearedMs) {
      heldDefault = null
    }

    const liveWinner = defaultAssistantOf(projectedLiveRows, effectiveClearedMs)
    let resultRows: readonly PersonAssistantRow[] = projectedLiveRows
    let nextDefaultDelay: number | null = null

    if (liveWinner && (!heldDefault || assistantKey(liveWinner) === assistantKey(heldDefault.row) || (liveWinner.default_since_ms ?? 0) > heldDefault.sinceMs)) {
      heldDefault = { row: liveWinner, sinceMs: liveWinner.default_since_ms ?? 0, awaySinceMs: null }
    } else if (heldDefault) {
      const heldKey = assistantKey(heldDefault.row)
      const liveHeld = projectedLiveRows.find(row => assistantKey(row) === heldKey)
      if (liveHeld) {
        if (!liveHeld.is_default) {
          heldDefault = liveWinner ? { row: liveWinner, sinceMs: liveWinner.default_since_ms ?? 0, awaySinceMs: null } : null
        } else {
          heldDefault = { row: liveHeld, sinceMs: liveHeld.default_since_ms ?? heldDefault.sinceMs, awaySinceMs: null }
        }
      } else if (kernelSettledWithout(heldDefault.row.kernel_id)) {
        heldDefault = liveWinner ? { row: liveWinner, sinceMs: liveWinner.default_since_ms ?? 0, awaySinceMs: null } : null
      } else {
        const awaySince = heldDefault.awaySinceMs ?? now()
        const remaining = awayGraceMs - (now() - awaySince)
        if (remaining <= 0) {
          heldDefault = liveWinner ? { row: liveWinner, sinceMs: liveWinner.default_since_ms ?? 0, awaySinceMs: null } : null
        } else {
          heldDefault = { ...heldDefault, awaySinceMs: awaySince }
          nextDefaultDelay = remaining
          const heldAwayRow: PersonAssistantRow = {
            ...heldDefault.row,
            unreachable: true,
            connectivity: null,
            status: "idle",
          }
          resultRows = [...projectedLiveRows, heldAwayRow]
        }
      }
    }

    const soonestDelay = nextClearDelay !== null && nextDefaultDelay !== null
      ? Math.min(nextClearDelay, nextDefaultDelay)
      : nextClearDelay ?? nextDefaultDelay
    if (soonestDelay !== null) ensureExpiry(soonestDelay)
    else clearExpiry()

    if (connectedMaxClear > 0) propagateClearToConnectedMachines(connectedMaxClear)
    return resultRows
  }

  const rows = createStore<readonly PersonAssistantRow[]>(derive())
  const sync = () => { rows.update(() => derive()) }
  const stopAssistants = navigator.assistants.subscribe(sync)
  const stopCleared = navigator.assistantDefaultCleared?.subscribe(sync)
  const stopKernels = navigator.kernels.subscribe(sync)
  const stopRooms = navigator.rooms?.subscribe(sync)
  const stopClose = navigator.onClose?.(() => {
    disposed = true
    clearExpiry()
    stopAssistants()
    stopCleared?.()
    stopKernels()
    stopRooms?.()
  })
  const dispose = () => {
    disposed = true
    clearExpiry()
    stopAssistants()
    stopCleared?.()
    stopKernels()
    stopRooms?.()
    stopClose?.()
  }

  const heldFloorMs = (): number => Math.max(heldClear?.clearedAtMs ?? 0, heldDefault?.sinceMs ?? 0)

  const create = async (createOptions: AssistantCreateOptions): Promise<PersonAssistantRow> =>
    (await loadActions()).createKernelAssistant(navigator, createOptions, rows.get(), heldFloorMs())

  const ensureDefault = async (
    ensureOptions: Omit<AssistantCreateOptions, "name" | "makeDefault">,
  ): Promise<AssistantEnsureDefaultResult> =>
    (await loadActions()).ensureDefaultKernelAssistant(navigator, rows.get(), ensureOptions, heldFloorMs())

  const setDefault = async (key: string): Promise<void> => {
    await (await loadActions()).setDefaultKernelAssistant(navigator, key, rows.get(), heldFloorMs())
    clearExpiry()
    heldDefault = null
    heldClear = null
    sync()
  }

  const clearDefault = async (key: string): Promise<void> => {
    await (await loadActions()).clearDefaultKernelAssistant(navigator, rows.get(), key, heldFloorMs())
    clearExpiry()
    heldDefault = null
    sync()
  }

  const rename = async (key: string, name: string): Promise<void> =>
    (await loadActions()).renameKernelAssistant(navigator, key, name)

  const remove = async (key: string): Promise<void> =>
    (await loadActions()).removeKernelAssistant(navigator, key)

  const replace = (next: readonly PersonAssistantRow[]): void => {
    clearExpiry()
    heldDefault = null
    heldClear = null
    rows.update(() => [...next])
  }

  return { rows, create, ensureDefault, setDefault, clearDefault, rename, remove, replace, dispose }
}
