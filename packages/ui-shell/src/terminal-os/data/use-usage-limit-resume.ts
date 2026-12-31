// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState } from "react"
import { usageLimitResumeResource, type KernelId, type KernelUsageLimitResume, type UsageLimitResume } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

export function useUsageLimitResume(service: KernelUsageLimitResume, kernelId: KernelId) {
  const store = useDataStore()
  const view = useResource(usageLimitResumeResource, kernelId, undefined)
  const [failed, setFailed] = useState<{ readonly kernelId: KernelId; readonly value: boolean }>({ kernelId, value: false })
  const [retryEpoch, setRetryEpoch] = useState(0)
  const readFailed = failed.kernelId === kernelId && failed.value

  const action = useOptimisticResourceAction("usage-limit-resume.set", {
    resource: usageLimitResumeResource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, choice: UsageLimitResume) => choice,
    send: (choice: UsageLimitResume) => service.write(kernelId, choice),
    failureMessage: "Couldn’t update auto-resume",
    failureDetails: previous => previous ? { revertedTo: previous === "automatic" ? "Resume automatically" : "Ask every time" } : undefined,
  })
  useEffect(() => {
    let live = true
    setFailed({ kernelId, value: false })
    const stop = pollWhileVisible(async () => {
      const current = action.fence()
      try {
        const value = await service.read(kernelId)
        if (!live) return
        setFailed({ kernelId, value: false })
        if (current()) store.put(usageLimitResumeResource, kernelId, undefined, value)
      } catch (err) {
        if (live) setFailed({ kernelId, value: true })
        throw err
      }
    }, { intervalMs: 5000 })
    return () => { live = false; stop() }
  }, [service, kernelId, store, retryEpoch])

  const retryRead = useCallback(() => {
    setFailed({ kernelId, value: false })
    setRetryEpoch(n => n + 1)
  }, [kernelId])

  /** The same choice sent to another machine (Apply to all machines): that machine's own resource is read again by its own row. */
  const writeOn = async (id: KernelId, choice: UsageLimitResume): Promise<void> => { await service.write(id, choice) }
  const value = view.state === "data" ? view.data : null
  const readError = value === null && readFailed
  const pending = value === null && !readError
  return { value, pending, readError, retryRead, run: action.run, writeOn }
}
