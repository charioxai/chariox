// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes } from "react"
import type { RoomAgent } from "@chariox/terminal-domain"

export const AgentDot = memo(function AgentDot({ status, label, ...attributes }: { readonly status: RoomAgent["status"]; readonly label?: boolean | string } & HTMLAttributes<HTMLSpanElement>) {
  const worded = Boolean(label && status === "error")
  return <span className={`agent-dot ${status}${worded ? " agent-dot-labeled" : ""}`} aria-hidden="true" {...attributes}>{worded ? (typeof label === "string" ? label : "Error") : ""}</span>
})
