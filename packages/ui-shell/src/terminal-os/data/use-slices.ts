// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState } from "react"
import {
  getSliceLogsRequest,
  getSliceRequest,
  isKernelAwayMessage,
  listSlicesRequest,
  slicesResource,
  startSliceRequest,
  stopSliceRequest,
  type KernelId,
  type Navigator,
  type SliceLogEntry,
  type SliceProviderAuthSummary,
  type SliceRecord,
} from "@chariox/terminal-domain"
import { reportBackgroundReadError, reportUiError } from "../ui-error.js"
import { useDataStore } from "./data-context.js"
import { useAction, useKeyedAction } from "./use-action.js"
import { sliceFailureReason } from "./slice-failure.js"
import { useResource } from "./use-resource.js"

const asRecord = (value: unknown): Record<string, unknown> | null =>
  typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : null

const nonEmptyText = (value: unknown): string | null =>
  typeof value === "string" && value.trim().length > 0 ? value.trim() : null

const sliceStatuses = new Set<SliceRecord["status"]>(["stopped", "starting", "stopping", "running", "unhealthy"])
const sliceAuthStates = new Set<SliceProviderAuthSummary["state"]>(["unknown", "not_configured", "configured", "authenticated"])

function normalizeSliceRecord(entry: unknown): SliceRecord | null {
  const rec = asRecord(entry)
  if (!rec) return null
  const id = nonEmptyText(rec.id)
  const name = nonEmptyText(rec.name) ?? id
  if (!id || !name) return null
  const strings = (value: unknown, cap: number) =>
    Array.isArray(value) ? value.map(nonEmptyText).filter((item): item is string => item !== null).slice(0, cap) : undefined
  const auth = Array.isArray(rec.provider_auth)
    ? rec.provider_auth.slice(0, 32).flatMap((item): SliceProviderAuthSummary[] => {
        const a = asRecord(item)
        const provider = nonEmptyText(a?.provider)
        if (!a || !provider) return []
        const state = typeof a.state === "string" && sliceAuthStates.has(a.state as SliceProviderAuthSummary["state"])
          ? a.state as SliceProviderAuthSummary["state"]
          : "unknown"
        return [{
          provider,
          state,
          ...(typeof a.auth_type === "string" ? { auth_type: a.auth_type } : {}),
          ...(typeof a.account_id === "string" ? { account_id: a.account_id } : {}),
          ...(typeof a.email === "string" ? { email: a.email } : {}),
          ...(typeof a.organization_name === "string" ? { organization_name: a.organization_name } : {}),
          ...(typeof a.subscription_type === "string" ? { subscription_type: a.subscription_type } : {}),
          ...(typeof a.alias === "string" ? { alias: a.alias } : {}),
          source: nonEmptyText(a.source) ?? "",
        }]
      })
    : undefined
  return {
    id,
    name,
    backend: rec.backend === "ssh_docker" ? "ssh_docker" : "local_docker",
    os: nonEmptyText(rec.os) ?? "linux",
    status: typeof rec.status === "string" && sliceStatuses.has(rec.status as SliceRecord["status"])
      ? rec.status as SliceRecord["status"]
      : "stopped",
    worker_kernel_ref: nonEmptyText(rec.worker_kernel_ref) ?? "",
    ...(rec.display_mode === "headed" || rec.display_mode === "headless" ? { display_mode: rec.display_mode } : {}),
    ...(typeof rec.session_id === "string" ? { session_id: rec.session_id } : {}),
    ...(Array.isArray(rec.session_ids) ? { session_ids: strings(rec.session_ids, 64) } : {}),
    ...(Array.isArray(rec.agent_ids) ? { agent_ids: strings(rec.agent_ids, 64) } : {}),
    ...(typeof rec.workspace_id === "string" ? { workspace_id: rec.workspace_id } : {}),
    ...(typeof rec.worktree_id === "string" ? { worktree_id: rec.worktree_id } : {}),
    ...(typeof rec.workspace_mount === "string" ? { workspace_mount: rec.workspace_mount } : {}),
    ...(typeof rec.worker_kernel_id === "string" ? { worker_kernel_id: rec.worker_kernel_id } : {}),
    ...(typeof rec.worker_machine_id === "string" ? { worker_machine_id: rec.worker_machine_id } : {}),
    ...(typeof rec.last_operation === "string" ? { last_operation: rec.last_operation } : {}),
    ...(typeof rec.last_error === "string" ? { last_error: rec.last_error } : {}),
    ...(typeof rec.saved_state_ref === "string" ? { saved_state_ref: rec.saved_state_ref } : {}),
    ...(rec.saved_state_status === "saved" || rec.saved_state_status === "missing" || rec.saved_state_status === "failed" ? { saved_state_status: rec.saved_state_status } : {}),
    ...(auth ? { provider_auth: auth } : {}),
  }
}

function readSingleSlice(reply: unknown, key: "Slice" | "SliceStarted" | "SliceStopped"): SliceRecord {
  const env = asRecord(reply)
  const err = asRecord(env?.Error)
  if (typeof err?.message === "string" && err.message.trim()) throw new Error(err.message.trim())
  const clean = normalizeSliceRecord(asRecord(env?.[key])?.slice)
  if (!clean) throw new Error("The machine returned an unexpected slice response.")
  return clean
}

async function readKernelSlices(navigator: Navigator, kernelId: KernelId): Promise<readonly SliceRecord[]> {
  const reply = asRecord(await navigator.requestKernel(kernelId, listSlicesRequest()))
  const err = asRecord(reply?.Error)
  if (err) throw new Error(typeof err.message === "string" && err.message.trim() ? err.message.trim() : "The machine refused to list slices.")
  const slices = asRecord(reply?.SlicesListed)?.slices
  if (!Array.isArray(slices)) throw new Error("The machine returned an unexpected slices list.")
  return slices.map(normalizeSliceRecord).filter((entry): entry is SliceRecord => entry !== null)
}

async function readKernelSlice(navigator: Navigator, kernelId: KernelId, sliceRef: string): Promise<SliceRecord> {
  return readSingleSlice(await navigator.requestKernel(kernelId, getSliceRequest(sliceRef)), "Slice")
}

async function readKernelSliceLogs(navigator: Navigator, kernelId: KernelId, sliceRef: string, tailLines = 120): Promise<readonly SliceLogEntry[]> {
  const reply = asRecord(await navigator.requestKernel(kernelId, getSliceLogsRequest(sliceRef, tailLines)))
  const err = asRecord(reply?.Error)
  if (err) throw new Error(typeof err.message === "string" && err.message.trim() ? err.message.trim() : "The machine refused to read slice logs.")
  const entries = asRecord(reply?.SliceLogs)?.entries
  if (!Array.isArray(entries)) return []
  return entries.flatMap((entry): SliceLogEntry[] => {
    const rec = asRecord(entry)
    if (!rec) return []
    return [{
      source: typeof rec.source === "string" && rec.source.trim() ? rec.source.trim() : "slice",
      path: typeof rec.path === "string" ? rec.path : null,
      text: typeof rec.text === "string" ? rec.text : "",
      truncated: rec.truncated === true,
    }]
  })
}

async function startKernelSlice(navigator: Navigator, kernelId: KernelId, sliceRef: string): Promise<SliceRecord> {
  return readSingleSlice(await navigator.requestKernel(kernelId, startSliceRequest(sliceRef)), "SliceStarted")
}

async function stopKernelSlice(navigator: Navigator, kernelId: KernelId, sliceRef: string): Promise<SliceRecord> {
  return readSingleSlice(await navigator.requestKernel(kernelId, stopSliceRequest(sliceRef)), "SliceStopped")
}

/** How long a failure may wait for the slice's own state before the person reads about it. */
const SETTLED_STATE_MS = 1_500

/**
 * The slice as it stands after a refusal; null when the machine is away or does not say it in time. Only a machine that is away is not
 * asked: a refusal the machine gave itself can speak of a timeout too, when a worker did not come up or a download did not end.
 */
async function settledSlice(navigator: Navigator, kernelId: KernelId, sliceRef: string, error: unknown): Promise<SliceRecord | null> {
  if (isKernelAwayMessage(error instanceof Error ? error.message : String(error))) return null
  let timer: ReturnType<typeof setTimeout> | undefined
  const late = new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), SETTLED_STATE_MS) })
  try { return await Promise.race([readKernelSlice(navigator, kernelId, sliceRef).catch(() => null), late]) }
  finally { clearTimeout(timer) }
}

export interface SliceInspection {
  readonly sliceId: string
  readonly loading: boolean
  readonly logs: readonly SliceLogEntry[]
  readonly logsError: string | null
}

const revertedStatusText: Readonly<Record<SliceRecord["status"], string>> = {
  running: "Running",
  stopped: "Stopped",
  starting: "Starting",
  stopping: "Stopping",
  unhealthy: "Unhealthy",
}

function replaceSlice(list: readonly SliceRecord[], updated: SliceRecord): readonly SliceRecord[] {
  let found = false
  const next = list.map(entry => {
    if (entry.id !== updated.id) return entry
    found = true
    return updated
  })
  return found ? next : [...next, updated]
}

export function useSlices(navigator: Navigator, kernelId: KernelId | null, active: boolean) {
  const store = useDataStore()
  const view = useResource(slicesResource, kernelId, undefined)
  const slices: readonly SliceRecord[] = view.state === "data" ? view.data : []
  const [loaded, setLoaded] = useState(view.state === "data")
  const [loadError, setLoadError] = useState<string | null>(null)
  const [selectedId, setSelectedId] = useState<string | null>(null)
  const [pendingById, setPendingById] = useState<Readonly<Record<string, "starting" | "stopping">>>({})
  const [inspection, setInspection] = useState<SliceInspection | null>(null)
  const inspectSeq = useRef(0)
  const confirmedAfterRefusal = useRef(new Map<string, SliceRecord["status"]>())
  const activeKernelRef = useRef(kernelId)
  activeKernelRef.current = kernelId
  const mountedRef = useRef(true)
  useEffect(() => {
    mountedRef.current = true
    return () => { mountedRef.current = false }
  }, [])

  const refreshAction = useAction("slices.refresh", async () => {
    const targetKernel = kernelId
    if (!targetKernel) return
    try {
      const next = await readKernelSlices(navigator, targetKernel)
      store.put(slicesResource, targetKernel, undefined, next)
      if (mountedRef.current && activeKernelRef.current === targetKernel) {
        setLoaded(true)
        setLoadError(null)
      }
    } catch (error) {
      if (mountedRef.current && activeKernelRef.current === targetKernel) {
        setLoadError(error instanceof Error ? error.message : String(error))
      }
      reportUiError("slices.refresh", error)
    }
  })

  useEffect(() => {
    inspectSeq.current++
    setSelectedId(null)
    setInspection(null)
    setPendingById({})
    setLoadError(null)
    setLoaded(view.state === "data")
  }, [kernelId])

  useEffect(() => {
    if (view.state === "data") {
      setLoaded(true)
      setLoadError(null)
    }
  }, [view.state])

  useEffect(() => {
    if (!active || !kernelId) return
    let live = true
    const targetKernel = kernelId
    readKernelSlices(navigator, targetKernel).then(
      next => {
        if (!live) return
        store.put(slicesResource, targetKernel, undefined, next)
        setLoaded(true)
        setLoadError(null)
      },
      error => {
        if (!live) return
        setLoadError(error instanceof Error ? error.message : String(error))
        reportBackgroundReadError("slices.list", error)
      },
    )
    return () => { live = false }
  }, [navigator, store, kernelId, active])

  const loadInspection = useCallback(async (sliceId: string) => {
    const targetKernel = kernelId
    if (!targetKernel) return
    const seq = ++inspectSeq.current
    setSelectedId(sliceId)
    setInspection(prev => ({
      sliceId,
      loading: true,
      logs: prev?.sliceId === sliceId ? prev.logs : [],
      logsError: null,
    }))
    try {
      const [detail, logs] = await Promise.all([
        readKernelSlice(navigator, targetKernel, sliceId).catch(() => null),
        readKernelSliceLogs(navigator, targetKernel, sliceId, 120).then(
          entries => ({ entries, error: null as string | null }),
          error => ({ entries: [] as readonly SliceLogEntry[], error: error instanceof Error ? error.message : String(error) }),
        ),
      ])
      if (!mountedRef.current || activeKernelRef.current !== targetKernel || inspectSeq.current !== seq) return
      if (detail) {
        const held = store.view(slicesResource, targetKernel, undefined)
        const base = held.state === "data" ? held.data : []
        store.put(slicesResource, targetKernel, undefined, replaceSlice(base, detail))
      }
      setInspection({ sliceId, loading: false, logs: logs.entries, logsError: logs.error })
    } catch (error) {
      if (!mountedRef.current || activeKernelRef.current !== targetKernel || inspectSeq.current !== seq) return
      reportBackgroundReadError("slices.inspect", error)
      setInspection(prev => prev?.sliceId === sliceId ? { ...prev, loading: false } : prev)
    }
  }, [navigator, store, kernelId])

  const closeInspection = useCallback(() => {
    inspectSeq.current++
    setSelectedId(null)
    setInspection(null)
  }, [])

  const applyTransition = useCallback(
    async (sliceId: string, phase: "starting" | "stopping", run: () => Promise<SliceRecord>) => {
      const targetKernel = kernelId
      if (!targetKernel) return
      const held = store.view(slicesResource, targetKernel, undefined)
      const before = held.state === "data" ? held.data : []
      const priorEntry = before.find(entry => entry.id === sliceId) ?? null
      setPendingById(prev => ({ ...prev, [sliceId]: phase }))
      if (priorEntry) {
        store.put(
          slicesResource,
          targetKernel,
          undefined,
          before.map(entry => entry.id === sliceId ? { ...entry, status: phase } : entry),
        )
      }
      try {
        const updated = await run()
        const latest = store.view(slicesResource, targetKernel, undefined)
        const base = latest.state === "data" ? latest.data : before
        store.put(slicesResource, targetKernel, undefined, replaceSlice(base, updated))
        if (mountedRef.current && activeKernelRef.current === targetKernel && selectedId === sliceId) {
          void loadInspection(sliceId)
        }
      } catch (error) {
        // A refused start can leave the slice in another state than before, so the machine says which one it is.
        const now = await settledSlice(navigator, targetKernel, sliceId, error)
        if (now) confirmedAfterRefusal.current.set(sliceId, now.status)
        else confirmedAfterRefusal.current.delete(sliceId)
        const entry = now ?? priorEntry
        if (entry) {
          const latest = store.view(slicesResource, targetKernel, undefined)
          const base = latest.state === "data" ? latest.data : before
          store.put(slicesResource, targetKernel, undefined, replaceSlice(base, entry))
        }
        throw error
      } finally {
        if (mountedRef.current && activeKernelRef.current === targetKernel) {
          setPendingById(prev => {
            const next = { ...prev }
            delete next[sliceId]
            return next
          })
        }
      }
    },
    [navigator, kernelId, store, selectedId, loadInspection],
  )

  const currentSliceEntry = (sliceId: string): SliceRecord | undefined => {
    const targetKernel = activeKernelRef.current
    if (!targetKernel) return undefined
    const held = store.view(slicesResource, targetKernel, undefined)
    return held.state === "data" ? held.data.find(entry => entry.id === sliceId) : undefined
  }
  const sliceLabel = (sliceId: string) => currentSliceEntry(sliceId)?.name ?? "this slice"
  const sliceFailure = (sliceId: string) => {
    const confirmed = confirmedAfterRefusal.current.get(sliceId)
    return {
      machineName: kernelId ? navigator.kernels?.get().byId[kernelId]?.name : undefined,
      reason: sliceFailureReason,
      // Only a state the machine has confirmed, and one the slice rests in; the row shows every other.
      revertedTo: confirmed === "stopped" || confirmed === "running" ? revertedStatusText[confirmed] : undefined,
    }
  }

  const startAction = useKeyedAction(
    "slices.start",
    (sliceId: string) => sliceId,
    async (sliceId: string) => {
      if (!kernelId) return
      await applyTransition(sliceId, "starting", () => startKernelSlice(navigator, kernelId, sliceId))
    },
    {
      failureMessage: sliceId => `Couldn’t start ${sliceLabel(sliceId)}`,
      failureDetails: sliceFailure,
    },
  )

  const stopAction = useKeyedAction(
    "slices.stop",
    (sliceId: string) => sliceId,
    async (sliceId: string) => {
      if (!kernelId) return
      await applyTransition(sliceId, "stopping", () => stopKernelSlice(navigator, kernelId, sliceId))
    },
    {
      failureMessage: sliceId => `Couldn’t stop ${sliceLabel(sliceId)}`,
      failureDetails: sliceFailure,
    },
  )

  const selected = selectedId ? slices.find(entry => entry.id === selectedId) ?? null : null

  return {
    slices,
    loaded,
    loadError,
    refreshing: refreshAction.busy,
    selected,
    inspection,
    pendingById,
    refresh: refreshAction.run,
    inspect: loadInspection,
    closeInspection,
    start: startAction.run,
    stop: stopAction.run,
  }
}
