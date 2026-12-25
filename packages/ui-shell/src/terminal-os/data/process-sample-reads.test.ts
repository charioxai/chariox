// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { KernelId, Navigator } from "@chariox/terminal-domain"
import { readMachineClockTime, readRoomCommandExecs, readRoomTerminals } from "./process-sample-reads.js"

const kernelId = "kernel-1" as KernelId

test("process sample reads preserve navigator binding and parse health, execs, and terminals", async () => {
  const seen: { self: unknown; kernel: KernelId; request: Record<string, unknown> }[] = []
  const navigator = {
    tag: "nav",
    async requestKernel(this: unknown, kernel: KernelId, request: Record<string, unknown>) {
      seen.push({ self: this, kernel, request })
      if ("GetDaemonHealth" in request) {
        return { DaemonHealth: { projection: { metadata: { generated_at_ms: 1_234_567 } } } }
      }
      if ("RunCommand" in request) {
        return { RunCommand: { result: { result: "exec_listed", execs: [{ exec_id: "ex-1", command: "ls", status: "running" }] } } }
      }
      if ("RoomTerminal" in request) {
        return { RoomTerminal: { result: { result: "listed", terminals: [{ terminal_id: "term-1", title: "Build shell" }] } } }
      }
      throw new Error(`unexpected request: ${JSON.stringify(request)}`)
    },
  } as unknown as Pick<Navigator, "requestKernel">

  const clockTime = await readMachineClockTime(navigator, kernelId)
  const execs = await readRoomCommandExecs(navigator, kernelId, "room-1")
  const terminals = await readRoomTerminals(navigator, kernelId, "room-1")

  assert.equal(clockTime, 1_234_567)
  assert.equal(execs.length, 1)
  assert.equal(execs[0]?.exec_id, "ex-1")
  assert.equal(terminals.length, 1)
  assert.equal(terminals[0]?.title, "Build shell")
  assert.equal(seen.length, 3)
  for (const call of seen) {
    assert.equal(call.self, navigator)
    assert.equal(call.kernel, kernelId)
  }
})
