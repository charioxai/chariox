// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { usageLimitResumeResource, type KernelId, type KernelUsageLimitResume, type UsageLimitResume } from "@chariox/terminal-domain"
import { usePanelVisibility } from "../panel-visibility.js"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

export function useUsageLimitResume(service: KernelUsageLimitResume, kernelId: KernelId) {
  const store = useDataStore()
  const visibility = usePanelVisibility()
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
    const stop = pollWhileVisible(async () => {
      const current = action.fence()
      const value = await service.read(kernelId)
      if (live && current()) store.put(usageLimitResumeResource, kernelId, undefined, value)
    }, { intervalMs: 5000, visibility })
    return () => { live = false; stop() }
  }, [service, kernelId, store, visibility])
  /** The same choice sent to another machine (Apply to all machines): that machine's own resource is read again by its own row. */
  const writeOn = async (id: KernelId, choice: UsageLimitResume): Promise<void> => { await service.write(id, choice) }
  return { value: view.state === "data" ? view.data : null, run: action.run, writeOn }
}
