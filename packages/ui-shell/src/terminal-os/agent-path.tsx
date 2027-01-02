// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The ancestry of a sub-agent in its pane's header, from the Room agent down: "agent-1 > planner > search". Every
// ancestor opens its own pane (including depth-2+ and finished parents); long names clip individually so no parent is
// ever hidden behind a non-clickable ellipsis, while the whole path stays in the tooltip.
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { ActionControl } from "./action-control.js"
import { memo } from "react"
import type { AgentPathStep } from "./sub-agent-path.js"

const longest = 48
const clip = (name: string, room: number) => name.length <= room ? name : `${name.slice(0, Math.ceil((room - 1) / 2))}…${name.slice(name.length - Math.floor((room - 1) / 2))}`

export const AgentPath = memo(function AgentPath({ path, open }: { readonly path: readonly AgentPathStep[]; readonly open: (agentId: string) => void }) {
  const full = path.map(step => step.name).join(" > ")
  const current = path.at(-1)!
  const ancestors = path.slice(0, -1)
  const long = full.length > longest
  const ancestorRoom = long ? Math.max(8, Math.floor((longest - 12 - ancestors.length * 3) / Math.max(1, ancestors.length))) : 16
  const used = ancestors.reduce((sum, step) => sum + Math.min(step.name.length, ancestorRoom) + 3, 0)
  const currentRoom = Math.max(10, longest - used)
  return (
    <strong className="agent-path" data-agent-path data-tooltip={full} data-tooltip-overflow data-tooltip-placement="bottom">
      {ancestors.map(step => (
        <span key={step.id} className="agent-path-step">
          <ActionControl action="room.agent_select"><ToolbarButton className="agent-path-link" data-action="open-ancestor" data-agent-id={step.id} label={`Open ${step.name}`} onPointerDown={event => event.stopPropagation()} onClick={() => open(step.id)}>{clip(step.name, ancestorRoom)}</ToolbarButton></ActionControl>
          <span className="agent-path-sep" aria-hidden="true"> &gt; </span>
        </span>
      ))}
      <span className="agent-path-current" aria-current="page">{clip(current.name, currentRoom)}</span>
    </strong>
  )
})
