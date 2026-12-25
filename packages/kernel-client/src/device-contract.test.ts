// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import test from "node:test"
import {
  deviceAreas, type DeviceArea, type DeviceRequest, type PowerState,
} from "@chariox/kernel-client/device"

const kernel = new URL("../../../apps/kernel/base/src/local/api/", import.meta.url)

test("the public device areas follow DeviceArea::ALL in order, including lock", () => {
  const source = readFileSync(new URL("types/device.rs", kernel), "utf8")
  const all = source.match(/pub const ALL: \[DeviceArea; (\d+)\] = \[([^\]]+)\]/)!
  const names = [...all[2]!.matchAll(/DeviceArea::(\w+)/g)].map(match => match[1]!.toLowerCase())
  const lock: DeviceArea = "lock"
  assert.equal(names.length, Number(all[1]))
  assert.equal(names.length, 11)
  assert.ok(deviceAreas.includes(lock))
  assert.deepEqual(deviceAreas, names)
  const status: DeviceRequest = { Device: { command: { op: "lock", action: "status" } } }
  assert.equal(status.Device.command.op, lock)
})

test("the charging status uses the device wire names", () => {
  const power: PowerState = { battery_percent: 80, state: "not_charging", on_external_power: true, warning: "none", not_charging_reason: "charge_limit" }
  assert.equal(power.not_charging_reason, "charge_limit")
})
