// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState } from "react"
import { assistantToolLoadingResource, kernelCanReadToolLoading, roomAgentToolLoadingResource, type DataStore, type KernelId, type KernelToolLoading, type OutlineKernel, type ToolLoadingMode, type ToolLoadingSettings, type ToolLoadingTarget } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

const modeLabel = (mode: ToolLoadingMode): string => mode === "upfront" ? "Ready upfront" : "Load as needed"
// Protocol 1051 introduced agents.assistant_tool_loading and agents.room_agent_tool_loading.
const toolLoadingExpectedProtocolVersion = 1051

type SupportState = "unknown" | "supported" | "unsupported"

interface ToolLoadingStoreBucket {
  epoch: number
  retired: boolean
  support: WeakMap<KernelToolLoading, Map<KernelId, boolean>>
  readonly nextReadSeq: Map<KernelId, number>
  readonly committedSeq: Map<KernelId, number>
}

const toolLoadingBuckets = new WeakMap<DataStore, ToolLoadingStoreBucket>()

function toolLoadingBucketFor(store: DataStore): ToolLoadingStoreBucket {
  let bucket = toolLoadingBuckets.get(store)
  if (!bucket) {
    bucket = { epoch: 0, retired: false, support: new WeakMap(), nextReadSeq: new Map(), committedSeq: new Map() }
    toolLoadingBuckets.set(store, bucket)
    store.onRetired(() => {
      const signedOut = typeof store.principal === "function" ? store.principal() === null : true
      bucket!.epoch += 1
      bucket!.retired = signedOut
      bucket!.support = new WeakMap()
      bucket!.nextReadSeq.clear()
      bucket!.committedSeq.clear()
    })
    store.onSettledAfterRetirement(() => {
      bucket!.retired = false
    })
  }
  return bucket
}

function takeReadSeq(bucket: ToolLoadingStoreBucket, kernelId: KernelId): number {
  const next = (bucket.nextReadSeq.get(kernelId) ?? 0) + 1
  bucket.nextReadSeq.set(kernelId, next)
  return next
}

function advanceCommittedSeq(bucket: ToolLoadingStoreBucket, kernelId: KernelId): number {
  const seq = takeReadSeq(bucket, kernelId)
  bucket.committedSeq.set(kernelId, seq)
  return seq
}

function readCachedSupport(bucket: ToolLoadingStoreBucket, service: KernelToolLoading, kernelId: KernelId): SupportState {
  if (bucket.retired) return "unknown"
  const cached = bucket.support.get(service)?.get(kernelId)
  return cached === true ? "supported" : cached === false ? "unsupported" : "unknown"
}

function writeCachedSupport(bucket: ToolLoadingStoreBucket, service: KernelToolLoading, kernelId: KernelId, supported: boolean): void {
  let byKernel = bucket.support.get(service)
  if (!byKernel) {
    byKernel = new Map()
    bucket.support.set(service, byKernel)
  }
  byKernel.set(kernelId, supported)
}

export function useToolLoading(service: KernelToolLoading, kernel: OutlineKernel) {
  const kernelId = kernel.id
  const connected = kernelCanReadToolLoading(kernel)
  const expectedByProtocol = kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= toolLoadingExpectedProtocolVersion
  const store = useDataStore()
  const bucket = toolLoadingBucketFor(store)
  const assistantView = useResource(assistantToolLoadingResource, kernelId, undefined)
  const roomAgentView = useResource(roomAgentToolLoadingResource, kernelId, undefined)
  const cachedSupport = readCachedSupport(bucket, service, kernelId)
  const [support, setSupport] = useState<{ readonly kernelId: KernelId; readonly state: SupportState }>(() => ({ kernelId, state: cachedSupport }))
  const [failed, setFailed] = useState<{ readonly kernelId: KernelId; readonly value: boolean }>({ kernelId, value: false })
  const [revision, setRevision] = useState(0)
  const [retireEpoch, setRetireEpoch] = useState(() => bucket.epoch)

  useEffect(() => {
    const stopRetired = store.onRetired(() => {
      setRetireEpoch(n => n + 1)
      setSupport({ kernelId, state: "unknown" })
      setFailed({ kernelId, value: false })
    })
    const stopSettled = store.onSettledAfterRetirement(() => setRetireEpoch(n => n + 1))
    return () => { stopRetired(); stopSettled() }
  }, [store, kernelId])

  const supportState: SupportState = support.kernelId === kernelId && support.state !== "unknown" ? support.state : cachedSupport
  const readFailed = failed.kernelId === kernelId && failed.value
  const assistantAction = useOptimisticResourceAction("tool-loading.set", {
    resource: assistantToolLoadingResource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, mode: ToolLoadingMode) => mode,
    send: async (mode: ToolLoadingMode) => {
      advanceCommittedSeq(bucket, kernelId)
      const next = await service.write(kernelId, "assistant", mode)
      advanceCommittedSeq(bucket, kernelId)
      return next
    },
    failureMessage: "Couldn’t update Assistant tool loading",
    failureDetails: previous => previous ? { revertedTo: modeLabel(previous) } : undefined,
  })
  const roomAgentAction = useOptimisticResourceAction("tool-loading.set", {
    resource: roomAgentToolLoadingResource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, mode: ToolLoadingMode) => mode,
    send: async (mode: ToolLoadingMode) => {
      advanceCommittedSeq(bucket, kernelId)
      const next = await service.write(kernelId, "roomAgent", mode)
      advanceCommittedSeq(bucket, kernelId)
      return next
    },
    failureMessage: "Couldn’t update Room agent tool loading",
    failureDetails: previous => previous ? { revertedTo: modeLabel(previous) } : undefined,
  })
  useEffect(() => {
    if (!connected || bucket.retired) return
    let live = true
    let stop: (() => void) | null = null
    const startEpoch = bucket.epoch
    setFailed({ kernelId, value: false })

    const commitRead = (readSeq: number, value: ToolLoadingSettings, assistantFence: () => boolean, roomAgentFence: () => boolean) => {
      if (bucket.retired || bucket.epoch !== startEpoch) return
      if (readSeq <= (bucket.committedSeq.get(kernelId) ?? 0)) return
      bucket.committedSeq.set(kernelId, readSeq)
      if (assistantFence()) store.put(assistantToolLoadingResource, kernelId, undefined, value.assistant)
      if (roomAgentFence()) store.put(roomAgentToolLoadingResource, kernelId, undefined, value.roomAgent)
    }

    const readOnce = async () => {
      const readSeq = takeReadSeq(bucket, kernelId)
      const assistantFence = assistantAction.fence()
      const roomAgentFence = roomAgentAction.fence()
      try {
        const value = await service.read(kernelId)
        commitRead(readSeq, value, assistantFence, roomAgentFence)
        if (live) setFailed({ kernelId, value: false })
      } catch (err) {
        if (live) setFailed({ kernelId, value: true })
        throw err
      }
    }

    const startPolling = (immediate: boolean) => {
      if (!live || bucket.retired || bucket.epoch !== startEpoch) return
      stop = pollWhileVisible(readOnce, { intervalMs: 5000, immediate })
    }

    const known = readCachedSupport(bucket, service, kernelId)
    if (known === "supported") {
      setSupport({ kernelId, state: "supported" })
      startPolling(true)
      return () => { live = false; stop?.() }
    }
    if (known === "unsupported") {
      setSupport({ kernelId, state: "unsupported" })
      setFailed({ kernelId, value: false })
      return () => { live = false }
    }

    let supportsSettled = false
    let supportsFailed = false
    let earlyRead: {
      readonly readSeq: number
      readonly promise: Promise<{ readonly ok: true; readonly value: ToolLoadingSettings } | { readonly ok: false; readonly error: unknown }>
      readonly assistantFence: () => boolean
      readonly roomAgentFence: () => boolean
    } | null = null

    const supportsPromise = (() => {
      try {
        return Promise.resolve(service.supports(kernelId))
      } catch (error) {
        return Promise.reject(error)
      }
    })()
    void supportsPromise.then(
      () => { supportsSettled = true },
      () => { supportsSettled = true; supportsFailed = true },
    )

    if (expectedByProtocol) {
      // Issue GetUserConfig in the same RTT as GetUserConfigSchema unless supports() already settled/failed immediately.
      void Promise.resolve().then(() => Promise.resolve()).then(() => {
        if (!live || supportsSettled || supportsFailed || bucket.retired || bucket.epoch !== startEpoch) return
        const readSeq = takeReadSeq(bucket, kernelId)
        const assistantFence = assistantAction.fence()
        const roomAgentFence = roomAgentAction.fence()
        const promise = Promise.resolve()
          .then(() => service.read(kernelId))
          .then(
            value => ({ ok: true as const, value }),
            error => ({ ok: false as const, error }),
          )
        earlyRead = { readSeq, promise, assistantFence, roomAgentFence }
      })
    }

    void supportsPromise.then(async ok => {
      if (bucket.retired || bucket.epoch !== startEpoch) return
      writeCachedSupport(bucket, service, kernelId, ok)
      if (live) setSupport({ kernelId, state: ok ? "supported" : "unsupported" })
      if (!ok) {
        if (live) setFailed({ kernelId, value: false })
        return
      }
      if (earlyRead) {
        const result = await earlyRead.promise
        if (bucket.retired || bucket.epoch !== startEpoch) return
        if (result.ok) {
          commitRead(earlyRead.readSeq, result.value, earlyRead.assistantFence, earlyRead.roomAgentFence)
          if (live) setFailed({ kernelId, value: false })
        } else {
          if (live) setFailed({ kernelId, value: true })
        }
        startPolling(false)
        return
      }
      if (live) {
        startPolling(true)
      } else {
        await readOnce().catch(() => {})
      }
    }).catch(() => {
      if (live) setFailed({ kernelId, value: true })
    })
    return () => { live = false; stop?.() }
  }, [service, kernelId, connected, expectedByProtocol, store, bucket, revision, retireEpoch])
  const retry = useCallback(() => {
    setFailed({ kernelId, value: false })
    setRevision(value => value + 1)
  }, [kernelId])
  const writeOn = async (id: KernelId, target: ToolLoadingTarget, mode: ToolLoadingMode): Promise<void> => {
    const known = readCachedSupport(bucket, service, id)
    if (known === "supported" || (known === "unknown" && await service.supports(id))) {
      advanceCommittedSeq(bucket, id)
      await service.write(id, target, mode)
      advanceCommittedSeq(bucket, id)
    }
  }
  // Remembered values stay visible across reconnects and reload while support is revalidated; a confirmed unsupported kernel hides the rows.
  const value: ToolLoadingSettings | null = !bucket.retired && supportState !== "unsupported" && assistantView.state === "data" && roomAgentView.state === "data"
    ? { assistant: assistantView.data, roomAgent: roomAgentView.data }
    : null
  const knownOrExpected = supportState === "supported" || (supportState === "unknown" && expectedByProtocol)
  const error = !bucket.retired && connected && knownOrExpected && value === null && readFailed
  const pending = !bucket.retired && connected && knownOrExpected && value === null && !error
  return {
    value,
    pending,
    error,
    retry,
    setAssistant: assistantAction.run,
    setRoomAgent: roomAgentAction.run,
    writeOn,
  }
}
