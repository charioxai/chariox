// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Find the open window tabs of one program (a "service"), across every Desk.

import { tabsForFrame, type WindowFrame, type WindowTab } from "./window-tabs.js"

export interface ServiceTab<D extends { windows: WindowFrame[] }> {
  desk: D
  frame: WindowFrame
  tab: WindowTab
}

export function tabMatchesService(tab: WindowTab, service: string): boolean {
  if (tab.kind === "feature") return (tab.feature as { id: string }).id === service
  return ((tab.service as string | undefined) || (tab.kind as string | undefined)) === service
}

export function matchingServiceTabs<D extends { windows: WindowFrame[] }>(desks: readonly D[], service: string): ServiceTab<D>[] {
  return desks.flatMap(desk =>
    desk.windows.flatMap(frame =>
      tabsForFrame(frame)
        .filter(tab => tabMatchesService(tab, service))
        .map(tab => ({ desk, frame, tab })),
    ),
  )
}
