// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, roomCollaboratorsResource, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { useRoomCollaborators } from "./data/use-room-collaborators.js"

const kernel = "k" as KernelId

test("the people of a Room are named at once when they are shown again, while the machine is still being asked", async () => {
  const store = createDataStore({ principal: "person", persistence: null }), asked: string[] = []
  // A machine that is connected and never answers.
  const link = { status: () => ({ state: "ready" }), onStatus: () => () => {}, onEvent: () => () => {}, send: (request: object) => { asked.push(Object.keys(request)[0]!); return new Promise(() => {}) }, watchSession: async () => {}, unwatchSession: async () => {}, close: async () => {} }
  const navigator = { openViewLink: () => link, kernels: { get: () => ({ byId: {} }), subscribe: () => () => {} } } as unknown as Navigator
  const seen: (string | null)[] = []
  function People() { const names = useRoomCollaborators(navigator, kernel, "r", true); seen.push(names?.join(", ") ?? null); return null }
  const show = async () => { const root = createRoot(document.createElement("div")); await act(async () => root.render(<DataProvider store={store}><People /></DataProvider>)); await act(async () => root.unmount()) }

  await show()
  assert.deepEqual([...new Set(seen)], [null], "nothing is known the first time")
  await act(async () => store.put(roomCollaboratorsResource, kernel, { roomId: "r" }, ["Ada", "Ben"]))
  seen.length = 0; asked.length = 0
  await show()
  assert.equal(seen[0], "Ada, Ben")
  assert.ok(asked.includes("GetSessionState"), "the machine is asked again")
})
