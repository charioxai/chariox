// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserRestartMinimumProtocolVersion, browserRestartRequest, kernelSupportsBrowserRestart } from "./kernel-browser-restart.js"
import type { OutlineKernel } from "../navigator/outline.js"

const kernel = (connectivity: unknown) => ({ id: "k", name: "b3", connectivity }) as unknown as OutlineKernel

test("only a connected kernel that knows the restart op is offered a browser restart", () => {
  assert.equal(kernelSupportsBrowserRestart(kernel({ state: "connected", protocol: browserRestartMinimumProtocolVersion })), true)
  assert.equal(kernelSupportsBrowserRestart(kernel({ state: "connected", protocol: browserRestartMinimumProtocolVersion - 1 })), false)
  assert.equal(kernelSupportsBrowserRestart(kernel({ state: "connected" })), false)
  assert.equal(kernelSupportsBrowserRestart(kernel({ state: "offline", protocol: 2000 })), false)
  assert.deepEqual(browserRestartRequest, { KernelBrowser: { command: { op: "restart" } } })
})
