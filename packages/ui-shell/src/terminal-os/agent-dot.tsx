// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo, type HTMLAttributes } from "react"
import type { RoomAgent } from "@chariox/terminal-domain"

export const AgentDot = memo(function AgentDot({ status, ...attributes }: { readonly status: RoomAgent["status"] } & HTMLAttributes<HTMLSpanElement>) {
  return <span className={`agent-dot ${status}`} aria-hidden="true" {...attributes}>{status === "error" ? "E" : ""}</span>
})
