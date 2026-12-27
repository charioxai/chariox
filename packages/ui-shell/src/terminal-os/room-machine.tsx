// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The machine a Room agent, and so a Room terminal, runs on: the prototype's route chip.
import { memo } from "react"
import type { AgentSummary } from "@chariox/terminal-domain"
import { MachineName } from "./machine-name.js"

export type RoomMachine = { readonly kind: "slice" | "kernel"; readonly name: string; readonly reachable: boolean }

/** The machine of an agent that has one of its own: its slice, else another kernel; none when it runs on the Room's own kernel. A slice is as reachable as the kernel it executes on. */
export function agentMachine(place: AgentSummary | undefined, remote: { readonly name: string; readonly reachable: boolean } | null): RoomMachine | null {
  if (place?.slice) return { kind: "slice", name: place.slice, reachable: remote?.reachable ?? true }
  return remote ? { kind: "kernel", ...remote } : null
}

export const RoomRoute = memo(function RoomRoute({ machine }: { readonly machine: RoomMachine }) {
  const state = machine.reachable ? "reachable" : "unreachable"
  return <span className="room-agent-route"><span className={`kernel-status-dot ${state}`} role="img" aria-label={`${machine.kind === "slice" ? "Slice" : "Machine"} ${machine.name} ${state}`} /><MachineName name={machine.name} /><small>· {machine.kind === "slice" ? "Slice" : "Remote"}</small></span>
})
