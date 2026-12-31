// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useEffect } from "react"
import { browserH264Resource, type KernelBrowserH264, type KernelId } from "@chariox/terminal-domain"
import { usePanelVisibility } from "../panel-visibility.js"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

export function useBrowserH264(service: KernelBrowserH264, kernelId: KernelId) {
  const store = useDataStore()
  const visibility = usePanelVisibility()
  const view = useResource(browserH264Resource, kernelId, undefined)
  const action = useOptimisticResourceAction("browser-h264.set", {
    resource: browserH264Resource,
    kernel: kernelId,
    params: undefined,
    predict: (_previous, on: boolean) => on,
    send: (on: boolean) => service.write(kernelId, on),
    failureMessage: "Couldn’t update H.264 video",
    failureDetails: previous => previous === undefined ? undefined : { revertedTo: previous ? "On" : "Off" },
  })
  useEffect(() => {
    let live = true
    const stop = pollWhileVisible(async () => {
      const current = action.fence()
      const value = await service.read(kernelId)
      if (live && current()) store.put(browserH264Resource, kernelId, undefined, value)
    }, { intervalMs: 5000, visibility })
    return () => { live = false; stop() }
  }, [service, kernelId, store, visibility])
  return { value: view.state === "data" ? view.data : null, run: action.run }
}
