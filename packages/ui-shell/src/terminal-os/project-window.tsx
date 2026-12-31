// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { OpenArea } from "../design-system/OpenArea.js"
import { memo, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { navigatorOutline, roomsOf, type AgentSummary, type AgentsState, type KernelId, type Navigator, type OutlineRoom } from "@chariox/terminal-domain"
import { ConfirmAgentSummaryDelete } from "./delete-agent-confirm.js"
import { RoomContentsFlyout } from "./lazy-surfaces.js"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { cachedViewMarks } from "../platform/os-view-cache-window.js"
import "./press-styles.js"

const emptyKernelAgents: AgentsState[KernelId] = {}

/** Project content follows the prototype's Room tiles; the kernel owns membership. */
export const ProjectWindow = memo(function ProjectWindow({ navigator, kernel, projectId, deskActive, openRoom, warmRoom, openWorkflow, openEnvironment, awaitEnvironmentReady }: {
  readonly navigator: Navigator
  readonly kernel: KernelId
  readonly projectId: string | null
  readonly deskActive: boolean
  readonly openRoom: (room: OutlineRoom, agentId?: string) => void
  readonly warmRoom?: (room: OutlineRoom, agentId?: string) => void
  readonly openWorkflow: (room: OutlineRoom, id: string, title: string) => void
  readonly openEnvironment: (project: { readonly id: string; readonly name: string }) => void
  readonly awaitEnvironmentReady?: () => Promise<void> | null
}) {
  const kernelItem = useSyncExternalStore(navigator.kernels.subscribe, () => navigator.kernels.get().byId[kernel])
  const kernelRooms = useSyncExternalStore(navigator.rooms.subscribe, () => roomsOf(navigator.rooms.get(), kernel))
  const kernelAgents = useSyncExternalStore(navigator.agents.subscribe, () => navigator.agents.get()[kernel] ?? emptyKernelAgents)
  const outline = useMemo(
    () => (kernelItem
      ? navigatorOutline(
          { byId: { [kernel]: kernelItem }, order: [kernel] },
          { [kernel]: kernelRooms },
          { [kernel]: kernelAgents },
        )[0]
      : undefined),
    [kernel, kernelItem, kernelRooms, kernelAgents],
  )
  const project = outline?.projects.find(entry => entry.id === projectId)
  const [flyout, setFlyout] = useState<{ readonly roomId: string; readonly anchor: HTMLElement; readonly keyboard?: boolean } | null>(null)
  const [deletingAgent, setDeletingAgent] = useState<{ readonly agent: AgentSummary; readonly host: HTMLElement } | null>(null)
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const cancel = () => { if (timer.current) clearTimeout(timer.current); timer.current = null }
  const close = () => { cancel(); setFlyout(null) }
  const later = (work: () => void, delay: number) => { cancel(); timer.current = setTimeout(work, delay) }
  useEffect(() => () => cancel(), [])
  // The flyout and its name editor are portals outside the inactive Desk's inert subtree.
  useEffect(() => { if (!deskActive) { close(); setDeletingAgent(null) } }, [deskActive])
  const selected = project?.rooms.find(entry => entry.room.id === flyout?.roomId)
  // Its Rooms are drawn once the Project is listed, or once the kernel's list is read without it. A failed read lists nothing,
  // so the remembered copy stays over the window until a read succeeds.
  const compact = useCompact()
  const viewRef = useRef<HTMLDivElement>(null)
  useFastTouchTap(viewRef, compact && deskActive, ".project-room-tile", ".project-view")
  const envOpenSeq = useRef(0)
  useEffect(() => () => { envOpenSeq.current += 1 }, [])
  const openProjectEnv = (target: { readonly id: string; readonly name: string }) => {
    const seq = ++envOpenSeq.current
    const openNow = () => { if (envOpenSeq.current === seq) openEnvironment(target) }
    const wait = awaitEnvironmentReady?.()
    if (wait) void wait.finally(openNow)
    else openNow()
  }
  const listed = project !== undefined || outline?.roomList.state === "ready"
  return <div ref={viewRef} className="project-view" {...cachedViewMarks("project", listed)}><div className="project-room-grid">
    {project && project.id !== null ? <ActionControl action="environment.open"><OpenArea className="desktop-tile project-room-tile" data-action="open-environment" aria-label="Open Environment" onClick={() => openProjectEnv({ id: project.id!, name: project.name })}>
      <span className="desktop-icon-bubble desktop-room-icon"><Icon name="settings" /></span>
      <span className="desktop-tile-caption"><strong>Environment</strong></span>
    </OpenArea></ActionControl> : null}
    {project?.rooms.map(entry => <ActionControl key={entry.room.id} action="room.open"><OpenArea className={`desktop-tile project-room-tile${flyout?.roomId === entry.room.id ? " flyout-expanded" : ""}`} data-action="open-project-room" aria-label={`Open ${entry.room.title}`} aria-haspopup="true" aria-expanded={flyout?.roomId === entry.room.id} onPointerEnter={event => { if (compact || event.pointerType === "touch") return; const anchor = event.currentTarget; warmRoom?.(entry); later(() => setFlyout({ roomId: entry.room.id, anchor }), flyout ? 0 : 1000) }} onPointerDown={() => warmRoom?.(entry)} onPointerLeave={() => later(close, 140)} onFocus={event => { cancel(); setFlyout({ roomId: entry.room.id, anchor: event.currentTarget }) }} onBlur={event => { if (!(event.relatedTarget as Element | null)?.closest?.(".sidebar-session-flyout, .delete-agent-popup")) later(close, 140) }} onKeyDown={event => { if (event.key === "ArrowRight" || event.key === "ArrowDown") { event.preventDefault(); event.stopPropagation(); cancel(); setFlyout({ roomId: entry.room.id, anchor: event.currentTarget, keyboard: true }) } }} onClick={() => { close(); openRoom(entry) }}>
      <span className="desktop-icon-bubble desktop-room-icon"><Icon name="room" /></span>
      <span className="desktop-tile-caption"><strong>{entry.room.title}</strong></span>
    </OpenArea></ActionControl>)}
  </div>{deskActive && flyout && selected && outline ? <RoomContentsFlyout navigator={navigator} kernel={outline} entry={selected} anchor={flyout.anchor} focusOnOpen={flyout.keyboard === true} openRoom={agentId => openRoom(selected, agentId)} openWorkflow={(id, title) => openWorkflow(selected, id, title)} close={close} keepOpen={cancel} delayClose={() => later(close, 140)} onConfirmDelete={(agent, host) => { close(); setDeletingAgent({ agent, host }) }} /> : null}{deskActive && deletingAgent ? <ConfirmAgentSummaryDelete navigator={navigator} agent={deletingAgent.agent} host={deletingAgent.host} onClose={() => setDeletingAgent(null)} /> : null}</div>
})
