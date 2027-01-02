// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room panel's agent rows: each has a dots button that replaces its time on hover and opens the row's menu.
import { memo, useCallback, useEffect, useRef, useState } from "react"
import { formatElapsed, roomAgentWaitText, type AgentSummary, type KernelId, type Navigator, type RoomAgent, type RoomTranscript } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { AgentDot } from "./agent-pane.js"
import { RoomAgentMenu } from "./lazy-surfaces.js"
import { Icon } from "./icon.js"
import { hasProviderIcon, ProviderIcon } from "./provider-icon.js"
import { RoomRoute } from "./room-machine.js"
import { useHalfMinuteNow } from "./minute-tick.js"

type Menu = { readonly agentId: string; readonly anchor: HTMLElement }

/** When a turn last settled, as the transcript the Room holds says; an agent with no turn yet counts from its creation. */
function lastSettledAt(transcript: RoomTranscript | undefined): number | null {
  const turn = transcript?.turns.at(-1)
  return turn ? turn.completed_at_ms ?? turn.started_at_ms : null
}

/** Another kernel an agent runs on, as the Navigator knows it. */
export type RemoteKernel = { readonly name: string; readonly reachable: boolean }

const RoomAgentRow = memo(function RoomAgentRow({
  id, name, provider, status, waitText, locationKind, locationLabel, slice, elsewhereName, elsewhereReachable, settled, elapsed, selected, collapsed, menuOpen, onReveal, onToggleMenu,
}: {
  readonly id: string
  readonly name: string
  readonly provider: string
  readonly status: RoomAgent["status"]
  readonly waitText: string | null
  readonly locationKind: NonNullable<AgentSummary["location"]>["kind"] | null
  readonly locationLabel: string | null
  readonly slice: string | null
  readonly elsewhereName: string | null
  readonly elsewhereReachable: boolean
  readonly settled: number | null
  readonly elapsed: string | null
  readonly selected: boolean
  readonly collapsed: boolean
  readonly menuOpen: boolean
  readonly onReveal: (agentId: string) => void
  readonly onToggleMenu: (agentId: string, anchor: HTMLElement) => void
}) {
  const hasWorktree = Boolean(locationKind && locationLabel)
  const showProviderIcon = provider !== "" && hasProviderIcon(provider)
  // Collapsed rail hides worktree text; omit the secondary row unless a real provider mark will occupy row 2.
  const showSecondary = collapsed ? showProviderIcon : hasWorktree || showProviderIcon
  return (
    <div className={`room-agent-item${name !== "" ? " has-agent-menu" : ""}${menuOpen ? " menu-open" : ""}`}>
      <ActionControl action="room.agent_select"><button type="button" className={`inner-list-row nav-row nav-row-compact room-agent-row${selected ? " active" : ""}`} data-room-agent={id} data-status={status} aria-pressed={selected} title={collapsed ? name : undefined} aria-label={collapsed ? name : undefined} onClick={() => onReveal(id)}>
        <span className="compact-item-initial" aria-hidden="true">{(name[0] ?? "?").toUpperCase()}</span>
        <span className="room-agent-content">
          <span className="room-agent-primary" data-active-dot={status !== "idle" ? "true" : undefined}>{name === "" ? <strong className="agent-inline-pending" aria-hidden="true">{provider || "agent"} 00000000</strong> : <strong>{name}</strong>}<span className="room-agent-state" data-has-time={elapsed !== null && settled !== null ? "true" : undefined}>{elapsed === null || settled === null ? null : <time dateTime={new Date(settled).toISOString()} aria-label={`Updated ${elapsed} ago`}>{elapsed}</time>}<AgentDot status={status} /></span></span>
          {waitText ? <small className="agents-wait-line" data-agent-wait={id} data-tooltip={waitText} data-tooltip-overflow>{waitText}</small> : null}
          {showSecondary ? (
            <span className="room-agent-secondary">
              {hasWorktree ? <span className="room-agent-worktree"><Icon name={locationKind === "branch" ? "branch" : "folder"} /><span>{locationLabel}</span></span> : <span />}
              {showProviderIcon ? <span className="room-agent-provider" aria-label={provider}><ProviderIcon provider={provider} /></span> : null}
            </span>
          ) : null}
          {slice ? <RoomRoute machine={{ kind: "slice", name: slice, reachable: true }} /> : null}
          {elsewhereName !== null ? <RoomRoute machine={{ kind: "kernel", name: elsewhereName, reachable: elsewhereReachable }} /> : null}
        </span>
      </button></ActionControl>
      {name === "" ? null : <ActionControl action="agent.setting"><button type="button" className="room-agent-menu-trigger" data-action="room-agent-menu" aria-label={`Options for ${name}`} aria-haspopup="menu" aria-expanded={menuOpen}
        onPointerDown={event => event.stopPropagation()} onClick={event => { event.stopPropagation(); onToggleMenu(id, event.currentTarget) }}><Icon name="more-vertical" /></button></ActionControl>}
    </div>
  )
})

export const RoomAgentRows = memo(function RoomAgentRows({ navigator, kernelId, roomId, agents, listed, remote, transcripts, selected, deskActive, collapsed, reveal, hide }: {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly roomId: string
  readonly agents: readonly RoomAgent[]
  readonly listed: ReadonlyMap<string, AgentSummary>
  readonly remote: (agent: AgentSummary | undefined) => RemoteKernel | null
  readonly transcripts: Readonly<Record<string, RoomTranscript>>
  readonly selected: string | null
  readonly deskActive: boolean
  /** The panel shows only each agent's first letter and provider, so the full alias moves to the hover title. */
  readonly collapsed: boolean
  readonly reveal: (agentId: string) => void
  /** Absent in a Workflow window, which has no panes to hide an agent from. */
  readonly hide?: (agent: RoomAgent) => void
}) {
  const [menu, setMenu] = useState<Menu | null>(null)
  const hasWaiting = deskActive && !collapsed && agents.some(row => row.status === "waiting" && ((row.liveness?.events.length ?? 0) > 0 || (row.liveness?.waitingOn ?? listed.get(row.id)?.waitingOn ?? null) !== null))
  const waitNow = useHalfMinuteNow(hasWaiting)
  const waitClock = hasWaiting ? waitNow : Date.now()
  const close = useCallback(() => setMenu(null), [])
  const revealRef = useRef(reveal)
  revealRef.current = reveal
  const onReveal = useCallback((agentId: string) => revealRef.current(agentId), [])
  const onToggleMenu = useCallback((agentId: string, anchor: HTMLElement) => {
    setMenu(current => current?.agentId === agentId ? null : { agentId, anchor })
  }, [])
  useEffect(() => { if (!deskActive) close() }, [deskActive, close])
  const agent = menu ? agents.find(candidate => candidate.id === menu.agentId) : undefined
  // An agent the kernel removes while its menu is open takes the menu with it.
  useEffect(() => { if (menu && !agent) close() }, [menu, agent, close])
  const now = Date.now()
  return <>
    {agents.map(row => {
      const place = listed.get(row.id)
      const elsewhere = remote(place)
      // Its age once it is a minute old and no dot or mark shows (a dot takes the age's place; under a minute "0m" read as an internal token).
      const settled = lastSettledAt(transcripts[row.id]) ?? place?.createdAtMs ?? null
      const showElapsed = row.status === "idle" && settled !== null && now - settled >= 60_000
      const waitText = !collapsed && row.status === "waiting" ? roomAgentWaitText(row.liveness, place?.waitingOn ?? null, waitClock) : null
      return (
        <RoomAgentRow
          key={row.id}
          id={row.id}
          name={row.name}
          provider={row.provider}
          status={row.status}
          waitText={waitText}
          locationKind={place?.location?.kind ?? null}
          locationLabel={place?.location?.label ?? null}
          slice={place?.slice ?? null}
          elsewhereName={elsewhere?.name ?? null}
          elsewhereReachable={elsewhere?.reachable ?? false}
          settled={showElapsed ? settled : null}
          elapsed={showElapsed ? formatElapsed(settled, now) : null}
          selected={row.id === selected}
          collapsed={collapsed}
          menuOpen={menu?.agentId === row.id}
          onReveal={onReveal}
          onToggleMenu={onToggleMenu}
        />
      )
    })}
    {deskActive && menu && agent && agent.name !== "" ? <RoomAgentMenu key={`${kernelId}/${roomId}/${agent.id}`} navigator={navigator} target={{ kernelId, sessionId: roomId, agentId: agent.id }} agent={agent} transcripts={transcripts} anchor={menu.anchor} hide={hide ? () => hide(agent) : undefined} onClose={close} /> : null}
  </>
})
