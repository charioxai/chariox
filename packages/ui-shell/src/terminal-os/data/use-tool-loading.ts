// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect, useState } from "react"
import { assistantToolLoadingResource, kernelCanReadToolLoading, roomAgentToolLoadingResource, type KernelId, type KernelToolLoading, type OutlineKernel, type ToolLoadingMode, type ToolLoadingSettings, type ToolLoadingTarget } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

const modeLabel = (mode: ToolLoadingMode): string => mode === "upfront" ? "Ready upfront" : "Load as needed"

type SupportState = "unknown" | "supported" | "unsupported"

export function useToolLoading(service: KernelToolLoading, kernel: OutlineKernel) {
  const kernelId = kernel.id
  const connected = kernelCanReadToolLoading(kernel)
  const store = useDataStore()
  const assistantView = useResource(assistantToolLoadingResource, kernelId, undefined)
  const roomAgentView = useResource(roomAgentToolLoadingResource, kernelId, undefined)
  const [support, setSupport] = useState<{ readonly kernelId: KernelId; readonly state: SupportState }>({ kernelId, state: "unknown" })
  const supportState: SupportState = support.kernelId === kernelId ? support.state : "unknown"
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
    void Promise.resolve().then(() => service.supports(kernelId)).then(ok => {
      if (!live) return
      setSupport({ kernelId, state: ok ? "supported" : "unsupported" })
      if (!ok) return
      // A setting changes only when a person sets it: a minute keeps another viewer's change in reach without a request every five seconds.
      stop = pollWhileVisible(async () => {
        const assistantFence = assistantAction.fence()
        const roomAgentFence = roomAgentAction.fence()
        const value = await service.read(kernelId)
        if (!live) return
        if (assistantFence()) store.put(assistantToolLoadingResource, kernelId, undefined, value.assistant)
        if (roomAgentFence()) store.put(roomAgentToolLoadingResource, kernelId, undefined, value.roomAgent)
      }, { intervalMs: 60_000, retryFloorMs: 5_000 })
    }).catch(() => {
      // Transient schema read failure keeps any remembered rows visible until the next check succeeds.
    })
    return () => { live = false; stop?.() }
  }, [service, kernelId, connected, store])
  const writeOn = async (id: KernelId, target: ToolLoadingTarget, mode: ToolLoadingMode): Promise<void> => {
    if (await service.supports(id)) await service.write(id, target, mode)
  }
  // Remembered values stay visible across reconnects and reload while support is revalidated; a confirmed unsupported kernel hides the rows.
  const value: ToolLoadingSettings | null = supportState !== "unsupported" && assistantView.state === "data" && roomAgentView.state === "data"
    ? { assistant: assistantView.data, roomAgent: roomAgentView.data }
    : null
  return {
    value,
    setAssistant: assistantAction.run,
    setRoomAgent: roomAgentAction.run,
    writeOn,
  }
}
