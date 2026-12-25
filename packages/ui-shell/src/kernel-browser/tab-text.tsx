// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type ReactNode } from "react"
import "./browser-styles.js"

/** How a Room shows the agent working in a Tab: its name and its status mark (the Room's own agent dot). */
export type BrowserAgentLine = { readonly name: string; readonly mark: ReactNode; /** False once the agent is done or idle: its pointer is no longer drawn. */ readonly working?: boolean }

/** A Tab's title, and under it the agent that works in it (name and status mark) when one does. */
export const TabText = memo(function TabText({ label, agent, agentLine }: { label: string; agent: { readonly actor_id: string; readonly display_label: string } | undefined; agentLine: ((actor: { readonly actor_id: string; readonly display_label: string }) => BrowserAgentLine | undefined) | undefined }) {
  const line = agent ? agentLine?.(agent) ?? { name: agent.display_label, mark: null } : null
  return <span className="kernel-browser-tab-text"><span className="kernel-browser-tab-title">{label}</span>{line ? <span className="kernel-browser-tab-agent">{line.mark}<span>{line.name}</span></span> : null}</span>
})
