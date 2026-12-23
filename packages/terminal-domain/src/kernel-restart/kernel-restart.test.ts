// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { kernelRestartMinimumProtocolVersion, kernelSupportsKernelRestart, restartKernelRequest } from "./kernel-restart.js"
import type { OutlineKernel } from "../navigator/outline.js"

const kernel = (connectivity: unknown) => ({ id: "k", name: "b3", connectivity }) as unknown as OutlineKernel

test("only a connected kernel that knows the restart request is offered Restart Kernel", () => {
  assert.equal(kernelSupportsKernelRestart(kernel({ state: "connected", protocol: kernelRestartMinimumProtocolVersion })), true)
  assert.equal(kernelSupportsKernelRestart(kernel({ state: "connected", protocol: kernelRestartMinimumProtocolVersion - 1 })), false)
  assert.equal(kernelSupportsKernelRestart(kernel({ state: "needs-update", protocol: 900 })), false)
  assert.equal(kernelSupportsKernelRestart(kernel({ state: "offline", protocol: 2000 })), false)
  assert.deepEqual(restartKernelRequest, { RestartKernel: {} })
})
