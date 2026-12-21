// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { listAppInstallationsRequest } from "@chariox/kernel-client/notifications"
import { notesRequest } from "@chariox/kernel-client/notes"
import { expectRunCommandResult, runCommandRequest } from "@chariox/kernel-client/run-command"
import type { DeviceRequest } from "@chariox/kernel-client/device"
import type { DeviceLockRequest } from "@chariox/kernel-client/lock"

test("web clients use the shared requests through the published subpaths", () => {
  const areas: DeviceRequest = { Device: { command: { op: "areas" } } }
  const lock: DeviceLockRequest = { Device: { command: { op: "lock", action: "status" } } }
  assert.equal(areas.Device.command.op, "areas")
  assert.equal(lock.Device.command.action, "status")
  const command = { op: "capture_selection", window: { kind: "panel", window_id: "notes" } } as const
  assert.deepEqual(notesRequest(command, 443), { Notes: { command } })
  assert.deepEqual(listAppInstallationsRequest(), { ListAppInstallations: { after: null, limit: null } })
})

test("process list results are narrowed only when the machine confirms the requested operation", () => {
  assert.deepEqual(runCommandRequest({ kind: "kernel" }, { operation: "exec_list" }), {
    RunCommand: { target: { kind: "kernel" }, operation: { operation: "exec_list" } },
  })
  const response = { RunCommand: { result: { result: "exec_listed" as const, execs: [] } } }
  assert.deepEqual(expectRunCommandResult(response, "exec_listed").execs, [])
  assert.throws(() => expectRunCommandResult(response, "exec_opened"), /exec_opened/)
  assert.throws(() => expectRunCommandResult({}, "exec_listed"), /exec_listed/)
})
