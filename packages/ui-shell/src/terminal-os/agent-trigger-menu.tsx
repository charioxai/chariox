// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { PhoneSheet } from "./phone-sheet.js"
import { memo, useRef } from "react"
import { createPortal } from "react-dom"
import { createAgentHttpTriggerRequest, createAgentScheduleTriggerRequest, type AgentRef } from "@chariox/terminal-domain"
import { reportUiError } from "./ui-error.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { HttpTriggerFields, ScheduleTriggerFields } from "./workflows/endpoint-trigger.js"

/** the + menu's HTTP and Schedule rows open the Workflows panel's trigger fields beside the menu.
 * The prompt bar sends the requests, as it does for the Notifications row. */
export const AgentTriggerMenu = memo(function AgentTriggerMenu({ kind, anchor, agent, create, preview, close, returnFocus }: { readonly kind: "http" | "schedule"; readonly anchor: HTMLElement; readonly agent: AgentRef; readonly create: (request: Record<string, unknown>) => Promise<void>; readonly preview: (request: Record<string, unknown>) => Promise<unknown>; readonly close: () => void; readonly returnFocus?: HTMLElement | null }) {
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
      ? <HttpTriggerFields run={run} records={<p className="workflow-settings-muted">People who use this address talk to the same agent. It may repeat what others wrote.</p>} add={choice => add(createAgentHttpTriggerRequest(agent.sessionId, agent.agentId, choice))} />
      : <ScheduleTriggerFields label="Agent schedule" preview={preview} run={run} add={(trigger, prompt, overlap, maxRuns) => add(createAgentScheduleTriggerRequest(agent.sessionId, agent.agentId, trigger, prompt, overlap, maxRuns))} />}
  </div>, anchor.closest(".shell") ?? anchor.ownerDocument.body)
})
