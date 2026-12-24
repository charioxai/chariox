// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// "Choose one": the agents panel over an App's window, for an App that needs one of the person's agents (`chariox.ui.pickAgent`).
// The rows, search and filters are the panel's own; what changes, opens or makes something is left out. Its own chunk.
// Choosing an agent in this list stores permission for that exact agent directly (issue 467), without a second question.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  defaultAgentsPanelChoices, personAssistantRows,
  type AgentsPanelChoices, type KernelId, type Navigator, type PersonAgents, type PersonAgentStatus,
} from "@chariox/terminal-domain"
import { listAppAgentPermissionsRequest, setAppAgentPermissionRequest } from "@chariox/kernel-client/notifications"
import { appAgentPermissionsFromReply } from "@chariox/terminal-domain/dist/data/app-agent-permissions-resource.js"
import { usePersonAgents } from "../data/use-person-agents.js"
import { useHeadStyle } from "../head-style.js"
import { LoadingMark } from "../loading-mark.js"
import type { AppKnownAgent, AppPickedAgent } from "../programs/app-view-chrome-bridge.js"
import { useStore } from "../use-store.js"
import { AgentsPanel, type AgentsPanelPlace } from "./agents-panel.js"

const agentPickerStyles = `
.terminal-os .agent-picker-scrim { position: absolute; inset: 0; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); background: color-mix(in srgb, var(--ink) 18%, transparent); }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker { position: absolute; inset: var(--density-gap) auto var(--density-gap) 50%; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); width: min(var(--panel-compact), calc(100% - var(--density-gap) * 2)); height: auto; margin: 0; translate: -50% 0; transition: none; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); outline: 0; background: var(--panel); }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker[data-phone-start-panel] { inset: 0; width: auto; translate: none; transform: none; opacity: 1; border: 0; border-radius: 0; }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker[data-phone-start-panel]::before { display: none; }
.terminal-os .agent-picker[data-phone-start-panel] .agents-list { padding-bottom: var(--phone-prompt-reserve, var(--density-gap)); }
.terminal-os .agent-picker :is([data-action="pin-panel"], [data-action="panel-width"], [data-action="new-assistant"], [data-action="open-new-room"], [data-section="archive"], .agents-section-actions, .room-agent-menu-trigger) { display: none; }
.terminal-os .agent-picker[data-one-machine] .assistants-machine-chip { display: none; }
.terminal-os .agent-picker .agent-picker-error { margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); color: var(--danger); border-bottom: var(--rule); overflow-wrap: anywhere; }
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

type SaveState =
  | { readonly state: "idle" | "saving" }
  | { readonly state: "failed" }
  | { readonly state: "apart"; readonly machine: string }

export function AgentPicker({ navigator, kernelId, installationId, appName, phone, known, done }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly installationId: string
  readonly appName: string
  readonly phone: boolean
  /** The agent the App already knows: returned directly if already permitted, otherwise the list opens for a real pick. */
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
  // Null until the permissions already stored for this App are here.
  const [allowed, setAllowed] = useState<ReadonlySet<string> | null>(null)
  const [save, setSave] = useState<SaveState>({ state: "idle" })
  useEffect(() => {
    let live = true
    navigator.requestKernel(kernelId, listAppAgentPermissionsRequest(installationId)).then(reply => {
      const kept = appAgentPermissionsFromReply(reply)
      if (live) setAllowed(new Set(kept?.filter(entry => entry.decision === "always").map(entry => entry.agentId)))
    }, () => { if (live) setAllowed(new Set()) })
    return () => { live = false }
  }, [navigator, kernelId, installationId])
  const pickedAgent = (row: PersonAgents["rows"][number]): AppPickedAgent => ({ id: row.agent_id, kind: "agent", name: row.name, roomId: row.room_id, roomName: row.room_name, ...machineOf(row) })
  const pickedAssistant = (row: (typeof assistants)[number]): AppPickedAgent => ({ id: row.agent_id!, kind: "assistant", name: row.name, roomId: row.session_id!, roomName: "", ...machineOf(row) })
  // If the App asked about an agent the person already allowed, return it directly; otherwise show the list so picking is the permission.
  const [looking, setLooking] = useState(known !== undefined)
  useEffect(() => {
    if (!looking || !known || !agents || !allowed) return
    const isIt = (row: { readonly agent_id?: string | null | undefined; readonly kernel_id: KernelId }) => row.agent_id === known.id && row.kernel_id === (known.machineId ?? kernelId)
    const assistant = assistants.find(isIt), agent = agents.rows.find(isIt)
    const matched = assistant ? pickedAssistant(assistant) : agent ? pickedAgent(agent) : null
    setLooking(false)
    if (matched && allowed.has(matched.id)) done(matched)
  })
  const allow = async (agent: AppPickedAgent) => {
    setSave({ state: "saving" })
    try {
      const elsewhere = agent.machineId ? { machineId: agent.machineId, agentLabel: placeOf(agent) } : undefined
      const reply = await navigator.requestKernel(kernelId, setAppAgentPermissionRequest(installationId, agent.id, "always", elsewhere))
      if (appAgentPermissionsFromReply(reply)) done(agent)
      else if (elsewhere && refusedFor(reply) === "unauthorized") setSave({ state: "apart", machine: agent.machineName ?? "" })
      else setSave({ state: "failed" })
    } catch {
      setSave({ state: "failed" })
    }
  }
  const choose = (agent: AppPickedAgent) => {
    if (save.state === "saving") return
    if (allowed?.has(agent.id)) { done(agent); return }
    void allow(agent)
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
  return (
    <>
      <div className="agent-picker-scrim" data-agent-picker-scrim onClick={() => done(null)} />
      <div ref={dialog} className="agents-panel agent-picker" role="dialog" aria-modal="true" tabIndex={-1} aria-label={`Choose an agent for ${appName}`} data-agent-picker data-width="compact" {...(agents?.groups.machines.length ?? 0) > 1 ? {} : { "data-one-machine": "" }} {...phone ? { "data-phone-start-panel": "" } : {}}>
        {save.state === "failed" ? <p role="alert" className="agent-picker-error">Your choice couldn’t be saved. Try again.</p> : null}
        {save.state === "apart" ? <p role="alert" className="agent-picker-error">{`${appName}’s machine isn’t connected to your account, so it can’t reach ${save.machine}. Connect it first, or choose an agent on its own machine.`}</p> : null}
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
