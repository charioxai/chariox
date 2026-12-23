// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useState } from "react"
import { AgentPointerMark } from "../ui/agent-pointer-mark.js"
import { excludeCaptureNode } from "../screenshot/capture-exclusions.js"
import { agentPointerPlace, type AgentPointerPlace } from "./agent-pointer.js"
import type { BrowserView, KernelBrowserController } from "./controller.js"

const pollMs = 300

/** The pointer of the agent working in the shown Tab, read while that agent works (null otherwise). */
export function useAgentPointer(controller: KernelBrowserController, view: BrowserView | null, actorId: string | undefined, working: boolean): AgentPointerPlace | null {
  // A position belongs to the agent, Tab and generation it was read for: another agent taking the Tab never inherits it.
  const [read, setRead] = useState<{ actorId: string; tabId: string; generation: number; place: AgentPointerPlace } | null>(null)
  const tabId = view?.tab.tab_id, generation = view?.generation
  useEffect(() => {
    if (!tabId || generation === undefined || !actorId || !working) { setRead(previous => previous === null ? previous : null); return }
    let stopped = false, timer: ReturnType<typeof setTimeout> | undefined
    const schedule = () => {
      if (stopped || timer !== undefined || document.visibilityState === "hidden") return
      timer = setTimeout(() => { timer = undefined; void reading() }, pollMs)
    }
    const reading = async () => {
      if (stopped || document.visibilityState === "hidden") return
      try {
        const response = await controller.bandClient()?.send<{ KernelBrowser?: { result?: unknown } }>({ KernelBrowser: { command: { op: "display_actors", tab_id: tabId, generation } } })
        const next = stopped ? null : agentPointerPlace(response?.KernelBrowser?.result ?? response?.KernelBrowser, actorId, tabId)
        if (!stopped) setRead(previous => {
          if (next === null) return previous === null ? previous : null
          return previous && previous.actorId === actorId && previous.tabId === tabId && previous.generation === generation && previous.place.x === next.x && previous.place.y === next.y && previous.place.color === next.color ? previous : { actorId, tabId, generation, place: next }
        })
      } catch { /* the next read retries; the last position stays */ }
      schedule()
    }
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        if (timer !== undefined) { clearTimeout(timer); timer = undefined }
      } else {
        void reading()
      }
    }
    document.addEventListener("visibilitychange", onVisibility)
    if (document.visibilityState !== "hidden") void reading()
    return () => { stopped = true; document.removeEventListener("visibilitychange", onVisibility); clearTimeout(timer) }
  }, [controller, tabId, generation, actorId, working])
  return read && read.actorId === actorId && read.tabId === tabId && read.generation === generation ? read.place : null
}

export type AgentPointerShown = AgentPointerPlace & { readonly name: string; readonly dimmed: boolean }

/** The agent's pointer over the page: an arrow and the agent's name, dimmed while the person drives. `left`/`top` are the pointer's tip in the page area. */
export const AgentPointer = memo(function AgentPointer({ pointer, left, top }: { pointer: AgentPointerShown; left: number; top: number }) {
  return <AgentPointerMark name={pointer.name} color={pointer.color} dimmed={pointer.dimmed} left={left} top={top} nodeRef={element => { if (element) excludeCaptureNode(element) }} />
})
