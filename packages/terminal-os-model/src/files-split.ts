// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Where a Files window puts the line between its list and its preview: the list's share of the width, kept on the window's tab like the rest of its arrangement, so a reload brings it back.
import { updateActiveDeskTab, type ShellState } from "./shell-state.js"
import type { WindowTab } from "./window-tabs.js"

export const filesSplitOf = (tab: WindowTab): number | null => typeof tab.filesSplit === "number" && tab.filesSplit > 0 && tab.filesSplit < 1 ? tab.filesSplit : null

export function setFilesSplit(state: ShellState, windowId: string, tabId: string, ratio: number): ShellState {
  if (!(ratio > 0 && ratio < 1)) return state
  return updateActiveDeskTab(state, windowId, tabId, tab => ({ ...tab, filesSplit: ratio }))
}
