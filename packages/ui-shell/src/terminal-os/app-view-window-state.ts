// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { readAppWindowMode, type AppWindowMode, type KernelId } from "@chariox/terminal-domain"
import { bringTabForward, latestWindowTab, openWindow, switchShellMachine, type ShellState, type WindowTab } from "@chariox/terminal-os-model"

import type { AppNavigationRequest } from "./app-deep-links.js"

const navFieldsOf = (nav?: AppNavigationRequest, roomId?: string) => ({
  ...(roomId ? { roomId } : {}),
  ...(nav ? { appRoute: nav.route, appParams: nav.params, appNavNonce: nav.nonce } : {}),
})

const forbiddenParamKeys = new Set(["__proto__", "constructor", "prototype"])

/** Reads the latest deep-link navigation target attached to an App window tab, if any. */
export function appNavigationOf(tab: WindowTab): AppNavigationRequest | undefined {
  if (typeof tab.appRoute !== "string" || tab.appRoute.length === 0) return undefined
  if (typeof tab.appNavNonce !== "string" && (typeof tab.appNavNonce !== "number" || !Number.isFinite(tab.appNavNonce))) return undefined
  const raw = tab.appParams, params: Record<string, string> = {}
  if (raw && typeof raw === "object" && !Array.isArray(raw)) {
    for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
      if (typeof v === "string" && !forbiddenParamKeys.has(k)) params[k] = v
    }
  }
  return { route: tab.appRoute, params, nonce: tab.appNavNonce }
}

/** An installed App's view in a window of its own: `single` (default) brings forward the last-focused window, `multiple` opens another instance. */
export function openAppViewWindow(
  state: ShellState,
  kernel: KernelId,
  installationId: string,
  name: string,
  windowMode?: AppWindowMode,
  navigation?: AppNavigationRequest,
  roomId?: string,
): ShellState {
  const base = switchShellMachine(state, kernel)
  const extra = navFieldsOf(navigation, roomId)
  if ((readAppWindowMode(windowMode) ?? "single") === "multiple") {
    return openWindow(base, { id: "", kind: "app-view", kernel, installationId, title: name, windowMode: "multiple", ...extra })
  }
  const shown = latestWindowTab(base, tab => tab.kind === "app-view" && tab.kernel === kernel && tab.installationId === installationId)
  if (!shown) return openWindow(base, { id: "", kind: "app-view", kernel, installationId, title: name, ...extra })
  const focused = bringTabForward(base, shown.frame.id, shown.tab.id)
  if (!navigation && !roomId) return focused
  const patchTab = (tab: WindowTab) => tab.id === shown.tab.id ? { ...tab, ...extra } : tab
  const patchDesk = (desk: ShellState["desks"][number]) => ({
    ...desk,
    windows: desk.windows.map(frame => frame.id !== shown.frame.id ? frame : frame.tabs ? { ...frame, tabs: frame.tabs.map(patchTab) } : patchTab(frame)),
  })
  const [first, ...rest] = focused.desks
  return { ...focused, desks: [patchDesk(first), ...rest.map(patchDesk)] }
}
