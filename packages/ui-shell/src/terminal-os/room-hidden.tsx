// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Room panel's Hidden row: how many of the Room's agents are out of the panes, and a list of them that opens on a click.
// A hidden agent's work goes on, so its row shows the working spinner or the done mark; the list is the Room snapshot the
// window already holds, so it opens filled and follows the kernel in place.
import { NavRowButton } from "../design-system/NavRowButton.js"
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { memo, useCallback, useRef, useState, useSyncExternalStore } from "react"
import { reportUiError } from "./ui-error.js"
import { createPortal } from "react-dom"
import type { KernelId, Navigator, RoomAgent } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { AgentDot } from "./agent-pane.js"
import { Icon } from "./icon.js"
import { useChoiceMenu } from "./use-choice-menu.js"
import { useCompact } from "./use-compact.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"

export const RoomHidden = memo(function RoomHidden({ navigator, kernelId, roomId, title, agents, unseen }: { readonly title: string; readonly navigator: Navigator; readonly kernelId: KernelId; readonly roomId: string; readonly agents: readonly RoomAgent[]; readonly unseen: ReadonlySet<string> }) {
  const trigger = useRef<HTMLButtonElement | null>(null)
  const menu = useRef<HTMLDivElement | null>(null)
  const compact = useCompact()
  const [open, setOpen] = useState(false)
  useChoiceMenu(open ? trigger.current : null, menu, () => setOpen(false), agents, "above")
  useFastTouchTap(menu, compact && open, ".nav-row-trailing-action", ".room-hidden-menu")
  // Unhide shows at once (the agent leaves this list and its stripe returns); a refusal brings it back here and says so below the row.
  const unhide = async (agent: RoomAgent) => {
    if (agents.length <= 1) setOpen(false)
    try { await navigator.prompts.hideAgent({ kernelId, sessionId: roomId, agentId: agent.id }, false) }
    catch (error) { reportUiError("room-hidden.unhide", error) }
  }
  const getRefused = useCallback(
    () => navigator.prompts.settingRefusals.get().find(row => row.field === "hidden" && row.stays === "true" && row.agent.kernelId === kernelId && row.agent.sessionId === roomId),
    [navigator, kernelId, roomId],
  )
  const refused = useSyncExternalStore(navigator.prompts.settingRefusals.subscribe, getRefused)
  const refusedName = refused ? agents.find(agent => agent.id === refused.agent.agentId)?.name : undefined
  return (
    <nav className="inner-panel-tabs room-hidden" aria-label={`${title} hidden agents`}>
      <ActionControl action="room.agent_hide"><NavRowButton ref={trigger} className="nav-row-primary room-hidden-trigger" data-action="view-hidden" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(value => !value)}><Icon name="eye-closed" /><span>Hidden</span>{agents.length > 0 ? <small className="nav-row-count">{agents.length}</small> : null}</NavRowButton></ActionControl>
      {refusedName ? <p className="room-hidden-refusal" role="alert" data-setting-refusal="unhide">{`Couldn’t bring ${refusedName} back; it stays hidden.`}</p> : null}
      {open ? createPortal(
        <div ref={menu} className="provider-menu room-view-open-menu room-hidden-menu" role="menu" aria-label="Hidden agents">
          {agents.length === 0 ? <p className="room-hidden-empty">No hidden agents</p> : null}
          {agents.map(agent => (
            <div key={agent.id} className="nav-row-action room-hidden-row" data-hidden-agent={agent.id}>
              <span className="nav-row nav-row-primary" data-tooltip={agent.name} data-tooltip-overflow data-tooltip-placement="bottom">{agent.status === "unreachable" || agent.status === "working" || agent.status === "unread" || agent.status === "waiting" || unseen.has(agent.id) ? <AgentDot status={agent.status} /> : null}<span>{agent.name}</span></span>
              <ActionControl action="room.agent_hide"><ToolbarButton className="nav-row-trailing-action" role="menuitem" data-action="unhide-agent" data-tooltip="Unhide" label={`Unhide ${agent.name}`} onClick={() => { void unhide(agent) }}><Icon name="eye" /></ToolbarButton></ActionControl>
            </div>
          ))}
        </div>,
        trigger.current!.closest(".shell")!,
      ) : null}
    </nav>
  )
})
