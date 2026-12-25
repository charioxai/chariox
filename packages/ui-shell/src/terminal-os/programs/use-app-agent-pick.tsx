// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// `chariox.ui.pickAgent`: the App's page asks, the person chooses in Chariox's own list, and the page gets only that agent.
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { deferredChunk } from "../deferred-chunk.js"
import type { AppKnownAgent, AppPickedAgent } from "./app-view-chrome-bridge.js"

type Picker = typeof import("../agents-panel/agent-picker.js")["AgentPicker"]
type Pick = { readonly Picker: Picker; readonly known: AppKnownAgent | undefined; readonly done: (agent: AppPickedAgent | null) => void }

const pickerChunk = deferredChunk("agent-picker.load", () => import("../agents-panel/agent-picker.js"))

export function useAppAgentPick({ navigator, kernelId, installationId, appName, phone, onClosed }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly installationId: string
  readonly appName: string
  readonly phone: boolean
  /** The list closed: the App's page, inert while it was open, takes the keyboard back. */
  readonly onClosed: () => void
}): { readonly pickAgent: (known?: AppKnownAgent) => Promise<AppPickedAgent | null>; readonly closeAgentPick: () => void; readonly agentPicker: ReactNode } {
  const [pick, setPick] = useState<Pick | null>(null)
  const open = useRef<((agent: AppPickedAgent | null) => void) | null>(null)
  const closed = useRef(onClosed)
  closed.current = onClosed
  const pickAgent = useCallback((known?: AppKnownAgent) => new Promise<AppPickedAgent | null>((resolve, reject) => {
    if (open.current) {
      reject(Object.assign(new Error("The list of agents is already open"), { code: "AGENT_PICK_OPEN" }))
      return
    }
    const done = (agent: AppPickedAgent | null) => {
      if (open.current !== done) return
      open.current = null
      setPick(null)
      resolve(agent)
    }
    open.current = done
    void pickerChunk.load().then(
      ({ AgentPicker }) => { if (open.current === done) setPick({ Picker: AgentPicker, known, done }) },
      () => {
        if (open.current !== done) return
        open.current = null
        reject(Object.assign(new Error("The list of agents could not be opened"), { code: "AGENT_PICK_FAILED" }))
      },
    )
  }), [])
  const closeAgentPick = useCallback(() => open.current?.(null), [])
  useEffect(() => closeAgentPick, [closeAgentPick])
  const shown = useRef(false)
  useEffect(() => {
    if (shown.current && !pick) closed.current()
    shown.current = pick !== null
  }, [pick])
  return {
    pickAgent,
    closeAgentPick,
    agentPicker: pick ? <pick.Picker navigator={navigator} kernelId={kernelId} installationId={installationId} appName={appName} phone={phone} known={pick.known} done={pick.done} /> : null,
  }
}
