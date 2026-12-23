// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { PhoneSheet } from "./phone-sheet.js"
import { memo, useEffect, useRef, useState } from "react"
import { createPortal } from "react-dom"
import { createAgentHttpTriggerRequest, createAgentScheduleTriggerRequest, readAgentVisitorAccessRequest, type AgentRef } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { HttpTriggerFields, ScheduleTriggerFields } from "./workflows/endpoint-trigger.js"

/** What the owner should know before people use the address: each has an agent of their own, or none is answered. */
const VisitorAccess = memo(function VisitorAccess({ agent, ask }: { readonly agent: AgentRef; readonly ask: (request: Record<string, unknown>) => Promise<unknown> }) {
  const [text, setText] = useState("")
  const { sessionId, agentId } = agent
  const request = useRef(ask)
  request.current = ask
  useEffect(() => {
    let open = true
    request.current(readAgentVisitorAccessRequest(sessionId, agentId)).then(response => {
      const access = (response as { AgentVisitorAccessRead?: { refused: string | null } }).AgentVisitorAccessRead
      if (!access) throw Error("The machine did not say who can use this address.")
      if (open) setText(access.refused === null
        ? "Each person who uses this address gets their own agent. These agents can read this folder but not change it, and they cannot see each other's files. Programs that call this address share one agent."
        : `Only programs can use this address: ${access.refused}.`)
    }).catch(error => {
      if (open) setText("Chariox could not check who can use this address.")
      reportUiError("agent.trigger", error)
    })
    return () => { open = false }
  }, [sessionId, agentId])
  return <p className="workflow-settings-muted" data-visitor-access aria-live="polite">{text}</p>
})

/** the + menu's HTTP and Schedule rows open the Workflows panel's trigger fields beside the menu.
 * The prompt bar sends the requests, as it does for the Notifications row. */
export const AgentTriggerMenu = memo(function AgentTriggerMenu({ kind, anchor, agent, create, ask, close, returnFocus }: { readonly kind: "http" | "schedule"; readonly anchor: HTMLElement; readonly agent: AgentRef; readonly create: (request: Record<string, unknown>) => Promise<void>; /** Any other request to the agent's machine. */ readonly ask: (request: Record<string, unknown>) => Promise<unknown>; readonly close: () => void; readonly returnFocus?: HTMLElement | null }) {
  const panel = useRef<HTMLDivElement>(null)
  const compact = useCompact()
  const focusTarget = returnFocus ?? anchor
  useChoiceMenu(anchor, panel, () => { close(); focusTarget.focus() }, kind, "beside-bottom", false, false, focusTarget)
  useFastTouchTap(panel, compact, "button:not(:disabled)", ".agent-trigger-menu")
  // A created trigger closes the form and shows in the agent's stripe; as in the Workflows panel, a refusal goes to the console.
  const add = async (request: Record<string, unknown>) => { await create(request); close() }
  const run = (action: () => Promise<unknown>) => { void Promise.resolve().then(action).catch(error => reportUiError("agent.trigger", error)) }
  return createPortal(<div ref={panel} className="provider-menu agent-trigger-menu workflow-settings" role="dialog" aria-label={kind === "http" ? "HTTP trigger" : "Schedule trigger"} tabIndex={-1}>
    <PhoneSheet back={close} opener={anchor} deferFocus={compact} />
    {kind === "http"
      ? <HttpTriggerFields run={run} records={<VisitorAccess agent={agent} ask={ask} />} add={choice => add(createAgentHttpTriggerRequest(agent.sessionId, agent.agentId, choice))} />
      : <ScheduleTriggerFields label="Agent schedule" preview={ask} run={run} add={(trigger, prompt, overlap, maxRuns) => add(createAgentScheduleTriggerRequest(agent.sessionId, agent.agentId, trigger, prompt, overlap, maxRuns))} />}
  </div>, anchor.closest(".shell") ?? anchor.ownerDocument.body)
})
