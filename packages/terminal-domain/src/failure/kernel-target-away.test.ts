// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { isKernelTargetAwayMessage } from "./plain-kernel-failure.js"

test("every Cloud refusal that says the kernel target is not available now counts as the kernel being away", () => {
  for (const message of [
    "Selected relay kernel target is not online; next: start or reconnect this kernel target, or choose another online target",
    "Selected relay kernel target is stale (last heartbeat 71s ago); next: reconnect this kernel target",
    "Selected relay kernel target is draining; next: reconnect through another online relay target while this target drains",
    "No fresh online relay kernel target matches requested daemon id kernel-1; candidates: stale:heartbeat_expired=1; next: reconnect a kernel target",
  ]) assert.ok(isKernelTargetAwayMessage(message), message)
  assert.ok(!isKernelTargetAwayMessage("Relay realm was not found for this account"))
})
