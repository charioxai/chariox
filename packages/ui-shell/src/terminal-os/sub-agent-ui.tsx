// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy-loaded sub-agent UI: popup card body (with hover-frozen ordering, state icons, and move menu),
// Room panel inheritance tree, and sub-agent styles. Loaded only on first open of the popup or Sub-agents view.
import { OpenArea } from "../design-system/OpenArea.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { MenuChoice } from "../design-system/MenuChoice.js"
import { memo, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react"
import { createPortal } from "react-dom"
import { agentsOfRoom, type AgentRef, type AgentSummary, type Navigator } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"
import { PhoneSheet } from "./phone-sheet.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import type { SubAgentIconState, SubAgentRow } from "./sub-agent-list.js"
import { installSubAgentStyles } from "./sub-agent-styles.js"

export { installSubAgentStyles }

const iconForRow = (word: SubAgentRow["word"], unreachable: boolean): SubAgentIconState => {
  if (unreachable || word === "unreachable") return "unreachable"
  if (word === "running") return "working"
  if (word === "waiting" || word === "needs you") return "waiting"
  if (word === "error") return "error"
  return "idle"
}

const agentTier = (status: string): 0 | 1 | 2 =>
  status === "working" || status === "running" || status === "starting" ? 0
    : status === "waiting" || status === "needs you" ? 1
    : 2

function orderRoomAgents(agents: readonly AgentSummary[]): readonly AgentSummary[] {
  const indexOf = new Map(agents.map((agent, index) => [agent.id, index]))
  return [...agents].sort((a, b) => {
    const tier = agentTier(a.status) - agentTier(b.status)
    if (tier !== 0) return tier
    if (typeof a.createdAtMs === "number" && typeof b.createdAtMs === "number" && a.createdAtMs !== b.createdAtMs) return a.createdAtMs - b.createdAtMs
    return (indexOf.get(a.id) ?? 0) - (indexOf.get(b.id) ?? 0)
  })
}

function snapshotSiblingOrder(rows: readonly SubAgentRow[], parentKey = "", map = new Map<string, readonly string[]>()): Map<string, readonly string[]> {
  map.set(parentKey, rows.map(row => row.id))
  for (const row of rows) if (row.children.length > 0) snapshotSiblingOrder(row.children, row.id, map)
  return map
}

function applyFrozenOrder(rows: readonly SubAgentRow[], snapshot: ReadonlyMap<string, readonly string[]>, parentKey = ""): readonly SubAgentRow[] {
  const order = rows.length > 1 ? snapshot.get(parentKey) : undefined
  const indexOf = order ? new Map(order.map((id, index) => [id, index])) : null
  const ordered = indexOf
    ? [...rows].sort((a, b) => {
        const ia = indexOf.get(a.id), ib = indexOf.get(b.id)
        if (ia !== undefined && ib !== undefined) return ia - ib
        if (ia !== undefined) return -1
        if (ib !== undefined) return 1
        return 0
      })
    : rows
  return ordered.map(row => row.children.length > 0 ? { ...row, children: applyFrozenOrder(row.children, snapshot, row.id) } : row)
}

export interface SubAgentsCardHostDeps {
  readonly useChoiceMenu: (anchor: HTMLElement | null, panel: RefObject<HTMLElement | null>, onClose: () => void, layoutKey?: unknown) => void
  readonly useAgents: () => ReturnType<Navigator["agents"]["get"]>
  readonly renderConfig: (row: SubAgentRow) => ReactNode
  readonly reportError: (scope: string, error: unknown) => void
}

export const SubAgentsCardBody = memo(function SubAgentsCardBody({
  navigator,
  room,
  rows,
  unreachable,
  open,
  deps,
}: {
  readonly navigator: Navigator
  readonly room: AgentRef
  readonly rows: readonly SubAgentRow[]
  readonly unreachable: boolean
  readonly open: (agentId: string) => void
  readonly deps: SubAgentsCardHostDeps
}) {
  // Rows are open until the person folds them; a fold outlives the kernel's next report.
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set())
  // The row whose "Move under" choices are open, with the button they hang from.
  const [moving, setMoving] = useState<{ readonly id: string; readonly anchor: HTMLElement } | null>(null)
  // Keep row order frozen while pointing over the popup so rows never jump under the pointer.
  const [hovered, setHovered] = useState(false)
  const frozenOrder = useRef<Map<string, readonly string[]>>(new Map())
  const card = useRef<HTMLDivElement | null>(null)
  useLayoutEffect(() => { installSubAgentStyles(card.current?.ownerDocument) }, [])
  const fold = (id: string) => setFolded(current => { const next = new Set(current); if (!next.delete(id)) next.add(id); return next })
  const displayedRows = hovered ? applyFrozenOrder(rows, frozenOrder.current) : rows
  return (
    <div
      ref={card}
      data-sub-agents-card
      onPointerEnter={() => {
        frozenOrder.current = snapshotSiblingOrder(displayedRows)
        setHovered(true)
      }}
      onPointerLeave={() => {
        frozenOrder.current = new Map()
        setHovered(false)
      }}
    >
      <div className="app-popup-body">
        <SubAgentList navigator={navigator} room={room} rows={displayedRows} unreachable={unreachable} folded={folded} fold={fold} moving={moving} setMoving={setMoving} open={open} deps={deps} root />
      </div>
    </div>
  )
})

function SubAgentList({
  navigator,
  room,
  rows,
  all = rows,
  folded,
  fold,
  moving,
  setMoving,
  open,
  unreachable,
  deps,
  root = false,
}: {
  readonly navigator: Navigator
  readonly room: AgentRef
  readonly rows: readonly SubAgentRow[]
  readonly all?: readonly SubAgentRow[]
  readonly folded: ReadonlySet<string>
  readonly fold: (id: string) => void
  readonly moving: { readonly id: string; readonly anchor: HTMLElement } | null
  readonly setMoving: (moving: { readonly id: string; readonly anchor: HTMLElement } | null) => void
  readonly open: (id: string) => void
  readonly unreachable: boolean
  readonly deps: SubAgentsCardHostDeps
  readonly root?: boolean
}) {
  return (
    <ul className={root ? "tree" : "project-session-list"}>
      {rows.map(row => {
        const children = row.children
        const expanded = !folded.has(row.id)
        const rowUnreachable = unreachable || row.word === "unreachable"
        const status = rowUnreachable ? "Not reachable" : row.status
        const iconState = iconForRow(row.word, unreachable)
        return (
          <li key={row.id} className="project-tree-item" data-sub-agent-id={row.id}>
            <div className="sub-agent-entry">
              <div className="project-tree-row nav-row" data-sub-agent-word={rowUnreachable ? "unreachable" : row.word} data-sub-agent-status={status} data-dimmed={row.dimmed ? "" : undefined}>
                <ActionControl action="agent.sub_agents"><button type="button" className="project-tree-open" data-action="open-sub-agent" aria-label={`Open ${row.name}, ${status}`} onClick={() => open(row.id)}>
                  <span className="tree-name">{row.name}{row.startedBy ? ` · Started by ${row.startedBy}` : ""}{row.roomId ? ` · ${row.roomName ?? row.roomId}` : ""}</span>
                </button></ActionControl>
                <span className="project-tree-actions">
                  <span className="project-session-count">
                    <span className={`agent-dot ${iconState}`} role="img" aria-label={status} data-tooltip={status !== "running" && status !== "done" && status !== "waiting" ? status : undefined} />
                  </span>
                  {!row.roomId ? <ActionControl action="agent.reparent"><ToolbarButton className="project-disclosure" data-action="move-sub-agent" data-tooltip="Move under another agent" label={`Move ${row.name} under another agent`} aria-haspopup="menu" aria-expanded={moving?.id === row.id} onClick={event => setMoving(moving?.id === row.id ? null : { id: row.id, anchor: event.currentTarget })}><Icon name="branch" /></ToolbarButton></ActionControl> : null}
                  {children.length > 0
                    ? <ActionControl action="agent.sub_agents"><button type="button" className={`project-disclosure${expanded ? " expanded" : ""}`} data-action="toggle-sub-agents" aria-expanded={expanded} aria-label={`${expanded ? "Collapse" : "Expand"} ${row.name} sub-agents, ${children.length}`} onClick={() => fold(row.id)}><span>{children.length}</span><Icon name="chevron" /></button></ActionControl>
                    : <span className="project-disclosure" aria-hidden="true" />}
                </span>
              </div>
              {row.reason ? <p className="sub-agent-reason" data-sub-agent-reason={row.id}>{row.reason}</p> : null}
              {!row.roomId ? <div className="sub-agent-footer" data-sub-agent-footer={row.id}><small className="sub-agent-config-line">{deps.renderConfig(row)}</small></div> : null}
            </div>
            {moving?.id === row.id ? <SubAgentMoveChoices navigator={navigator} room={room} row={row} rows={all} anchor={moving.anchor} done={() => setMoving(null)} deps={deps} /> : null}
            {children.length > 0 && expanded ? <SubAgentList navigator={navigator} room={room} rows={children} all={all} unreachable={unreachable} folded={folded} fold={fold} moving={moving} setMoving={setMoving} open={open} deps={deps} /> : null}
          </li>
        )
      })}
    </ul>
  )
}

function collectSubtreeIds(root: SubAgentRow, ids: Set<string>): void {
  ids.add(root.id)
  for (const child of root.children) collectSubtreeIds(child, ids)
}

function scanMoveTargets(
  rows: readonly SubAgentRow[],
  targetId: string,
  below: ReadonlySet<string>,
  parentHolder: { id?: string },
  targets: { readonly id: string; readonly name: string }[],
): void {
  for (const each of rows) {
    const children = each.children
    if (parentHolder.id === undefined) {
      for (const child of children) {
        if (child.id === targetId) { parentHolder.id = each.id; break }
      }
    }
    if (!below.has(each.id) && !each.roomId) targets.push({ id: each.id, name: each.name })
    if (children.length > 0) scanMoveTargets(children, targetId, below, parentHolder, targets)
  }
}

function SubAgentMoveChoices({
  navigator,
  room,
  row,
  rows,
  anchor,
  done,
  deps,
}: {
  readonly navigator: Navigator
  readonly room: AgentRef
  readonly row: SubAgentRow
  readonly rows: readonly SubAgentRow[]
  readonly anchor: HTMLElement
  readonly done: () => void
  readonly deps: SubAgentsCardHostDeps
}) {
  const compact = useCompact()
  const agents = deps.useAgents()
  const panel = useRef<HTMLDivElement | null>(null)
  const [busy, setBusy] = useState(false)
  const [refused, setRefused] = useState(false)
  deps.useChoiceMenu(anchor, panel, done, refused)
  useFastTouchTap(panel, compact, 'button[role="menuitem"]:not(:disabled)', ".agent-option-submenu, .agent-option-choices")
  const choices = useMemo<readonly { readonly id: string | null; readonly name: string }[]>(() => {
    const below = new Set<string>()
    collectSubtreeIds(row, below)
    const parentHolder: { id?: string } = {}
    const subTargets: { readonly id: string; readonly name: string }[] = []
    scanMoveTargets(rows, row.id, below, parentHolder, subTargets)
    const parentOf = parentHolder.id ?? room.agentId
    return [
      ...orderRoomAgents(agentsOfRoom(agents, room.kernelId, room.sessionId)).filter(agent => !below.has(agent.id) && agent.id !== parentOf).map(agent => ({ id: agent.id, name: agent.name })),
      ...subTargets.filter(each => each.id !== parentOf),
      { id: null, name: "A Room agent of its own" },
    ]
  }, [agents, room.kernelId, room.sessionId, room.agentId, row, rows])
  const move = async (to: string | null) => {
    setBusy(true); setRefused(false)
    try { await navigator.prompts.setAgentParent({ ...room, agentId: row.id }, to === null ? null : { ...room, agentId: to }); done() }
    catch (error) { deps.reportError("sub-agent.move", error); setRefused(true) }
    finally { setBusy(false) }
  }
  const title = `Move ${row.name} under another agent`
  const host = anchor.closest<HTMLElement>(".shell-overlay") ?? anchor.closest<HTMLElement>(".shell") ?? anchor.ownerDocument.body
  return createPortal(
    <div ref={panel} className="provider-menu agent-option-submenu" role="menu" aria-label={title} tabIndex={-1} data-sub-agent-move={row.id}>
      <PhoneSheet back={done} opener={anchor} deferFocus={compact} />
      <div className="agent-option-choices">
        <div className="choice-section-label" data-sub-agent-move-title>{title}</div>
        {choices.map(choice => <ActionControl key={choice.id ?? "room-agent"} action="agent.reparent"><MenuChoice role="menuitem" data-action="move-sub-agent-to" data-move-to={choice.id ?? "none"} disabled={busy} onClick={() => { void move(choice.id) }}><span>{choice.name}</span></MenuChoice></ActionControl>)}
      </div>
      {refused ? <p className="ap-error-final" role="alert" data-move-refused>Couldn’t move this agent; it stays where it is.</p> : null}
    </div>,
    host,
  )
}

export interface SubAgentTreeRootView {
  readonly id: string
  readonly name: string
  readonly icon: SubAgentIconState
  readonly label: string
  readonly rows: readonly SubAgentRow[]
}

export interface SubAgentFallbackItem {
  readonly id: string
  readonly name: string
  readonly icon: SubAgentIconState
  readonly label: string
}

export const RoomSubAgentTree = memo(function RoomSubAgentTree({
  roots,
  fallbackRows,
  selectedSubAgentId,
  unreachable,
  collapsed,
  onFocusRoomAgent,
  onSelectSubAgent,
}: {
  readonly roots: readonly SubAgentTreeRootView[]
  readonly fallbackRows: readonly SubAgentFallbackItem[]
  readonly selectedSubAgentId: string | null
  readonly unreachable: boolean
  readonly collapsed: boolean
  readonly onFocusRoomAgent: (agentId: string) => void
  readonly onSelectSubAgent: (agentId: string) => void
}) {
  // Expanded by default so the full inheritance tree is immediately visible.
  const [folded, setFolded] = useState<ReadonlySet<string>>(new Set())
  const container = useRef<HTMLDivElement | null>(null)
  useLayoutEffect(() => { installSubAgentStyles(container.current?.ownerDocument) }, [])
  const toggle = (id: string) => setFolded(current => {
    const next = new Set(current)
    if (!next.delete(id)) next.add(id)
    return next
  })

  return (
    <div ref={container} className="inner-panel-content room-section-items" role="group" aria-label="Sub-agents hierarchy" data-sub-agent-tree>
      {roots.length > 0 ? (
        <ul className="sub-agent-tree">
          {roots.map(root => {
            const expanded = !folded.has(root.id)
            return (
              <li key={root.id} className="sub-agent-tree-item sub-agent-tree-root">
                <div className="sub-agent-tree-row">
                  <ActionControl action="room.agent_select"><OpenArea
                    className="sub-agent-tree-open"
                    data-sub-agent-tree-root={root.id}
                    data-sub-agent-tree-node={root.id}
                    data-depth="0"
                    title={collapsed ? root.name : undefined}
                    aria-label={`Open ${root.name}, ${root.label}`}
                    onClick={() => onFocusRoomAgent(root.id)}
                  >
                    <span className="compact-item-initial" aria-hidden="true">{(root.name[0] ?? "?").toUpperCase()}</span>
                    <span className="sub-agent-tree-name">{root.name}</span>
                    <span className="sub-agent-tree-state">
                      <span className={`agent-dot ${root.icon}`} role="img" aria-label={root.label} />
                    </span>
                  </OpenArea></ActionControl>
                  {root.rows.length > 0 ? (
                    <ActionControl action="agent.sub_agents"><ToolbarButton
                      className={`sub-agent-tree-toggle${expanded ? " expanded" : ""}`}
                      data-action="toggle-sub-agent-tree"
                      aria-expanded={expanded}
                      label={`${expanded ? "Collapse" : "Expand"} ${root.name} sub-agents`}
                      onClick={() => toggle(root.id)}
                    >
                      <Icon name="chevron" />
                    </ToolbarButton></ActionControl>
                  ) : null}
                </div>
                {root.rows.length > 0 && expanded ? (
                  <SubAgentTreeBranch
                    rows={root.rows}
                    depth={1}
                    selectedSubAgentId={selectedSubAgentId}
                    unreachable={unreachable}
                    collapsed={collapsed}
                    folded={folded}
                    toggle={toggle}
                    onSelectSubAgent={onSelectSubAgent}
                  />
                ) : null}
              </li>
            )
          })}
        </ul>
      ) : (
        <ul className="sub-agent-tree">
          {fallbackRows.map(row => {
            const active = row.id === selectedSubAgentId
            return (
              <li key={row.id} className="sub-agent-tree-item">
                <div className="sub-agent-tree-row">
                  <ActionControl action="agent.sub_agents"><OpenArea
                    className={`sub-agent-tree-open${active ? " active" : ""}`}
                    data-sub-agent-tree-node={row.id}
                    data-depth="1"
                    aria-pressed={active}
                    aria-current={active ? "true" : undefined}
                    title={collapsed ? row.name : undefined}
                    aria-label={`Open ${row.name}, ${row.label}`}
                    onClick={() => onSelectSubAgent(row.id)}
                  >
                    <span className="compact-item-initial" aria-hidden="true">{(row.name[0] ?? "?").toUpperCase()}</span>
                    <span className="sub-agent-tree-name">{row.name}</span>
                    <span className="sub-agent-tree-state">
                      <span className={`agent-dot ${row.icon}`} role="img" aria-label={row.label} />
                    </span>
                  </OpenArea></ActionControl>
                </div>
              </li>
            )
          })}
        </ul>
      )}
    </div>
  )
})

function SubAgentTreeBranch({
  rows,
  depth,
  selectedSubAgentId,
  unreachable,
  collapsed,
  folded,
  toggle,
  onSelectSubAgent,
}: {
  readonly rows: readonly SubAgentRow[]
  readonly depth: number
  readonly selectedSubAgentId: string | null
  readonly unreachable: boolean
  readonly collapsed: boolean
  readonly folded: ReadonlySet<string>
  readonly toggle: (id: string) => void
  readonly onSelectSubAgent: (agentId: string) => void
}) {
  return (
    <ul className="sub-agent-tree-children">
      {rows.map(row => {
        const iconState = iconForRow(row.word, unreachable)
        const label = unreachable || row.word === "unreachable" ? "Not reachable" : row.status
        const active = row.id === selectedSubAgentId
        const expanded = !folded.has(row.id)
        return (
          <li key={row.id} className="sub-agent-tree-item">
            <div className="sub-agent-tree-row">
              <ActionControl action="agent.sub_agents"><OpenArea
                className={`sub-agent-tree-open${active ? " active" : ""}`}
                data-sub-agent-tree-node={row.id}
                data-depth={String(depth)}
                aria-pressed={active}
                aria-current={active ? "true" : undefined}
                title={collapsed ? row.name : undefined}
                aria-label={`Open ${row.name}, ${label}`}
                onClick={() => onSelectSubAgent(row.id)}
              >
                <span className="compact-item-initial" aria-hidden="true">{(row.name[0] ?? "?").toUpperCase()}</span>
                <span className="sub-agent-tree-name">{row.name}</span>
                <span className="sub-agent-tree-state">
                  <span className={`agent-dot ${iconState}`} role="img" aria-label={label} />
                </span>
              </OpenArea></ActionControl>
              {row.children.length > 0 ? (
                <ActionControl action="agent.sub_agents"><ToolbarButton
                  className={`sub-agent-tree-toggle${expanded ? " expanded" : ""}`}
                  data-action="toggle-sub-agent-tree"
                  aria-expanded={expanded}
                  label={`${expanded ? "Collapse" : "Expand"} ${row.name} sub-agents`}
                  onClick={() => toggle(row.id)}
                >
                  <Icon name="chevron" />
                </ToolbarButton></ActionControl>
              ) : null}
            </div>
            {row.children.length > 0 && expanded ? (
              <SubAgentTreeBranch
                rows={row.children}
                depth={depth + 1}
                selectedSubAgentId={selectedSubAgentId}
                unreachable={unreachable}
                collapsed={collapsed}
                folded={folded}
                toggle={toggle}
                onSelectSubAgent={onSelectSubAgent}
              />
            ) : null}
          </li>
        )
      })}
    </ul>
  )
}
