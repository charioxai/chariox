// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { projectFlyoutStyles } from "./project-flyout-styles.js"
import { useHeadStyle, warmHeadStyle } from "./head-style.js"

warmHeadStyle("project-flyout", projectFlyoutStyles)
import { useMenuKeys } from "./use-choice-menu.js"
import { isStackedPlacement, moveMenuFocus, position, positionSubmenu, type SubmenuPlacement } from "./flyout-position.js"
import { reportUiError } from "./ui-error.js"
// The prototype's Room-tile flyout: its contents branches live beside the tile.
import { KernelStatus } from "./kernel-status.js"
import { memo, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react"
import { createPortal } from "react-dom"
import { providerFamilyName, type Navigator, type OutlineKernel, type OutlineRoom, type RoomChange, type AgentSummary } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { ProviderIcon } from "./provider-icon.js"
import { AgentSettingRows } from "./agent-setting-rows.js"
import { AgentChoices, useAgentSettings } from "./agent-settings.js"
import { ConfirmAgentSummaryDelete, useRunningAgentsForDelete } from "./delete-agent-confirm.js"
import { RemoteJobPolicyOption } from "./remote-job-policy.js"
import { RoomSettingsMenu } from "./room-settings.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { orderAgentsByActivity } from "./sub-agent-list.js"
import { installProjectFlyoutStyles } from "./shell-sheets.js"
import { useRoomCollaborators } from "./use-room-collaborators.js"

installProjectFlyoutStyles(projectFlyoutStyles)

type Branch = "agents" | "workflows" | "collaborators"

/** Dwell before switching a vertically stacked submenu on hover so moving across sibling rows toward the open submenu preserves its selection. */
export const stackedHoverSwitchMs = 260

export const RoomContentsFlyout = memo(function RoomContentsFlyout({ navigator, kernel, entry, anchor, openRoom, openWorkflow, close, keepOpen, delayClose, focusOnOpen, onConfirmDelete }: {
  readonly navigator: Navigator
  readonly kernel: OutlineKernel
  readonly entry: OutlineRoom
  readonly focusOnOpen: boolean
  readonly anchor: HTMLElement
  readonly openRoom: (agentId?: string) => void
  readonly openWorkflow: (id: string, title: string) => void

  readonly keepOpen: () => void
  readonly delayClose: () => void
  readonly close: () => void
  readonly onConfirmDelete?: (agent: AgentSummary, host: HTMLElement) => void
}) {
  const layer = useRef<HTMLDivElement | null>(null), primary = useRef<HTMLElement | null>(null), secondary = useRef<HTMLElement | null>(null), tertiary = useRef<HTMLElement | null>(null)
  const secondaryPlacement = useRef<SubmenuPlacement | null>(null)
  const tertiaryPlacement = useRef<SubmenuPlacement | null>(null)
  const branchHoverTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const detailsHoverTimer = useRef<ReturnType<typeof setTimeout> | null>(null)
  const clearBranchHover = () => { if (branchHoverTimer.current !== null) { clearTimeout(branchHoverTimer.current); branchHoverTimer.current = null } }
  const clearDetailsHover = () => { if (detailsHoverTimer.current !== null) { clearTimeout(detailsHoverTimer.current); detailsHoverTimer.current = null } }
  useEffect(() => () => { clearBranchHover(); clearDetailsHover() }, [])
  const [branch, setBranch] = useState<{ readonly kind: Branch; readonly anchor: HTMLElement; readonly keyboard?: boolean } | null>(null)
  const [details, setDetails] = useState<{ readonly agent: AgentSummary; readonly anchor: HTMLElement } | null>(null)
  const members = useRoomCollaborators(navigator, kernel.id, entry.room.id, true)
  const collaborators = members ?? []
  const [action, setAction] = useState<{ readonly kind: RoomChange["kind"]; readonly anchor: HTMLElement } | null>(null)
  const [deletingAgent, setDeletingAgent] = useState<AgentSummary | null>(null)
  const [busy, setBusy] = useState(false)
  const [deleteArmed, setDeleteArmed] = useState(false)
  const scheduleClose = () => { if (!action && !deletingAgent) delayClose() }
  const apply = async (change: RoomChange) => {
    setBusy(true)
    // A Room delete leaves at once with Undo; the kernel is asked only once Undo has passed (UI-OPTIMISTIC-01).
    const result = change.kind === "delete" ? (navigator.deleteRoomWithUndo(kernel.id, entry.room.id), { changed: true as const, reason: "" }) : await navigator.changeRoom(kernel.id, entry.room.id, change)
    setBusy(false)
    if (result.changed) close(); else reportUiError("room-settings", result.reason)
    return result.changed
  }
  // A stray press must not delete a Room; archiving is undone from the archive list, so it acts at once.
  useEffect(() => {
    if (!deleteArmed) return
    const timer = setTimeout(() => setDeleteArmed(false), 2200)
    return () => clearTimeout(timer)
  }, [deleteArmed])
  useLayoutEffect(() => { clearBranchHover(); clearDetailsHover(); setBranch(null); setDetails(null); setAction(null); setDeletingAgent(null); setDeleteArmed(false) }, [entry.room.id])
  useLayoutEffect(() => {
    const view = anchor.ownerDocument.defaultView
    if (!view) return
    let raf = 0
    const place = () => {
      raf = 0
      const panel = primary.current
      if (!panel || anchor.ownerDocument.hidden || !anchor.isConnected) return
      const rect = anchor.getBoundingClientRect()
      position(panel, rect.right + 7, rect.top, view)
      if (secondary.current && branch) {
        const parent = panel.getBoundingClientRect(), target = branch.anchor.getBoundingClientRect()
        secondaryPlacement.current = positionSubmenu(secondary.current, parent, target.top, view)
      } else {
        secondaryPlacement.current = null
      }
      if (tertiary.current && secondary.current && details) {
        const primaryRect = panel.getBoundingClientRect()
        const parent = secondary.current.getBoundingClientRect(), target = details.anchor.getBoundingClientRect()
        const avoid = {
          left: Math.min(primaryRect.left, parent.left),
          right: Math.max(primaryRect.right, parent.right),
          top: Math.min(primaryRect.top, parent.top),
          bottom: Math.max(primaryRect.bottom, parent.bottom),
        }
        tertiaryPlacement.current = positionSubmenu(tertiary.current, parent, target.top, view, avoid)
      } else {
        tertiaryPlacement.current = null
      }
    }
    const schedulePlace = () => {
      if (anchor.ownerDocument.hidden) return
      if (typeof view.requestAnimationFrame !== "function") { place(); return }
      if (!raf) raf = view.requestAnimationFrame(place)
    }
    place()
    const resize = typeof view.ResizeObserver === "function" ? new view.ResizeObserver(place) : null
    for (const panel of [primary.current, secondary.current, tertiary.current]) if (panel) resize?.observe(panel)
    const scrollOptions = { capture: true, passive: true } as const
    view.addEventListener("resize", schedulePlace)
    anchor.ownerDocument.addEventListener("scroll", schedulePlace, scrollOptions)
    return () => {
      if (raf && typeof view.cancelAnimationFrame === "function") view.cancelAnimationFrame(raf)
      resize?.disconnect()
      view.removeEventListener("resize", schedulePlace)
      anchor.ownerDocument.removeEventListener("scroll", schedulePlace, scrollOptions)
    }
  }, [anchor, branch, collaborators, details])
  useEffect(() => {
    const hidden = () => { if (!anchor.isConnected || anchor.closest("[hidden]")) close() }
    const Observer = anchor.ownerDocument.defaultView!.MutationObserver
    const observer = new Observer(hidden)
    observer.observe(anchor.closest("[data-window-id]") ?? anchor, { attributes: true, subtree: true, attributeFilter: ["hidden"] })
    return () => observer.disconnect()
  }, [anchor, close, action])
  useLayoutEffect(() => { if (focusOnOpen) primary.current?.querySelector<HTMLButtonElement>("[data-sidebar-flyout-group]")?.focus() }, [focusOnOpen])
  useLayoutEffect(() => { if (branch?.keyboard) secondary.current?.querySelector<HTMLButtonElement>("button")?.focus() }, [branch])
  useEffect(() => { if (deletingAgent) keepOpen() }, [deletingAgent, keepOpen])
  useMenuKeys(action || deletingAgent ? null : anchor, layer, close, false)
  const choose = (kind: Branch, target: HTMLElement) => { clearBranchHover(); clearDetailsHover(); setDetails(null); setBranch({ kind, anchor: target }) }
  const selectDetails = (agent: AgentSummary, target: HTMLElement) => { clearDetailsHover(); setDetails({ agent, anchor: target }) }
  const hoverGroup = (kind: Branch, target: HTMLElement) => {
    clearBranchHover()
    if (branch && branch.kind !== kind && isStackedPlacement(secondaryPlacement.current)) {
      branchHoverTimer.current = setTimeout(() => { branchHoverTimer.current = null; choose(kind, target) }, stackedHoverSwitchMs)
      return
    }
    choose(kind, target)
  }
  const hoverAgent = (agent: AgentSummary, target: HTMLElement) => {
    clearDetailsHover()
    if (details && details.agent.id !== agent.id && isStackedPlacement(tertiaryPlacement.current)) {
      detailsHoverTimer.current = setTimeout(() => { detailsHoverTimer.current = null; selectDetails(agent, target) }, stackedHoverSwitchMs)
      return
    }
    selectDetails(agent, target)
  }
  const host = anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  const requestConfirmDelete = (agent: AgentSummary) => {
    if (onConfirmDelete) { onConfirmDelete(agent, host); return }
    keepOpen()
    setDeletingAgent(agent)
  }
  useHeadStyle("project-flyout", projectFlyoutStyles)
  if (deletingAgent) {
    return <ConfirmAgentSummaryDelete navigator={navigator} agent={deletingAgent} host={host} onClose={close} />
  }
  return createPortal(<>
    <div ref={layer} className="sidebar-session-flyout" data-room={entry.room.id} onPointerEnter={keepOpen} onPointerLeave={scheduleClose} onFocus={keepOpen} onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget as Node)) scheduleClose() }}>
      <section ref={primary} className="session-flyout-panel session-flyout-primary session-flyout-positioned" aria-label={`${entry.room.title} details`} onKeyDown={moveMenuFocus}>
        <div className="session-flyout-details session-preview-metadata"><div className="session-detail-row"><span><KernelStatus connectivity={kernel.connectivity} name={kernel.name} kernelId={kernel.id} />Machine</span><strong>{kernel.name}</strong></div></div>
        <div className="session-flyout-groups" role="menu" aria-label="Session contents">
          {([{ kind: "agents", icon: "agent", label: "Agents", count: entry.agents.length }, { kind: "workflows", icon: "workflow", label: "Workflows", count: entry.workflows.length }, { kind: "collaborators", icon: "people", label: "Collaborators", count: collaborators.length }] as const).map(group => <ActionControl key={group.kind} action="room.open"><button type="button" className={`session-flyout-node${branch?.kind === group.kind ? " flyout-expanded" : ""}`} data-sidebar-flyout-group={group.kind} role="menuitem" aria-haspopup="true" aria-expanded={branch?.kind === group.kind} onPointerEnter={event => hoverGroup(group.kind, event.currentTarget)} onPointerLeave={clearBranchHover} onFocus={event => choose(group.kind, event.currentTarget)} onKeyDown={event => { if (event.key === "ArrowRight") { event.preventDefault(); event.stopPropagation(); clearBranchHover(); setBranch({ kind: group.kind, anchor: event.currentTarget, keyboard: true }) } }} onClick={event => choose(group.kind, event.currentTarget)}><Icon name={group.icon} /><span>{group.label}</span><strong>{group.count}</strong><Icon name="chevron" /></button></ActionControl>)}
        </div>
        <div className="session-flyout-actions" aria-label="Room actions">
          <ActionControl action="room.rename"><button type="button" className="session-flyout-action" data-sidebar-flyout-action="rename" disabled={busy} onClick={event => setAction({ kind: "rename", anchor: event.currentTarget })}><Icon name="edit" /><span>Edit name</span></button></ActionControl>
          <ActionControl action="room.archive"><button type="button" className="session-flyout-action" data-sidebar-flyout-action="archive" disabled={busy} onClick={() => { void apply({ kind: "archive" }) }}><Icon name="archive" /><span>Archive</span></button></ActionControl>
          <ActionControl action="room.delete"><button type="button" className="session-flyout-action" data-sidebar-flyout-action="delete" disabled={busy} onClick={() => !deleteArmed ? setDeleteArmed(true) : void apply({ kind: "delete" })}><Icon name="trash" /><span>{deleteArmed ? "Confirm delete" : "Delete"}</span></button></ActionControl>
        </div>
      </section>
      {branch ? <section ref={secondary} className="session-flyout-panel session-flyout-secondary" onPointerEnter={clearBranchHover} onKeyDown={event => { if (event.key === "ArrowLeft") { event.preventDefault(); event.stopPropagation(); branch.anchor.focus() } else moveMenuFocus(event) }} aria-label={branch.kind === "agents" ? "Agents" : branch.kind === "workflows" ? "Workflows" : "Collaborators"}><div className="session-flyout-list">
        {branch.kind === "workflows" ? entry.workflows.map(workflow => <ActionControl key={workflow.id} action="workflow.open"><button type="button" className="session-branch-entry" data-sidebar-flyout-workflow={workflow.id} onClick={() => { openWorkflow(workflow.id, workflow.name); close() }}><span className="session-branch-mark">{workflow.name[0] || "?"}</span><strong data-tooltip={workflow.name} data-tooltip-overflow="">{workflow.name}</strong></button></ActionControl>) : null}
        {branch.kind === "agents" ? orderAgentsByActivity(entry.agents, agent => agent.createdAtMs).map(agent => <ActionControl key={agent.id} action="room.open"><button type="button" className={`session-branch-entry session-agent-entry${details?.agent.id === agent.id ? " flyout-expanded" : ""}`} data-sidebar-flyout-agent={agent.id} aria-haspopup="menu" aria-expanded={details?.agent.id === agent.id} onPointerEnter={event => hoverAgent(agent, event.currentTarget)} onPointerLeave={clearDetailsHover} onFocus={event => selectDetails(agent, event.currentTarget)} onKeyDown={event => { if (event.key === "ArrowRight") { event.preventDefault(); event.stopPropagation(); selectDetails(agent, event.currentTarget) } }} onClick={() => { openRoom(agent.id); close() }}><span className="session-agent-status"><span className={`agent-dot ${agent.status}`} /></span><strong>{agent.name}</strong><ProviderIcon provider={agent.provider ?? ""} /><Icon name="chevron" /></button></ActionControl>) : null}
        {branch.kind === "collaborators" ? collaborators.map(name => <div key={name} className="session-branch-entry"><span className="session-branch-mark">{name[0] || "?"}</span><strong>{name}</strong></div>) : null}
      </div></section> : null}
      {details && branch?.kind === "agents" ? <section ref={tertiary} className="session-flyout-panel session-flyout-tertiary" aria-label={`${details.agent.name} details`} onPointerEnter={clearDetailsHover} onKeyDown={event => { if (event.key === "ArrowLeft") { event.preventDefault(); event.stopPropagation(); details.anchor.focus(); clearDetailsHover(); setDetails(null) } else moveMenuFocus(event) }}><RoomAgentDetails key={`${details.agent.kernelId}/${details.agent.roomId}/${details.agent.id}`} navigator={navigator} agent={details.agent} onConfirmDelete={requestConfirmDelete} close={close} roomOpen={[...anchor.ownerDocument.querySelectorAll<HTMLElement>("[data-room-window]")].some(window => window.dataset.roomWindow === entry.room.id)} /></section> : null}
    </div>
    {action ? <RoomSettingsMenu title={entry.room.title} trigger={action.anchor} initialAction="rename" onClose={() => setAction(null)} change={apply} /> : null}
  </>, host)
})

/** Keyed by the agent's full identity by its caller: moving the pointer from one agent straight onto another must not carry an armed Archive/Delete over to the new agent. The prototype's third branch reuses the same settings as an agent pane. */
const RoomAgentDetails = memo(function RoomAgentDetails({ navigator, agent, onConfirmDelete, close, roomOpen }: { readonly roomOpen: boolean; readonly navigator: Navigator; readonly agent: AgentSummary; readonly onConfirmDelete: (agent: AgentSummary) => void; readonly close: () => void }) {
  useProviderRegistry()
  const target = { kernelId: agent.kernelId, sessionId: agent.roomId, agentId: agent.id }
  const settings = useAgentSettings(navigator, target)
  const running = useRunningAgentsForDelete(navigator, target, agent)
  const displayed = { ...settings, label: (field: Parameters<typeof settings.label>[0]) => { const value = settings.label(field); return field === "provider" ? providerFamilyName(value ?? "") : value } }
  const [confirm, setConfirm] = useState<"hide" | null>(null)
  useEffect(() => { if (!confirm) return; const timer = setTimeout(() => setConfirm(null), 2200); return () => clearTimeout(timer) }, [confirm])
  const manage = (kind: "hide" | "delete") => {
    // A delete leaves at once and offers Undo (UI-OPTIMISTIC-01) when idle; running work asks first and names what will stop.
    if (kind === "delete") { if (running.length > 0) { onConfirmDelete(agent); return } navigator.prompts.deleteAgentWithUndo(target); close(); return }
    if (confirm !== kind) { setConfirm(kind); return }
    close()
    void navigator.prompts.hideAgent(target, true).catch(error => reportUiError("room-agent.manage", error))
  }
  return <>
    <div className="agent-option-list agent-details-option-list"><AgentSettingRows settings={displayed} /><RemoteJobPolicyOption navigator={navigator} kernelId={target.kernelId} scope={{ sessionId: target.sessionId, agentId: target.agentId }} onOpen={settings.close} otherOpen={settings.open !== null} /></div>
    {agent.slice ? <div className="session-flyout-details agent-routing-details"><div className="session-detail-row"><span>Slice</span><strong>{agent.slice}</strong></div></div> : null}
    {roomOpen ? <div className="agent-option-list agent-details-actions">
      <ActionControl action="room.agent_hide"><button type="button" className="agent-option-row agent-management-option" onClick={() => manage("hide")}><span>{confirm === "hide" ? "Confirm hide" : "Hide agent"}</span><Icon name="eye-closed" /></button></ActionControl>
      <ActionControl action="room.agent_delete"><button type="button" className="agent-option-row agent-management-option agent-delete-option" onClick={() => manage("delete")}><span>Delete agent</span><Icon name="trash" /></button></ActionControl>
    </div> : null}
    <AgentChoices settings={settings} />
  </>
})
