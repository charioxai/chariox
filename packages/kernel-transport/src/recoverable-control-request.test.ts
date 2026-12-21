// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import type { PendingKernelRequest } from "./browser-kernel-request-correlation.js"
import { isRecoverableControlRequest } from "./recoverable-control-request.js"

const pending = (request: unknown, requestKind = "KernelBrowser"): PendingKernelRequest => ({
  lane: "control", requestId: "r", commandId: "c", request, requestKind, createdAtMs: 0, timeoutMs: 1, timeoutMessage: "",
  resolve: () => {}, reject: () => {}, timeout: null, relayPrivateKey: null,
})
// The serialized shapes: the mirror's `mirror_input` carries `action` (browser-mirror2.ts), the others `input`.
const browser = (op: string, input: unknown) => ({ KernelBrowser: { command: { op, tab_id: "t", generation: 1, ...(op === "mirror_input" ? { subscription_id: "s", sequence: 3, action: input } : { input }) } } })

for (const op of ["input", "display_input", "mirror_input"]) test(`a typed ${op} key replays after a kernel relay blip`, () => {
  assert.equal(isRecoverableControlRequest(pending(browser(op, { kind: "text", text: "a" }))), true)
  assert.equal(isRecoverableControlRequest(pending(browser(op, { kind: "key", key: "Enter" }))), true)
})
test("a mirror pointer action is never replayed", () => {
  assert.equal(isRecoverableControlRequest(pending(browser("mirror_input", { kind: "click", x: 1, y: 1 }))), false)
})

test("pointer and wheel input is never replayed", () => {
  for (const input of [{ kind: "click", x: 1, y: 1 }, { kind: "scroll", x: 1, y: 1, delta_x: 0, delta_y: 5 }, { kind: "drag", x: 1, y: 1, to_x: 2, to_y: 2 }])
    assert.equal(isRecoverableControlRequest(pending(browser("display_input", input))), false)
})

test("other browser commands stay non-replayable", () => {
  assert.equal(isRecoverableControlRequest(pending({ KernelBrowser: { command: { op: "navigate" } } })), false)
})
