// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// An agent's pointer: an arrow and the agent's name in its Actor colour (`--actor-<colour>`), with its tip at `left`/`top`.
// The kernel browser draws it over a page; the shell draws it over the screen while an agent uses the person's UI.
import { memo } from "react"
import { IconPointerFilled } from "@tabler/icons-react"
import "../kernel-browser/browser-styles.js"

export const AgentPointerMark = memo(function AgentPointerMark({ name, color, dimmed = false, left, top, nodeRef }: {
  readonly name: string
  readonly color: string
  readonly dimmed?: boolean
  readonly left: number
  readonly top: number
  readonly nodeRef?: (element: HTMLDivElement | null) => void
}) {
  return <div className="kernel-browser-agent-pointer" data-color={color} data-dimmed={dimmed || undefined} style={{ left, top }} ref={nodeRef}>
    <IconPointerFilled aria-hidden="true" />
    <span>{name}</span>
  </div>
})
