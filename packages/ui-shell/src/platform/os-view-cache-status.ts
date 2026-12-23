// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** An inert preview keeps the space of status indicators without claiming their old state. */
export function hideCachedStatus(root: HTMLElement): void {
  const dots = ".kernel-status-dot, .agent-dot, .room-card-state, .room-agent-summary-items"
  for (const dot of [...(root.matches(dots) ? [root] : []), ...root.querySelectorAll<HTMLElement>(dots)]) {
    for (const element of [dot, ...dot.querySelectorAll<HTMLElement | SVGElement>("*")]) element.style.setProperty("visibility", "hidden", "important")
  }
}
