// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import type { RoomBrowserBinding } from "./room-display-types.js"
import type { RoomEnvironmentSnapshot } from "./room-environment-requests.js"
import { RoomBrowserControl, RoomBrowserPage } from "./room-browser-page.js"

test("RoomBrowserControl and RoomBrowserPage avoid JSON.stringify and double tab/owner scans", () => {
  const control = new RoomBrowserControl()
  const ownerA = {}
  const ownerB = {}
  const target = { kind: "browser_tab" as const, id: "tab-1" }

  const binding: RoomBrowserBinding = {
    session_id: "room-1",
    environment_id: "env-1",
    environment_kind: "browser",
  } as unknown as RoomBrowserBinding
  const snapshot: RoomEnvironmentSnapshot = {
    session_id: "room-1",
    environment_id: "env-1",
    lifecycle: "ready",
    runtime_generation: 3,
    viewport: { width: 1280, height: 800, revision: 7 },
    focused_tab_id: "tab-1",
    tabs: [
      { tab_id: "tab-0", document_revision: 1 },
      { tab_id: "tab-1", document_revision: 5 },
    ],
    input_ownership: [],
    pending_input_takeovers: [],
  } as unknown as RoomEnvironmentSnapshot

  const page = new RoomBrowserPage(
    { send: async () => { throw new Error("unexpected send") } },
    binding,
    "tab-1",
    "room-1",
    () => true,
    control,
  )

  let stringifyCalls = 0
  let someCalls = 0
  let findCalls = 0
  const origStringify = JSON.stringify
  const origSome = Array.prototype.some
  const origFind = Array.prototype.find

  JSON.stringify = ((...args: Parameters<typeof JSON.stringify>) => {
    stringifyCalls += 1
    return origStringify(...args)
  }) as typeof JSON.stringify
  Array.prototype.some = function (this: unknown[], ...args: Parameters<Array<unknown>["some"]>) {
    someCalls += 1
    return origSome.apply(this, args)
  }
  Array.prototype.find = function (this: unknown[], ...args: Parameters<Array<unknown>["find"]>) {
    findCalls += 1
    return origFind.apply(this, args)
  } as typeof Array.prototype.find

  try {
    control.claim(ownerA, target, 3)
    assert.equal(control.hasOwners(target, 3), true)
    assert.equal(control.hasOtherOwners(ownerA, target, 3), false)
    control.claim(ownerB, target, 3)
    assert.equal(control.hasOtherOwners(ownerA, target, 3), true)
    control.leave(ownerB, target, 3)
    assert.equal(control.hasOtherOwners(ownerA, target, 3), false)
    control.leave(ownerA, target, 3)
    assert.equal(control.hasOwners(target, 3), false)

    const frame = page.frame(snapshot)
    assert.deepEqual(frame, { runtimeGeneration: 3, viewportRevision: 7, documentRevision: 5 })
  } finally {
    JSON.stringify = origStringify
    Array.prototype.some = origSome
    Array.prototype.find = origFind
  }

  assert.equal(stringifyCalls, 0, "RoomBrowserControl.key must avoid JSON.stringify")
  assert.equal(someCalls, 0, "RoomBrowserControl/RoomBrowserPage must avoid Array.prototype.some allocations")
  assert.equal(findCalls, 0, "RoomBrowserPage.frame must find the tab in one pass without Array.prototype.find")
})
