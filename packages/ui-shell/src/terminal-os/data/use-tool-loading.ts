// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState } from "react"
import { assistantToolLoadingResource, kernelCanReadToolLoading, roomAgentToolLoadingResource, type KernelId, type KernelToolLoading, type OutlineKernel, type ToolLoadingMode, type ToolLoadingSettings, type ToolLoadingTarget } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

const modeLabel = (mode: ToolLoadingMode): string => mode === "upfront" ? "Ready upfront" : "Load as needed"
// Protocol 1051 introduced agents.assistant_tool_loading and agents.room_agent_tool_loading.
const toolLoadingExpectedProtocolVersion = 1051

type SupportState = "unknown" | "supported" | "unsupported"

export function useToolLoading(service: KernelToolLoading, kernel: OutlineKernel) {
  const kernelId = kernel.id
  const connected = kernelCanReadToolLoading(kernel)
  const expectedByProtocol = kernel.connectivity.state === "connected" && (kernel.connectivity.protocol ?? 0) >= toolLoadingExpectedProtocolVersion
  const store = useDataStore()
  const assistantView = useResource(assistantToolLoadingResource, kernelId, undefined)
  const roomAgentView = useResource(roomAgentToolLoadingResource, kernelId, undefined)
  const [support, setSupport] = useState<{ readonly kernelId: KernelId; readonly state: SupportState }>({ kernelId, state: "unknown" })
  const [failed, setFailed] = useState<{ readonly kernelId: KernelId; readonly value: boolean }>({ kernelId, value: false })
  const [revision, setRevision] = useState(0)
  const supportState: SupportState = support.kernelId === kernelId ? support.state : "unknown"
  const readFailed = failed.kernelId === kernelId && failed.value
  const assistantAction = useOptimisticResourceAction("tool-loading.set", {
    resource: assistantToolLoadingResource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, mode: ToolLoadingMode) => mode,
    send: (mode: ToolLoadingMode) => service.write(kernelId, "assistant", mode),
    failureMessage: "Couldn’t update Assistant tool loading",
    failureDetails: previous => previous ? { revertedTo: modeLabel(previous) } : undefined,
  })
  const roomAgentAction = useOptimisticResourceAction("tool-loading.set", {
    resource: roomAgentToolLoadingResource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, mode: ToolLoadingMode) => mode,
    send: (mode: ToolLoadingMode) => service.write(kernelId, "roomAgent", mode),
    failureMessage: "Couldn’t update Room agent tool loading",
    failureDetails: previous => previous ? { revertedTo: modeLabel(previous) } : undefined,
  })
  useEffect(() => {
    if (!connected) return
    let live = true
    let stop: (() => void) | null = null
    setFailed({ kernelId, value: false })
    void Promise.resolve().then(() => service.supports(kernelId)).then(ok => {
      if (!live) return
      setSupport({ kernelId, state: ok ? "supported" : "unsupported" })
      if (!ok) { setFailed({ kernelId, value: false }); return }
      stop = pollWhileVisible(async () => {
        const assistantFence = assistantAction.fence()
        const roomAgentFence = roomAgentAction.fence()
        try {
          const value = await service.read(kernelId)
          if (!live) return
          setFailed({ kernelId, value: false })
          if (assistantFence()) store.put(assistantToolLoadingResource, kernelId, undefined, value.assistant)
          if (roomAgentFence()) store.put(roomAgentToolLoadingResource, kernelId, undefined, value.roomAgent)
        } catch (err) {
          if (live) setFailed({ kernelId, value: true })
          throw err
        }
      }, { intervalMs: 5000 })
    }).catch(() => {
      if (!live) return
      setFailed({ kernelId, value: true })
    })
    return () => { live = false; stop?.() }
  }, [service, kernelId, connected, store, revision])
  const retry = useCallback(() => {
    setFailed({ kernelId, value: false })
    setRevision(value => value + 1)
  }, [kernelId])
  const writeOn = async (id: KernelId, target: ToolLoadingTarget, mode: ToolLoadingMode): Promise<void> => {
    if (await service.supports(id)) await service.write(id, target, mode)
  }
  // Remembered values stay visible across reconnects and reload while support is revalidated; a confirmed unsupported kernel hides the rows.
  const value: ToolLoadingSettings | null = supportState !== "unsupported" && assistantView.state === "data" && roomAgentView.state === "data"
    ? { assistant: assistantView.data, roomAgent: roomAgentView.data }
    : null
  const knownOrExpected = supportState === "supported" || (supportState === "unknown" && expectedByProtocol)
  const error = connected && knownOrExpected && value === null && readFailed
  const pending = connected && knownOrExpected && value === null && !error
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
