// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { usageLimitResumeResource, type KernelId, type KernelUsageLimitResume, type UsageLimitResume } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

export function useUsageLimitResume(service: KernelUsageLimitResume, kernelId: KernelId) {
  const store = useDataStore()
  const view = useResource(usageLimitResumeResource, kernelId, undefined)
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
    // A setting changes only when a person sets it: a minute keeps another viewer's change in reach without a request every five seconds.
    const stop = pollWhileVisible(async () => {
      const current = action.fence()
      const value = await service.read(kernelId)
      if (live && current()) store.put(usageLimitResumeResource, kernelId, undefined, value)
    }, { intervalMs: 60_000, retryFloorMs: 5_000 })
    return () => { live = false; stop() }
  }, [service, kernelId, store])
  /** The same choice sent to another machine (Apply to all machines): that machine's own resource is read again by its own row. */
  const writeOn = async (id: KernelId, choice: UsageLimitResume): Promise<void> => { await service.write(id, choice) }
  return { value: view.state === "data" ? view.data : null, run: action.run, writeOn }
}
