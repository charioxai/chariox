// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Start / Agents status button: the person's agent totals with the product's own state marks
// (working ring and waiting, blocked and done dots). Reused by both the Dock and the phone overview.
import { OpenArea } from "../design-system/OpenArea.js"
import { memo } from "react"
import type { PersonAgentTotals } from "@chariox/terminal-domain"

import { ActionControl } from "./action-control.js"
import { Icon } from "./icon.js"

export const totalsLabel = (totals: PersonAgentTotals) => `Agents: ${totals.working} working, ${totals.waiting} waiting, ${totals.blocked} blocked, ${totals.done} done, ${totals.idle} idle`

export const AgentTotalsMarks = memo(function AgentTotalsMarks({ totals, className }: { readonly totals: PersonAgentTotals; readonly className: string }) {
  return (
    <span className={className} aria-hidden="true">
      <span className={`room-agent-summary-item${totals.working ? "" : " zero"}`} data-total="working"><span className="room-card-state working" aria-hidden="true" /><strong>{totals.working}</strong></span>
      <span className={`room-agent-summary-item${totals.waiting ? "" : " zero"}`} data-total="waiting"><span className="room-agent-summary-dot waiting" aria-hidden="true" /><strong>{totals.waiting}</strong></span>
      <span className={`room-agent-summary-item${totals.blocked ? "" : " zero"}`} data-total="blocked"><span className="room-agent-summary-dot error" aria-hidden="true" /><strong>{totals.blocked}</strong></span>
      <span className={`room-agent-summary-item${totals.done ? "" : " zero"}`} data-total="done"><span className="room-agent-summary-dot done" aria-hidden="true" /><strong>{totals.done}</strong></span>
    </span>
  )
})

export const StartButton = memo(function StartButton({ totals, open, onClick, variant = "dock" }: {
  readonly totals: PersonAgentTotals
  readonly open: boolean
  readonly onClick: () => void
  readonly variant?: "dock" | "overview" | "phone"
}) {
  const label = totalsLabel(totals)
  const hasTotals = totals.working > 0 || totals.waiting > 0 || totals.blocked > 0 || totals.done > 0
  if (variant === "overview") {
    return (
      <ActionControl action="panel.open">
        <button type="button" className="phone-switcher-start" data-dock-start aria-label={label} onClick={onClick}>
          <AgentTotalsMarks totals={totals} className="room-agent-summary-items phone-switcher-totals" />
        </button>
      </ActionControl>
    )
  }
  return (
    <ActionControl action="panel.open">
      <OpenArea className={`dock-tile dock-start${open ? " active" : ""}`} data-dock-start aria-label={label} aria-expanded={open} data-tooltip={label} data-tooltip-placement="right" onClick={onClick}>
        {variant === "phone" ? <AgentTotalsMarks totals={totals} className="dock-totals" /> : <span className="dock-totals" aria-hidden="true">
          {hasTotals ? <>
            {totals.working > 0 && <span className="room-agent-summary-item" data-total="working"><span className="room-card-state working" aria-hidden="true" /><strong>{totals.working}</strong></span>}
            {totals.waiting > 0 && <span className="room-agent-summary-item" data-total="waiting"><span className="room-agent-summary-dot waiting" aria-hidden="true" /><strong>{totals.waiting}</strong></span>}
            {totals.blocked > 0 && <span className="room-agent-summary-item" data-total="blocked"><span className="room-agent-summary-dot error" aria-hidden="true" /><strong>{totals.blocked}</strong></span>}
            {totals.done > 0 && <span className="room-agent-summary-item" data-total="done"><span className="room-agent-summary-dot done" aria-hidden="true" /><strong>{totals.done}</strong></span>}
          </> : <Icon name="agent" />}
        </span>}
      </OpenArea>
    </ActionControl>
  )
})
