// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Kernel-backed AssistantsController (Row 1134, protocol 1041).
// Projects live assistants from Navigator's reactive stores and lazy-loads action RPCs on demand.
import { personAssistantRows } from "../navigator/assistants-store.js"
import type { Navigator } from "../navigator/navigator.js"
import { roomsOf } from "../navigator/rooms-store.js"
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
  navigator: Pick<Navigator, "assistants" | "kernels" | "requestKernel" | "applyAssistantResult" | "onClose"> & { readonly rooms?: Navigator["rooms"] },
  options: KernelAssistantsOptions = {},
): AssistantsController & { readonly dispose: () => void } {
  const now = options.now ?? Date.now
  const awayGraceMs = options.awayGraceMs ?? DEFAULT_ASSISTANT_AWAY_GRACE_MS
  const schedule = options.schedule ?? defaultSchedule
  let heldDefault: { row: PersonAssistantRow; sinceMs: number; awaySinceMs: number | null } | null = null
  let cancelExpiry: (() => void) | null = null
  const clearExpiry = () => { cancelExpiry?.(); cancelExpiry = null }

  const kernelSettledWithout = (kernelId: PersonAssistantRow["kernel_id"]): boolean => {
    const entry = navigator.kernels.get().byId[kernelId]
    if (!entry || entry.connectivity.state !== "connected") return false
    if (!navigator.rooms) return false
    return roomsOf(navigator.rooms.get(), kernelId).phase.state === "ready"
  }

  const derive = (): readonly PersonAssistantRow[] => {
    const liveRows = personAssistantRows(navigator.assistants.get(), navigator.kernels.get())
    const liveWinner = defaultAssistantOf(liveRows)
    const adoptLive = () => {
      clearExpiry()
      heldDefault = liveWinner ? { row: liveWinner, sinceMs: liveWinner.default_since_ms ?? 0, awaySinceMs: null } : null
      return liveRows
    }
    if (liveWinner && (!heldDefault || assistantKey(liveWinner) === assistantKey(heldDefault.row) || (liveWinner.default_since_ms ?? 0) > heldDefault.sinceMs)) {
      return adoptLive()
    }
    if (!heldDefault) return liveRows
    const heldKey = assistantKey(heldDefault.row)
    const liveHeld = liveRows.find(row => assistantKey(row) === heldKey)
    if (liveHeld) {
      if (!liveHeld.is_default) return adoptLive()
      clearExpiry()
      heldDefault = { row: liveHeld, sinceMs: liveHeld.default_since_ms ?? heldDefault.sinceMs, awaySinceMs: null }
      return liveRows
    }
    if (kernelSettledWithout(heldDefault.row.kernel_id)) {
      return adoptLive()
    }
    const awaySince = heldDefault.awaySinceMs ?? now()
    const remaining = awayGraceMs - (now() - awaySince)
    if (remaining <= 0) {
      return adoptLive()
    }
    heldDefault = { ...heldDefault, awaySinceMs: awaySince }
    if (!cancelExpiry) {
      cancelExpiry = schedule(() => { cancelExpiry = null; sync() }, remaining)
    }
    const heldAwayRow: PersonAssistantRow = {
      ...heldDefault.row,
      unreachable: true,
      connectivity: null,
      status: "idle",
    }
    return [...liveRows, heldAwayRow]
  }

  const rows = createStore<readonly PersonAssistantRow[]>(derive())
  const sync = () => { rows.update(() => derive()) }
  const stopAssistants = navigator.assistants.subscribe(sync)
  const stopKernels = navigator.kernels.subscribe(sync)
  const stopRooms = navigator.rooms?.subscribe(sync)
  const stopClose = navigator.onClose?.(() => {
    clearExpiry()
    stopAssistants()
    stopKernels()
    stopRooms?.()
  })
  const dispose = () => {
    clearExpiry()
    stopAssistants()
    stopKernels()
    stopRooms?.()
    stopClose?.()
  }

  const create = async (createOptions: AssistantCreateOptions): Promise<PersonAssistantRow> =>
    (await loadActions()).createKernelAssistant(navigator, createOptions)

  const ensureDefault = async (
    ensureOptions: Omit<AssistantCreateOptions, "name" | "makeDefault">,
  ): Promise<AssistantEnsureDefaultResult> =>
    (await loadActions()).ensureDefaultKernelAssistant(navigator, rows.get(), ensureOptions)

  const setDefault = async (key: string): Promise<void> => {
    await (await loadActions()).setDefaultKernelAssistant(navigator, key)
    clearExpiry()
    heldDefault = null
    sync()
  }

  const clearDefault = async (key: string): Promise<void> => {
    await (await loadActions()).clearDefaultKernelAssistant(navigator, rows.get(), key)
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
    rows.update(() => [...next])
  }

  return { rows, create, ensureDefault, setDefault, clearDefault, rename, remove, replace, dispose }
}
