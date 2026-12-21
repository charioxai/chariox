// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { ShellState } from "@chariox/terminal-os-model"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { deferredChunk } from "./deferred-chunk.js"

/** The Browser view is its own chunk; `useDeferredChunk` renders it immediately once loaded without React's 300 ms Suspense holdback. */
export const roomBrowserChunk = deferredChunk("room-browser", () => import("./room-browser.js"))

/** The Browser view is its own chunk; the Open menu fetches it so choosing the view needs no wait. */
export const loadRoomBrowser = roomBrowserChunk.load

/** Returns the loaded Browser component once its chunk is ready, or undefined while loading/failed. */
export const readyRoomBrowser = () => {
  const state = roomBrowserChunk.state()
  return state === "loading" || state === "failed" ? undefined : state.default
}

export const syncRoomBrowsers = (host?: RoomBrowserHost, shell?: ShellState): void => {
  const state = roomBrowserChunk.state()
  if (state !== "loading" && state !== "failed") state.syncParkedRoomBrowsers(host, shell)
}
