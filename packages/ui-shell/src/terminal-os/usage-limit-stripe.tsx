// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stripe of an agent pane for a provider usage limit that stopped its turn. The kernel owns the stop and answers each
// decision by updating the agent, so every client of the Room shows the same stripe and nothing here is remembered.
import { memo } from "react"
import { ActionButton } from "../design-system/ActionButton.js"
import type { AgentRef, Navigator, RoomAgent, RoomSession, RoomUsageLimit, UsageLimitAction } from "@chariox/terminal-domain"
import { usageLimitWording } from "@chariox/terminal-domain"
import { ActionControl } from "./action-control.js"
import { localTime } from "./local-time.js"
import { useUsageLimitAlternatives, useUsageLimitDecision } from "./data/use-usage-limit.js"

/** `askedBy` names a sub-agent whose stop shows in its room agent's pane. */
export const UsageLimitStripe = memo(function UsageLimitStripe({ navigator, session, agent, model, limit, askedBy }: { readonly navigator: Navigator; readonly session: RoomSession; readonly agent: AgentRef; readonly model: RoomAgent["model"]; readonly limit: RoomUsageLimit; readonly askedBy?: string }) {
  const decision = useUsageLimitDecision(navigator, agent, session)
  const alternatives = useUsageLimitAlternatives(navigator, agent, model, limit)
  const button = (action: UsageLimitAction, label: string, primary = false) => (
    <ActionControl key={action.action === "continue_on" ? `continue_on:${action.account_profile}` : action.action} action="agent.usage_limit"><ActionButton kind={primary ? "inverted" : "secondary"} compact data-usage-limit-action={action.action} data-usage-limit-account={action.action === "continue_on" ? action.account_profile : undefined} disabled={decision.busy} onClick={() => { void decision.run(action) }}>{label}</ActionButton></ActionControl>
  )
  const nowMs = Date.now()
  const wording = usageLimitWording(limit, localTime, nowMs)
  const text = askedBy
    ? (limit.decision.state === "declined"
        ? `${askedBy} is paused${limit.resumesAtMs === null || limit.resumesAtMs <= nowMs ? "" : `, resets ${localTime(limit.resumesAtMs)}`}`
        : `${askedBy}: ${wording}`)
    : wording
  return (
    <div className="agent-work-item" role="status" data-work-choice={limit.decision.state === "asking" ? "true" : undefined} data-usage-limit-stripe={limit.decision.state}>
      <span className="work-kind">Limit</span>
      <span className="work-copy" data-tooltip={text} data-tooltip-overflow="span"><span>{text}</span></span>
      <span className="work-actions">
        {limit.decision.state === "armed" ? button({ action: "cancel" }, "Cancel") : limit.decision.state === "declined" ? button({ action: "resume_when_back" }, "Resume", true) : <>
          {button({ action: "resume_when_back" }, "Resume when it's back", true)}
          {button({ action: "not_now" }, "Not now")}
          {alternatives.map(account => button({ action: "continue_on", account_profile: account.profileId }, `Continue now on ${account.label}`))}
        </>}
      </span>
    </div>
  )
})
