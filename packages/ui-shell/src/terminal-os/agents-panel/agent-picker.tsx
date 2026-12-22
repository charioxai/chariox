// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// "Choose one": the agents panel over an App's window, for an App that needs one of the person's agents (`chariox.ui.pickAgent`).
// The rows, search and filters are the panel's own; what changes, opens or makes something is left out. Its own chunk.
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react"
import {
  defaultAgentsPanelChoices, personAssistantRows,
  type AgentsPanelChoices, type KernelId, type Navigator, type PersonAgents, type PersonAgentStatus,
} from "@chariox/terminal-domain"
import { usePersonAgents } from "../data/use-person-agents.js"
import { useHeadStyle } from "../head-style.js"
import { LoadingMark } from "../loading-mark.js"
import type { AppPickedAgent } from "../programs/app-view-chrome-bridge.js"
import { useStore } from "../use-store.js"
import { AgentsPanel, type AgentsPanelPlace } from "./agents-panel.js"

const agentPickerStyles = `
.terminal-os .agent-picker-scrim { position: absolute; inset: 0; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); background: color-mix(in srgb, var(--ink) 18%, transparent); }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker { position: absolute; inset: var(--density-gap) auto var(--density-gap) 50%; z-index: calc(var(--z-dropdown) + var(--z-overlay) + var(--z-raised)); width: min(var(--panel-compact), calc(100% - var(--density-gap) * 2)); height: auto; margin: 0; translate: -50% 0; transition: none; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); outline: 0; background: var(--panel); }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker[data-phone-start-panel] { inset: 0; width: auto; translate: none; transform: none; opacity: 1; border: 0; border-radius: 0; }
.terminal-os .shell .workspace-app-view .agents-panel.agent-picker[data-phone-start-panel]::before { display: none; }
.terminal-os .agent-picker[data-phone-start-panel] .agents-list { padding-bottom: var(--phone-prompt-reserve, var(--density-gap)); }
.terminal-os .agent-picker :is([data-action="pin-panel"], [data-action="panel-width"], [data-action="new-assistant"], [data-action="open-new-room"], [data-section="archive"], .assistants-machine-chip, .agents-section-actions, .room-agent-menu-trigger) { display: none; }
`

const nothing = () => {}
const noRooms: readonly string[] = []

/** The agents an App on this machine can reach: its own machine's, without the ones the person put away. */
export function agentsForPick(agents: PersonAgents, kernelId: KernelId): PersonAgents {
  return {
    ...agents,
    rows: agents.rows.filter(row => row.kernel_id === kernelId && !row.hidden),
    groups: {
      machines: agents.groups.machines.filter(machine => machine.id === kernelId),
      projects: agents.groups.projects.filter(project => project.kernel_id === kernelId),
      rooms: agents.groups.rooms.filter(room => room.kernel_id === kernelId),
    },
  }
}

/** The page that has the keyboard: the App's view host frames the App's own page. */
function innermostFrame(frame: HTMLIFrameElement): HTMLIFrameElement {
  const inner = frame.contentDocument?.activeElement
  return inner?.tagName === "IFRAME" ? innermostFrame(inner as HTMLIFrameElement) : frame
}

export function AgentPicker({ navigator, kernelId, appName, phone, done }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly appName: string
  readonly phone: boolean
  /** The person's choice, or null when they closed the list. */
  readonly done: (agent: AppPickedAgent | null) => void
}) {
  useHeadStyle("agent-picker", agentPickerStyles)
  const dialog = useRef<HTMLDivElement>(null)
  const everyone = usePersonAgents(navigator)
  const agents = useMemo(() => everyone && agentsForPick(everyone, kernelId), [everyone, kernelId])
  const assistantsState = useStore(navigator.assistants)
  const kernels = useStore(navigator.kernels)
  const assistants = useMemo(
    () => personAssistantRows(assistantsState, kernels).filter(row => row.kernel_id === kernelId && row.agent_id && row.session_id),
    [assistantsState, kernels, kernelId],
  )
  // The person's own panel keeps its filters and grouping; this list starts fresh each time.
  const [choices, setChoices] = useState<AgentsPanelChoices>(defaultAgentsPanelChoices)
  const [search, setSearch] = useState("")
  const [collapsed, setCollapsed] = useState<readonly PersonAgentStatus[]>([])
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
      <div ref={dialog} className="agents-panel agent-picker" role="dialog" aria-modal="true" tabIndex={-1} aria-label={`Choose an agent for ${appName}`} data-agent-picker data-width="compact" {...phone ? { "data-phone-start-panel": "" } : {}}>
        {agents === null ? <LoadingMark /> : (
          <AgentsPanel navigator={navigator} agents={agents} assistants={assistants} place={place}
            choices={choices} change={setChoices} search={search} onSearch={setSearch}
            collapsedStatuses={collapsed} onToggleStatus={status => setCollapsed(current => current.includes(status) ? current.filter(entry => entry !== status) : [...current, status])}
            selected={null} takeFocus={!phone} startButton={() => null}
            onOpen={row => done({ id: row.agent_id, kind: "agent", name: row.name, roomId: row.room_id, roomName: row.room_name })}
            onOpenAssistant={row => done({ id: row.agent_id!, kind: "assistant", name: row.name, roomId: row.session_id!, roomName: "" })}
            changeRoom={async () => false} onSeeArchive={nothing} favoriteRooms={noRooms} toggleFavorite={nothing} pinnedProjects={noRooms} toggleProjectPin={nothing}
            onBack={phone ? () => done(null) : undefined} />
        )}
      </div>
    </>
  )
}
