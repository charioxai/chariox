// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import {
  parseFrame,
  relayTokenExpiresAtMs,
  webSocketErrorMessage,
  type RelayCloseFrame,
} from "./browser-kernel-transport.js"

test("browser kernel transport parses JSON frames safely", () => {
  assert.deepEqual(parseFrame<RelayCloseFrame>('{"kind":"close","reason":"done"}'), {
    kind: "close",
    reason: "done",
  })
  assert.equal(parseFrame<RelayCloseFrame>("not-json"), null)
})

test("browser kernel transport parses token expiry defensively", () => {
  assert.equal(relayTokenExpiresAtMs("not-a-date"), 0)
  assert.equal(relayTokenExpiresAtMs("2026-05-13T00:00:00.000Z"), Date.parse("2026-05-13T00:00:00.000Z"))
})

test("browser kernel transport formats websocket errors", () => {
  assert.equal(webSocketErrorMessage(new Event("error")), "kernel websocket error")
  assert.equal(webSocketErrorMessage({ message: "network down" } as unknown as Event), "kernel websocket error: network down")
})
