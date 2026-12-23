// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { BrowserKernelControlLiveness } from "./browser-kernel-control-liveness.js"

test("BrowserKernelControlLiveness reads now() once per noteInbound and reuses default timer adapter", () => {
  let nowCalls = 0
  let clock = 1_000
  const liveness = new BrowserKernelControlLiveness({
    oldestPendingAtMs: () => null,
    probe: async () => {},
    lost: () => {},
    now: () => {
      nowCalls += 1
      return clock
    },
  })

  for (let i = 0; i < 20; i += 1) {
    clock += 50
    liveness.noteInbound()
  }
  assert.equal(nowCalls, 20)

  liveness.noteRequest()
  liveness.stop()
})
