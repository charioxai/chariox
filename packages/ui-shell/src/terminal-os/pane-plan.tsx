// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createContext, memo, useContext, useRef, useState } from "react"
import { ActionControl } from "./action-control.js"
import { useAgentPaneCommands } from "./agent-pane-commands.js"
import { PaneClipboardContext } from "./pane-clipboard.js"
import { PaneMarkdown } from "./pane-content.js"
import { reportUiError } from "./ui-error.js"

/**
 * What the pane does when a person has the agent carry a plan out: leave plan mode and send the plan as the next prompt.
 * `planning`: the agent is in plan mode, so its latest settled reply is the plan it proposes.
 */
export const PanePlanContext = createContext<{ readonly implement: (plan: string) => Promise<void>; readonly planning: boolean } | null>(null)

const PROPOSED = /<proposed_plan>\n?([\s\S]*?)(?:\n?<\/proposed_plan>|$)/

/** A reply split around the plan it proposes (Codex plan mode wraps it in <proposed_plan>); null when it proposes none. */
export function proposedPlan(text: string): { readonly before: string; readonly plan: string; readonly after: string; readonly closed: boolean } | null {
  const match = PROPOSED.exec(text)
  if (!match) return null
  const end = match.index + match[0].length
  return { before: text.slice(0, match.index).trim(), plan: match[1]!.trim(), after: text.slice(end).trim(), closed: match[0].includes("</proposed_plan>") }
}

/** The plan a Claude call proposes: plan mode ends with an ExitPlanMode call carrying it. */
export function exitPlanModePlan(toolText: string): string | null {
  try {
    const call = JSON.parse(toolText) as { readonly tool?: unknown; readonly input?: { readonly plan?: unknown } }
    return call.tool === "ExitPlanMode" && typeof call.input?.plan === "string" && call.input.plan.trim() ? call.input.plan.trim() : null
  } catch { return null }
}

/** A finished plan as a card: the plan, then Copy, Save (a Markdown file) and Implement (the agent carries it out). */
export const PlanCard = memo(function PlanCard({ plan, live = false }: { readonly plan: string; /** Still being written: no actions yet. */ readonly live?: boolean }) {
  const actions = useContext(PanePlanContext)
  const clipboard = useContext(PaneClipboardContext)
  const [copied, setCopied] = useState(false)
  const [implementing, setImplementing] = useState(false)
  const section = useRef<HTMLElement | null>(null)
  const save = (host: HTMLElement) => {
    const view = host.ownerDocument.defaultView!
    const link = host.ownerDocument.createElement("a")
    link.href = view.URL.createObjectURL(new view.Blob([`${plan}\n`], { type: "text/markdown" }))
    link.download = "plan.md"
    link.click()
    view.setTimeout(() => view.URL.revokeObjectURL(link.href), 0)
  }
  useAgentPaneCommands(section, envelope => {
    if (live || envelope.command.kind !== "plan" || envelope.handled) return
    const pane = section.current?.closest("[data-room-pane], [data-sub-agent-pane], [data-carried-agent]")
    const cards = pane ? [...pane.querySelectorAll("section.ap-plan")] : []
    if (section.current && cards.at(-1) !== section.current) return
    envelope.handled = true
    if (envelope.command.action === "copy") {
      if (!clipboard) { envelope.code = "copy_unavailable"; envelope.message = "Clipboard is unavailable in this pane."; return }
      void clipboard.writeText(plan).then(() => setCopied(true), error => reportUiError("plan.copy", error))
      envelope.detail = { action: "copy" }
    } else if (envelope.command.action === "save") {
      if (section.current) save(section.current)
      envelope.detail = { action: "save" }
    } else if (envelope.command.action === "implement") {
      if (!actions || implementing) { envelope.code = "cannot_implement"; envelope.message = "Plan implementation is unavailable right now."; return }
      setImplementing(true)
      envelope.pending = actions.implement(plan).then(() => { envelope.detail = { action: "implement" } }, error => { reportUiError("plan.implement", error); setImplementing(false); envelope.code = "implement_failed"; envelope.message = error instanceof Error ? error.message : String(error) })
    }
  })
  return <section ref={section} className="ap-plan" aria-label="Plan">
    <PaneMarkdown text={plan} />
    {live ? null : <div className="ap-actions">
      {clipboard ? <ActionControl action="agent.plan"><button type="button" className="ap-btn" data-action="copy-plan" onClick={() => { void clipboard.writeText(plan).then(() => setCopied(true), error => reportUiError("plan.copy", error)) }}>{copied ? "Copied" : "Copy"}</button></ActionControl> : null}
      <ActionControl action="agent.plan"><button type="button" className="ap-btn" data-action="save-plan" onClick={event => save(event.currentTarget)}>Save</button></ActionControl>
      {actions ? <ActionControl action="agent.plan"><button type="button" className="ap-btn primary" data-action="implement-plan" disabled={implementing} onClick={() => { setImplementing(true); void actions.implement(plan).catch(error => { reportUiError("plan.implement", error); setImplementing(false) }) }}>Implement</button></ActionControl> : null}
    </div>}
  </section>
})
