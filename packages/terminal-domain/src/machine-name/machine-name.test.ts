// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { machineNameSet, setMachineNameRequest } from "./machine-name.js"

test("a rename is the kernel's SetMachineName and only MachineNameSet confirms it", () => {
  assert.deepEqual(setMachineNameRequest("Studio Mac"), { SetMachineName: { name: "Studio Mac" } })
  assert.deepEqual(setMachineNameRequest(null), { SetMachineName: { name: null } })
  assert.equal(machineNameSet({ MachineNameSet: { name: "Studio Mac" } }), true)
  assert.equal(machineNameSet({ Error: {} }), false)
  assert.equal(machineNameSet(null), false)
})
