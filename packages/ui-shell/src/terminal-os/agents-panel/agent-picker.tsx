// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// "Choose one": the agents panel over an App's window, for an App that needs one of the person's agents (`chariox.ui.pickAgent`).
// The rows, search and filters are the panel's own; what changes, opens or makes something is left out. Its own chunk.
// The first time the person chooses an agent for this App, they are asked here whether the App may message it (issue 467), so
// nothing has to be asked later, when the App has something to say.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  defaultAgentsPanelChoices, personAssistantRows,
  type AgentsPanelChoices, type KernelId, type Navigator, type PersonAgents, type PersonAgentStatus,
} from "@chariox/terminal-domain"
import { listAppAgentPermissionsRequest, setAppAgentPermissionRequest } from "@chariox/kernel-client/notifications"
import { runtimeCardCopy } from "@chariox/kernel-client/runtime-card-copy"
import { appAgentPermissionsFromReply } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { usePersonAgents } from "../data/use-person-agents.js"
import { useHeadStyle } from "../head-style.js"
import { LoadingMark } from "../loading-mark.js"
import type { AppKnownAgent, AppPickedAgent } from "../programs/app-view-chrome-bridge.js"
import { useStore } from "../use-store.js"
import { AgentsPanel, type AgentsPanelPlace } from "./agents-panel.js"

// The question and the card of an App's first message ask the same thing; both take their words from the card's registry entry.
const copy = runtimeCardCopy.app_agent_prompt
const withNames = (text: string, names: Readonly<Record<string, string>>) => text.replace(/\{(\w+)\}/g, (whole, key: string) => names[key] ?? whole)

const agentPickerStyles = `
.terminal-os .agent-picker-scrim { position: absolute; inset: 0; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); background: color-mix(in srgb, var(--ink) 18%, transparent); }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker { position: absolute; inset: var(--density-gap) auto var(--density-gap) 50%; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); width: min(var(--panel-compact), calc(100% - var(--density-gap) * 2)); height: auto; margin: 0; translate: -50% 0; transition: none; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); outline: 0; background: var(--panel); }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker[data-phone-start-panel] { inset: 0; width: auto; translate: none; transform: none; opacity: 1; border: 0; border-radius: 0; }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker[data-phone-start-panel]::before { display: none; }
.terminal-os .agent-picker[data-phone-start-panel] .agents-list { padding-bottom: var(--phone-prompt-reserve, var(--density-gap)); }
.terminal-os .agent-picker :is([data-action="pin-panel"], [data-action="panel-width"], [data-action="new-assistant"], [data-action="open-new-room"], [data-section="archive"], .agents-section-actions, .room-agent-menu-trigger) { display: none; }
.terminal-os .agent-picker[data-one-machine] .assistants-machine-chip { display: none; }
.terminal-os .shell .workspace-app-view .agent-pick-question { position: absolute; inset: auto auto auto 50%; top: 50%; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); display: grid; gap: calc(var(--density-gap) * 1.25); width: min(var(--panel-compact), calc(100% - var(--density-gap) * 2)); padding: calc(var(--density-gap) * 2); translate: -50% -50%; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); outline: 0; background: var(--panel); color: var(--ink); }
.terminal-os .agent-pick-question p { margin: 0; overflow-wrap: anywhere; }
.terminal-os .agent-pick-question .agent-pick-title { font-weight: 600; }
.terminal-os .agent-pick-question .agent-pick-note { color: var(--muted); }
.terminal-os .agent-pick-question [role="alert"] { color: var(--danger); }
.terminal-os .agent-pick-question .dialog-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
@media (max-width: 700px) { .terminal-os .agent-pick-question .dialog-actions > button { min-height: calc(var(--density-row) + var(--density-gap) + var(--density-pad-block)); } }
`

const nothing = () => {}
const noRooms: readonly string[] = []

/** The agents an App can reach: the ones on the person's own machines (not on one somebody shares with them), without the ones the
 * person put away. */
export function agentsForPick(agents: PersonAgents, own: (kernelId: KernelId) => boolean): PersonAgents {
  return {
    ...agents,
    rows: agents.rows.filter(row => own(row.kernel_id) && !row.hidden),
    groups: {
      machines: agents.groups.machines.filter(machine => own(machine.id)),
      projects: agents.groups.projects.filter(project => own(project.kernel_id)),
      rooms: agents.groups.rooms.filter(room => own(room.kernel_id)),
    },
  }
}

const placeOf = (agent: AppPickedAgent) => `${agent.name}${agent.roomName ? ` in ${agent.roomName}` : ""}${agent.machineName ? ` on ${agent.machineName}` : ""}`
const refusedFor = (reply: unknown) => (reply as { readonly AppRequestFailed?: { readonly code?: unknown } } | null)?.AppRequestFailed?.code

/** The page that has the keyboard: the App's view host frames the App's own page. */
function innermostFrame(frame: HTMLIFrameElement): HTMLIFrameElement {
  const inner = frame.contentDocument?.activeElement
  return inner?.tagName === "IFRAME" ? innermostFrame(inner as HTMLIFrameElement) : frame
}

export function AgentPicker({ navigator, kernelId, installationId, appName, phone, known, done }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly installationId: string
  readonly appName: string
  readonly phone: boolean
  /** The agent the App knows already: the question comes at once, and the list only when that agent isn't there. */
  readonly known?: AppKnownAgent | undefined
  /** The person's choice, or null when they closed the list. */
  readonly done: (agent: AppPickedAgent | null) => void
}) {
  useHeadStyle("agent-picker", agentPickerStyles)
  const dialog = useRef<HTMLDivElement>(null)
  const everyone = usePersonAgents(navigator)
  const assistantsState = useStore(navigator.assistants)
  const kernels = useStore(navigator.kernels)
  const own = useMemo(() => (id: KernelId) => id === kernelId || !kernels.byId[id]?.shared, [kernels, kernelId])
  const agents = useMemo(() => everyone && agentsForPick(everyone, own), [everyone, own])
  const assistants = useMemo(
    () => personAssistantRows(assistantsState, kernels).filter(row => own(row.kernel_id) && row.agent_id && row.session_id),
    [assistantsState, kernels, own],
  )
  // Only an agent somewhere else says where it is.
  const machineOf = (row: { readonly kernel_id: KernelId; readonly machine: string }) => row.kernel_id === kernelId ? {} : { machineId: row.kernel_id, machineName: row.machine }
  // The person's own panel keeps its filters and grouping; this list starts fresh each time.
  const [choices, setChoices] = useState<AgentsPanelChoices>(defaultAgentsPanelChoices)
  const [search, setSearch] = useState("")
  const [collapsed, setCollapsed] = useState<readonly PersonAgentStatus[]>([])
  // Null until the answers the person gave before are here.
  const [allowed, setAllowed] = useState<ReadonlySet<string> | null>(null)
  const [asked, setAsked] = useState<AppPickedAgent | null>(null)
  const [answer, setAnswer] = useState<"none" | "saving" | "failed" | "apart">("none")
  useEffect(() => {
    let live = true
    // Without the list the person is asked once more; that changes nothing they decided.
    navigator.requestKernel(kernelId, listAppAgentPermissionsRequest(installationId)).then(reply => {
      const kept = appAgentPermissionsFromReply(reply)
      if (live) setAllowed(new Set(kept?.filter(entry => entry.decision === "always").map(entry => entry.agentId)))
    }, () => { if (live) setAllowed(new Set()) })
    return () => { live = false }
  }, [navigator, kernelId, installationId])
  const choose = (agent: AppPickedAgent) => { if (allowed?.has(agent.id)) done(agent); else setAsked(agent) }
  const pickedAgent = (row: PersonAgents["rows"][number]): AppPickedAgent => ({ id: row.agent_id, kind: "agent", name: row.name, roomId: row.room_id, roomName: row.room_name, ...machineOf(row) })
  const pickedAssistant = (row: (typeof assistants)[number]): AppPickedAgent => ({ id: row.agent_id!, kind: "assistant", name: row.name, roomId: row.session_id!, roomName: "", ...machineOf(row) })
  // The App asked about one agent: that question first. The list takes over when the agent isn't found.
  const [looking, setLooking] = useState(known !== undefined)
  useEffect(() => {
    if (!looking || !known || !agents || !allowed) return
    const isIt = (row: { readonly agent_id?: string | null | undefined; readonly kernel_id: KernelId }) => row.agent_id === known.id && row.kernel_id === (known.machineId ?? kernelId)
    const assistant = assistants.find(isIt), agent = agents.rows.find(isIt)
    setLooking(false)
    if (assistant) choose(pickedAssistant(assistant))
    else if (agent) choose(pickedAgent(agent))
  })
  const decide = async (agent: AppPickedAgent, decision: "always" | "deny") => {
    setAnswer("saving")
    try {
      const elsewhere = agent.machineId ? { machineId: agent.machineId, agentLabel: placeOf(agent) } : undefined
      const reply = await navigator.requestKernel(kernelId, setAppAgentPermissionRequest(installationId, agent.id, decision, elsewhere))
      if (appAgentPermissionsFromReply(reply)) done(decision === "always" ? agent : null)
      else setAnswer(elsewhere && refusedFor(reply) === "unauthorized" ? "apart" : "failed")
    } catch {
      setAnswer("failed")
    }
  }
  const close = useRef(done)
  close.current = done
  const place = useMemo<AgentsPanelPlace>(() => ({
    ...(phone ? { phone: {} } : {}),
    width: "compact", pinned: false, setWidth: nothing, setPinned: nothing, close: () => close.current(null),
  }), [phone])
  // The keyboard leaves the App's page for the list. That page is a process of its own, and this window may not know yet
  // that the page has the keyboard; then a field here looks focused and the keys still go to the page. So the window first
  // names the page as the one that has it, then takes it back, and the field again if the browser dropped it on the way.
  useLayoutEffect(() => {
    const doc = dialog.current!.ownerDocument, view = doc.defaultView!
    const take = () => {
      const list = dialog.current
      if (list && !list.contains(doc.activeElement)) (!phone && list.querySelector<HTMLElement>(".agents-search input") || list).focus({ preventScroll: true })
    }
    const frame = doc.activeElement as HTMLElement | null
    if (frame?.tagName === "IFRAME") {
      innermostFrame(frame as HTMLIFrameElement).contentWindow?.focus()
      frame.blur()
      view.focus()
    }
    take()
    view.addEventListener("focus", take)
    return () => view.removeEventListener("focus", take)
  }, [phone])
  // Esc closes it, after an open filter menu and a filled search field took theirs.
  useEffect(() => {
    const doc = dialog.current!.ownerDocument
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return
      event.preventDefault()
      close.current(null)
    }
    doc.addEventListener("keydown", onKeyDown)
    return () => doc.removeEventListener("keydown", onKeyDown)
  }, [])
  // The row that had the keyboard is gone with the list; the question takes it, without a button Enter would press.
  useEffect(() => { if (asked) dialog.current?.focus({ preventScroll: true }) }, [asked])
  if (asked) {
    const title = withNames(copy.title, { app: appName, agent: placeOf(asked) })
    return (
      <>
        <div className="agent-picker-scrim" data-agent-picker-scrim onClick={() => done(null)} />
        <div ref={dialog} className="agent-pick-question" role="dialog" aria-modal="true" tabIndex={-1} aria-label={title} data-agent-pick-question={asked.id}>
          <p className="agent-pick-title">{title}</p>
          <p className="agent-pick-note">{withNames(copy.pick_message, { app: appName, agent: asked.name })}</p>
          {answer === "failed" ? <p role="alert">{copy.pick_failed}</p> : null}
          {answer === "apart" ? <p role="alert">{withNames(copy.pick_not_connected, { app: appName, machine: asked.machineName ?? "" })}</p> : null}
          <div className="dialog-actions">
            <button type="button" className="button-secondary" data-action="agent-pick-deny" disabled={answer === "saving"} onClick={() => void decide(asked, "deny")}>{copy.deny}</button>
            <button type="button" className="button-inverted" data-action="agent-pick-allow" disabled={answer === "saving"} onClick={() => void decide(asked, "always")}>{copy.pick_allow}</button>
          </div>
        </div>
      </>
    )
  }
  return (
    <>
      <div className="agent-picker-scrim" data-agent-picker-scrim onClick={() => done(null)} />
      <div ref={dialog} className="agents-panel agent-picker" role="dialog" aria-modal="true" tabIndex={-1} aria-label={`Choose an agent for ${appName}`} data-agent-picker data-width="compact" {...(agents?.groups.machines.length ?? 0) > 1 ? {} : { "data-one-machine": "" }} {...phone ? { "data-phone-start-panel": "" } : {}}>
        {agents === null || looking ? <LoadingMark /> : (
          <AgentsPanel navigator={navigator} agents={agents} assistants={assistants} place={place}
            choices={choices} change={setChoices} search={search} onSearch={setSearch}
            collapsedStatuses={collapsed} onToggleStatus={status => setCollapsed(current => current.includes(status) ? current.filter(entry => entry !== status) : [...current, status])}
            selected={null} takeFocus={!phone} startButton={() => null}
            onOpen={row => choose(pickedAgent(row))}
            onOpenAssistant={row => choose(pickedAssistant(row))}
            changeRoom={async () => false} onSeeArchive={nothing} favoriteRooms={noRooms} toggleFavorite={nothing} pinnedProjects={noRooms} toggleProjectPin={nothing}
            onBack={phone ? () => done(null) : undefined} />
        )}
      </div>
    </>
  )
}
