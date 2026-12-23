// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomAgent } from "@chariox/terminal-domain"
import type { BrowserAgentLine } from "../kernel-browser/tab-text.js"
import { AgentDot } from "./agent-pane.js"

/** The Room's own agent dot and name for whoever works in a Browser tab or a Terminal tab. */
export function roomAgentLine(agents: readonly Pick<RoomAgent, "id" | "name" | "status">[]) {
  return (actor: { readonly actor_id: string; readonly display_label: string }): BrowserAgentLine | undefined => {
    const agent = agents.find(agent => actor.actor_id === `agent:${agent.id}`) ?? agents.find(agent => agent.name === actor.display_label)
    return agent ? { name: agent.name, mark: <AgentDot status={agent.status} />, working: agent.status === "working" } : undefined
  }
}
