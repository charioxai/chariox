// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useRef, useState } from "react"
import { isKernelAwayMessage, plainFailureText, slicesResource, type KernelId, type Navigator, type SliceLogEntry, type SliceProviderAuthSummary, type SliceRecord } from "@chariox/terminal-domain"
import { deleteSliceRequest, getSliceLogsRequest, getSliceRequest, listSlicesRequest, repairMachineSlicesRequest, startSliceRequest, stopSliceRequest } from "@chariox/terminal-domain/slices"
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

function readSingleSlice(reply: unknown, key: "Slice" | "SliceStarted" | "SliceStopped" | "SliceDeleted"): SliceRecord {
  const env = asRecord(reply)
  const err = asRecord(env?.Error)
  if (typeof err?.message === "string" && err.message.trim()) throw new Error(err.message.trim())
  const clean = normalizeSliceRecord(asRecord(env?.[key])?.slice)
  if (!clean) throw new Error("The machine returned an unexpected slice response.")
  return clean
}

/** A start the machine reports, with its beginning on this device's clock. */
export interface SliceStart {
  readonly step: "building" | "loading" | "starting"
  readonly sinceMs: number
  readonly activity: string | null
}

function readStarts(value: unknown): Readonly<Record<string, SliceStart>> {
  if (!Array.isArray(value)) return {}
  return Object.fromEntries(value.flatMap((item): [string, SliceStart][] => {
    const rec = asRecord(item)
    const id = nonEmptyText(rec?.slice_id)
    if (!rec || !id || typeof rec.running_ms !== "number") return []
    const step = rec.step === "building_image" ? "building" : rec.step === "loading_image" ? "loading" : "starting"
    return [[id, { step, sinceMs: Date.now() - rec.running_ms, activity: nonEmptyText(rec.activity) }]]
  }))
}

interface KernelSlices { readonly slices: readonly SliceRecord[]; readonly starts: Readonly<Record<string, SliceStart>> }

async function readKernelSlices(navigator: Navigator, kernelId: KernelId): Promise<KernelSlices> {
  const reply = asRecord(await navigator.requestKernel(kernelId, listSlicesRequest()))
  const err = asRecord(reply?.Error)
  if (err) throw new Error(typeof err.message === "string" && err.message.trim() ? err.message.trim() : "The machine refused to list slices.")
  const listed = asRecord(reply?.SlicesListed)
  const slices = listed?.slices
  if (!Array.isArray(slices)) throw new Error("The machine returned an unexpected slices list.")
  return { slices: slices.map(normalizeSliceRecord).filter((entry): entry is SliceRecord => entry !== null), starts: readStarts(listed?.starts) }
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

async function deleteKernelSlice(navigator: Navigator, kernelId: KernelId, sliceRef: string): Promise<SliceRecord> {
  return readSingleSlice(await navigator.requestKernel(kernelId, deleteSliceRequest(sliceRef)), "SliceDeleted")
}

const SLICE_REPAIR_FALLBACK = "Slices could not be set up on this machine yet."

/** What a person reads when machine-wide Slices repair is refused or fails. */
export function sliceRepairFailureText(error: unknown): string {
  return plainFailureText(error, SLICE_REPAIR_FALLBACK)
}

export async function repairKernelSlices(navigator: Navigator, kernelId: KernelId): Promise<void> {
  const reply = asRecord(await navigator.requestKernel(kernelId, repairMachineSlicesRequest()))
  const err = asRecord(reply?.Error)
  if (typeof err?.message === "string" && err.message.trim()) throw new Error(err.message.trim())
  const repaired = asRecord(reply?.MachineSlicesRepaired)
  if (!repaired || repaired.status !== "repaired") {
    throw new Error(SLICE_REPAIR_FALLBACK)
  }
}

/** How long a failure may wait for the slice's own state before the person reads about it. */
const SETTLED_STATE_MS = 1_500

/** This device stopped waiting; the machine's own refusals can speak of a timeout too, but name what failed there. */
const gotNoAnswer = (message: string) => !/\blocal transport `/i.test(message) && /\b(?:timed out|answer in time)\b/i.test(message)

/**
 * The slice as it stands after a refusal; null when the machine is away or does not say it in time. Only a machine that is away is not
 * asked. After no answer nothing is known yet: a first start builds for hours on a busy machine, so its word is waited for.
 */
async function settledSlice(navigator: Navigator, kernelId: KernelId, sliceRef: string, message: string): Promise<SliceRecord | null> {
  if (isKernelAwayMessage(message)) return null
  const state = readKernelSlice(navigator, kernelId, sliceRef).catch(() => null)
  if (gotNoAnswer(message)) return state
  let timer: ReturnType<typeof setTimeout> | undefined
  const late = new Promise<null>(resolve => { timer = setTimeout(() => resolve(null), SETTLED_STATE_MS) })
  try { return await Promise.race([state, late]) }
  finally { clearTimeout(timer) }
}

export interface SliceInspection {
  readonly sliceId: string
  readonly loading: boolean
  readonly logs: readonly SliceLogEntry[]
  readonly logsError: string | null
}

/** How often the machine is asked again about a slice it is starting or stopping; such a start can take hours. */
const transitionReadMs = 5_000
const inTransition = (status: SliceRecord["status"]) => status === "starting" || status === "stopping"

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
  const [pendingById, setPendingById] = useState<Readonly<Record<string, "starting" | "stopping" | "removing">>>({})
  const [repairing, setRepairing] = useState(false)
  const [repairError, setRepairError] = useState<string | null>(null)
  const [inspection, setInspection] = useState<SliceInspection | null>(null)
  const [starts, setStarts] = useState<KernelSlices["starts"]>({})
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
      store.put(slicesResource, targetKernel, undefined, next.slices)
      if (mountedRef.current && activeKernelRef.current === targetKernel) {
        setStarts(next.starts)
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
    setRepairing(false)
    setRepairError(null)
    setStarts({})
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
        store.put(slicesResource, targetKernel, undefined, next.slices)
        setStarts(next.starts)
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

  // Another client may have asked for the start, and this one stops waiting for its own long before a first start ends.
  const movingIds = slices.filter(entry => inTransition(entry.status) || pendingById[entry.id] === "starting" || pendingById[entry.id] === "stopping").map(entry => entry.id).join("\n")
  useEffect(() => {
    if (!active || !kernelId || !movingIds) return
    let live = true
    let timer: ReturnType<typeof setTimeout> | undefined
    const targetKernel = kernelId
    const read = async () => {
      try {
        const next = await readKernelSlices(navigator, targetKernel)
        if (!live) return
        store.put(slicesResource, targetKernel, undefined, next.slices)
        setStarts(next.starts)
      } catch (error) {
        if (live) reportBackgroundReadError("slices.progress", error)
      }
      if (live) timer = setTimeout(() => { void read() }, transitionReadMs)
    }
    void read()
    return () => { live = false; clearTimeout(timer) }
  }, [navigator, store, kernelId, active, movingIds])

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
        const message = error instanceof Error ? error.message : String(error)
        const now = await settledSlice(navigator, targetKernel, sliceId, message)
        const entry = now ?? priorEntry
        if (entry) {
          const latest = store.view(slicesResource, targetKernel, undefined)
          const base = latest.state === "data" ? latest.data : before
          store.put(slicesResource, targetKernel, undefined, replaceSlice(base, entry))
        }
        const unanswered = gotNoAnswer(message)
        // The work goes on or is done; only this window stopped waiting for it.
        if (unanswered && now && (now.status === phase || now.status === (phase === "starting" ? "running" : "stopped"))) return
        // Without an answer the start may still be on its way, so nothing is said to be back.
        if (now && !unanswered) confirmedAfterRefusal.current.set(sliceId, now.status)
        else confirmedAfterRefusal.current.delete(sliceId)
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

  const removeAction = useKeyedAction(
    "slices.remove",
    (sliceId: string) => sliceId,
    async (sliceId: string) => {
      const targetKernel = kernelId
      if (!targetKernel) return
      setPendingById(prev => ({ ...prev, [sliceId]: "removing" }))
      try {
        await deleteKernelSlice(navigator, targetKernel, sliceId)
        const latest = store.view(slicesResource, targetKernel, undefined)
        const base = latest.state === "data" ? latest.data : []
        store.put(slicesResource, targetKernel, undefined, base.filter(entry => entry.id !== sliceId))
        confirmedAfterRefusal.current.delete(sliceId)
        if (mountedRef.current && activeKernelRef.current === targetKernel) {
          setStarts(prev => {
            if (!(sliceId in prev)) return prev
            const next = { ...prev }
            delete next[sliceId]
            return next
          })
          setSelectedId(prev => {
            if (prev !== sliceId) return prev
            inspectSeq.current++
            setInspection(null)
            return null
          })
        }
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error)
        const now = await settledSlice(navigator, targetKernel, sliceId, message)
        if (now) {
          const latest = store.view(slicesResource, targetKernel, undefined)
          const base = latest.state === "data" ? latest.data : []
          store.put(slicesResource, targetKernel, undefined, replaceSlice(base, now))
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
    {
      failureMessage: sliceId => `Couldn’t remove ${sliceLabel(sliceId)}`,
      failureDetails: () => ({
        machineName: kernelId ? navigator.kernels?.get().byId[kernelId]?.name : undefined,
        reason: sliceFailureReason,
      }),
    },
  )

  const repair = useCallback(
    async (sliceId?: string) => {
      const targetKernel = kernelId
      if (!targetKernel || repairing) return
      setRepairing(true)
      setRepairError(null)
      try {
        await repairKernelSlices(navigator, targetKernel)
        if (!mountedRef.current || activeKernelRef.current !== targetKernel) return
        setRepairing(false)
        if (sliceId) await startAction.run(sliceId)
        else await refreshAction.run()
      } catch (error) {
        if (!mountedRef.current || activeKernelRef.current !== targetKernel) return
        setRepairError(sliceRepairFailureText(error))
        setRepairing(false)
      }
    },
    [navigator, kernelId, repairing, startAction, refreshAction],
  )

  const selected = selectedId ? slices.find(entry => entry.id === selectedId) ?? null : null

  return {
    slices,
    loaded,
    loadError,
    refreshing: refreshAction.busy,
    repairing,
    repairError,
    selected,
    inspection,
    pendingById,
    starts,
    refresh: refreshAction.run,
    repair,
    inspect: loadInspection,
    closeInspection,
    start: startAction.run,
    stop: stopAction.run,
    remove: removeAction.run,
  }
}
