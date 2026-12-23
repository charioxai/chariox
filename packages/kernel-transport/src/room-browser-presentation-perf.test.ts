// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomBrowserRegion } from "./room-display-types.js"
import type { RoomEnvironmentSnapshot } from "./room-environment-requests.js"
import { readRoomBrowserPresentation, roomBrowserAction } from "./room-browser-presentation.js"

test("readRoomBrowserPresentation and roomBrowserAction avoid find/every/join array allocations", () => {
  const binding = { session_id: "room", environment_id: "environment" }
  const region = { tab_id: "tab", generation: 5, document_id: "browser-doc", viewport_width: 1280, viewport_height: 800 } as RoomBrowserRegion
  const environment = {
    ...binding, runtime_generation: 7,
    viewport: { revision: 0, desktop_pixel_width: 1600, desktop_pixel_height: 1200, css_width: 1600, css_height: 1200 },
    tabs: [{ tab_id: "tab", document_revision: 9 }],
  } as unknown as RoomEnvironmentSnapshot
  const measured = {
    environment_id: "environment", runtime_generation: 7, viewport_revision: 0, document_revision: 9,
    browser_generation: 5, document_id: "browser-doc", content_rect: { x: 40, y: 160, width: 1280, height: 800 },
    css_width: 1280, css_height: 800,
  }
  const response = { RoomEnvironmentTabAccessibility: { accessibility: { session_id: "room", tab_id: "tab", document_revision: 9, display_binding: measured } } }

  const origFind = Array.prototype.find
  const origEvery = Array.prototype.every
  const origJoin = Array.prototype.join
  let findCalls = 0
  let everyCalls = 0
  let joinCalls = 0
  Array.prototype.find = function (this: unknown, ...args: Parameters<typeof origFind>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-browser-presentation.js:")) findCalls++
    return origFind.apply(this, args)
  } as typeof origFind
  Array.prototype.every = function (this: unknown, ...args: Parameters<typeof origEvery>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-browser-presentation.js:")) everyCalls++
    return origEvery.apply(this, args)
  } as typeof origEvery
  Array.prototype.join = function (this: unknown, ...args: Parameters<typeof origJoin>) {
    if (((new Error().stack ?? "").split("\n")[2] ?? "").includes("room-browser-presentation.js:")) joinCalls++
    return origJoin.apply(this, args)
  } as typeof origJoin

  try {
    const presentation = readRoomBrowserPresentation(response, binding, region, environment)
    const action = roomBrowserAction({ kind: "key", key: "k", modifiers: 2 | 8 }, presentation, environment)
    assert.deepEqual(action, { kind: "keyboard_key", key: "ctrl+shift+k", repeat: 1 })
    assert.equal(findCalls, 0, "readRoomBrowserPresentation should find tab without Array.prototype.find")
    assert.equal(everyCalls, 0, "readRoomBrowserPresentation should validate numeric bounds directly without Array.prototype.every")
    assert.equal(joinCalls, 0, "roomBrowserAction should format modifier key chord without Array.prototype.join")
  } finally {
    Array.prototype.find = origFind
    Array.prototype.every = origEvery
    Array.prototype.join = origJoin
  }
})
