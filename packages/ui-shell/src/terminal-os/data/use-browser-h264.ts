// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { useCallback, useEffect, useState } from "react"
import { browserH264Resource, type KernelBrowserH264, type KernelId } from "@chariox/terminal-domain"
import { pollWhileVisible } from "../visible-poll.js"
import { useDataStore } from "./data-context.js"
import { useResource } from "./use-resource.js"
import { useOptimisticResourceAction } from "./use-action.js"

export function useBrowserH264(service: KernelBrowserH264, kernelId: KernelId) {
  const store = useDataStore()
  const view = useResource(browserH264Resource, kernelId, undefined)
  const [error, setError] = useState(false)
  const [revision, setRevision] = useState(0)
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
    setError(false)
    const stop = pollWhileVisible(async () => {
      const current = action.fence()
      try {
        const value = await service.read(kernelId)
        if (!live) return
        setError(false)
        if (current()) store.put(browserH264Resource, kernelId, undefined, value)
      } catch (err) {
        if (live) setError(true)
        throw err
      }
    }, { intervalMs: 5000 })
    return () => { live = false; stop() }
  }, [service, kernelId, store, revision])
  const retry = useCallback(() => { setError(false); setRevision(value => value + 1) }, [])
  return { value: view.state === "data" ? view.data : null, error: view.state !== "data" && error, retry, run: action.run }
}
