// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { initialShellState, openWindow, type Desk } from "@chariox/terminal-os-model"
import { useOpenRoomActivities, type OpenRoomActivities } from "./use-open-room-activities.js"

function deskWithRoom(kernel: KernelId, roomId: string): Desk {
  const state = openWindow(initialShellState(), {
    id: "tab-room-1",
    kind: "room",
    title: "launch_plan",
    kernel,
    roomId,
  })
  return state.desks[0]!
}

test("useOpenRoomActivities reports live status when connected, suppresses when disconnected, and preserves snapshot identity", async t => {
  const k1 = "k1" as KernelId
  const desk = deskWithRoom(k1, "room-1")
  const frameId = desk.windows[0]!.id
  const kernelListeners = new Set<() => void>()
  const roomListeners = new Set<() => void>()
  let connected = true
  let status: string | null = "working"

  const navigator = {
    kernels: {
      get: () => ({
        order: [k1],
        byId: {
          [k1]: {
            id: k1,
            name: "studio",
            listed: true,
            connectivity: connected ? { state: "connected", protocol: 1100 } : { state: "offline" },
          },
        },
      }),
      subscribe: (fn: () => void) => { kernelListeners.add(fn); return () => kernelListeners.delete(fn) },
    },
    rooms: {
      get: () => ({
        [k1]: { phase: { state: "ready" }, rooms: [{ id: "room-1", status }] },
      }),
      subscribe: (fn: () => void) => { roomListeners.add(fn); return () => roomListeners.delete(fn) },
    },
  } as unknown as Navigator

  const snapshots: OpenRoomActivities[] = []
  function Probe() {
    snapshots.push(useOpenRoomActivities(navigator, desk))
    return null
  }
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  await act(async () => { root.render(<Probe />) })
  assert.equal(snapshots.at(-1)?.[frameId], "working")
  const firstSnapshot = snapshots.at(-1)

  // Unrelated heartbeat without status/connectivity change keeps the same object identity and avoids re-render.
  await act(async () => { for (const fn of kernelListeners) fn() })
  assert.equal(snapshots.length, 1)
  assert.equal(snapshots.at(-1), firstSnapshot)

  // Disconnecting suppresses the live activity badge.
  connected = false
  await act(async () => { for (const fn of kernelListeners) fn() })
  assert.equal(snapshots.at(-1)?.[frameId], null)

  // Reconnecting with a new room status surfaces the updated status.
  connected = true
  status = "waiting"
  await act(async () => {
    for (const fn of roomListeners) fn()
    for (const fn of kernelListeners) fn()
  })
  assert.equal(snapshots.at(-1)?.[frameId], "waiting")
})
