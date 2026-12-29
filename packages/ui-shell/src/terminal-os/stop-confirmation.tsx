// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { Checkbox } from "../design-system/Checkbox.js"
import { useEffect, useState } from "react"
import type { AgentRef, ClientStorage, RoomStopTarget, StopScope } from "@chariox/terminal-domain"
import { loadStopWithoutAsking, saveStopWithoutAsking } from "@chariox/terminal-os-model"
import { ActionControl } from "./action-control.js"
import { Overlay } from "./overlay.js"

/** The kernel's labels already name each thing ("sub-agent reviewer"), so the list is them as they are. */
export const stopConfirmationText = (agentName: string, ends: readonly RoomStopTarget[]): string =>
  `Stop ${agentName}? It is waiting on ${ends.map(end => end.label).join(", ")}. These will stop too.`

/** The agent the popup asks about, as it was when it opened: its name, and the scope the person approves (the list it shows). */
interface Asked { readonly agent: AgentRef; readonly name: string; readonly scope: StopScope }

const sameAgent = (agent: AgentRef | null, other: AgentRef) => agent !== null && agent.kernelId === other.kernelId && agent.sessionId === other.sessionId && agent.agentId === other.agentId

/**
 * Stop, asked first when it ends what the agent waits on as well as its turn. With nothing to end, or once the person
 * chose "Don't ask again", it stops at once. The popup stays bound to the agent it opened for: shell shortcuts still
 * run under it, and one that moves the Prompt bar to another agent, Room or kernel closes it. The Stop carries what the
 * person saw (the running turn, the listed waits); when the kernel's read just before it shows otherwise, nothing is
 * sent and the popup asks about what is there now, or, where a press would not ask, the Stop goes once more as it is now.
 */
export function useStopConfirmation(storage: ClientStorage, agent: AgentRef | null, agentName: string, working: boolean, ends: readonly RoomStopTarget[], stop: (agent: AgentRef, scope: StopScope, rescoped: (scope: StopScope) => boolean | void) => void) {
  const [asking, setAsking] = useState<Asked | null>(null)
  const [dontAsk, setDontAsk] = useState(false)
  useEffect(() => { if (asking && !sameAgent(agent, asking.agent)) setAsking(null) }, [agent?.kernelId, agent?.sessionId, agent?.agentId, asking])
  const ask = (asked: Asked) => { setDontAsk(false); setAsking(asked) }
  // Stop asks only when it ends a list, and not once the person chose "Don't ask again".
  const asks = (scope: StopScope) => scope.ends.length > 0 && !loadStopWithoutAsking(storage)
  // The kernel's scope goes through the same rule as a press: it is asked about, or sent once as it is now. With nothing
  // left to stop the button shows what the agent does now; a second change is said as a Stop that did not take.
  const stopWithin = (asked: Asked, again = true) => stop(asked.agent, asked.scope, scope => {
    if (asks(scope)) { ask({ ...asked, scope }); return }
    if (!scope.turn && scope.ends.length === 0) return
    if (!again) return false
    stopWithin({ ...asked, scope }, false)
  })
  const press = () => {
    if (!agent) return
    const asked = { agent, name: agentName, scope: { turn: working, ends } }
    if (asks(asked.scope)) ask(asked)
    else stopWithin(asked)
  }
  const cancel = () => setAsking(null)
  const confirm = (asked: Asked) => { if (dontAsk) saveStopWithoutAsking(storage, true); cancel(); stopWithin(asked) }
  const confirmation = asking && sameAgent(agent, asking.agent) ? (
    <Overlay label="Stop agent" className="app-popup window-close-popup" layer="app-popup-layer" onClose={cancel}>
      <div className="app-popup-body" data-stop-confirmation data-prompt-owned="true">
        <p>{stopConfirmationText(asking.name, asking.scope.ends)}</p>
        <label className="machines-launch-check"><Checkbox data-action="stop-without-asking" checked={dontAsk} onChange={event => setDontAsk(event.target.checked)} /> Don't ask again</label>
        <div className="work-editor-actions">
          <ActionControl action="agent.wait_cancel"><button type="button" data-autofocus data-action="cancel-stop" onClick={cancel}>Cancel</button></ActionControl>
          <ActionControl action="agent.wait_cancel"><button type="button" className="work-editor-save" data-action="confirm-stop" onClick={() => confirm(asking)}>Stop</button></ActionControl>
        </div>
      </div>
    </Overlay>
  ) : null
  return { press, confirmation }
}
