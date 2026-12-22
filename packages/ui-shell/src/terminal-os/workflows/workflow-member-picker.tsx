// SPDX-License-Identifier: AGPL-3.0-only
import { memo, useEffect, useRef, useState } from "react"
import { agentDisplayName } from "@chariox/terminal-domain"
import type { RuntimeSessionSummary, RuntimeWorkflowSummary } from "@chariox/kernel-transport/runtime-types"
import { useCompact } from "../use-compact.js"
import { Overlay } from "../overlay.js"
import { useMenuKeys } from "../use-choice-menu.js"
import { Icon } from "../icon.js"
import type { WorkflowSession } from "./workflow-session.js"

/** The prototype's member picker creates in the Room, then adds the acknowledged agent. */
export const WorkflowMemberPicker = memo(function WorkflowMemberPicker({ session, workflow, controller, run, added, trigger }: { readonly session: RuntimeSessionSummary; readonly workflow: RuntimeWorkflowSummary; readonly controller: WorkflowSession; readonly run: (action: () => Promise<unknown>) => void; readonly trigger: HTMLElement; readonly added: () => void }) {
  const menu = useRef<HTMLDivElement>(null)
  const phone = useCompact()
  useMenuKeys(phone ? null : trigger, menu, added)
  useEffect(() => menu.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus(), [trigger])
  const pending = useRef(false)
  const [busy, setBusy] = useState(false)
  const add = (action: () => Promise<unknown>) => {
    if (pending.current) return
    pending.current = true; setBusy(true)
    run(async () => { try { await action(); added() } finally { pending.current = false; setBusy(false) } })
  }
  const available = session.agents?.filter(agent => !workflow.nodes?.some(node => node.agent_id === agent.id)) ?? []
  const choices = <>
    <button type="button" className="inner-list-row nav-row" disabled={busy} onClick={() => add(() => controller.addAgentNode(workflow.id))}><Icon name="plus" /><span>Create agent</span></button>
    {available.map(agent => <button key={agent.id} type="button" className="inner-list-row nav-row" disabled={busy} aria-label={`Add ${agentDisplayName(agent)} from Room`} onClick={() => add(() => controller.design({ kind: "node_add", workflow_id: workflow.id, node: { id: crypto.randomUUID(), agent_id: agent.id, label: agentDisplayName(agent) } }))}><Icon name="agent" /><span>{agentDisplayName(agent)}</span><small>From Room</small></button>)}
  </>
  return phone ? <Overlay label="Add to workflow" className="phone-workflow-picker" deferFocus="after-transition" onClose={added}>{choices}</Overlay>
    : <div ref={menu} role="menu" className="workflow-member-picker" aria-label="Add to workflow">{choices}</div>
})
