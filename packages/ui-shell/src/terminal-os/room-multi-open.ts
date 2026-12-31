// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { RoomViewLayout } from "@chariox/terminal-os-model"

/**
 * Row 3291: open Room parts that carry the vertical left marker in `.inner-panel-tabs`.
 * Only when more than one part is open (e.g. main + secondary, or multiple secondary views);
 * with a single open part (main only or one fullscreen secondary view), no part carries the marker.
 */
export function roomMultiOpenViews(layout: Pick<RoomViewLayout, "main" | "groups" | "fullScreen">): ReadonlySet<string> {
  const visible = new Set(
    layout.groups.flatMap(group => group.ids).concat(layout.groups.length && !layout.fullScreen ? [layout.main] : []),
  )
  return visible.size > 1 ? visible : new Set()
}
