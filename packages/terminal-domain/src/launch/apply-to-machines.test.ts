// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { KernelId } from "../platform/kernel-link.js"
import { applyToMachines } from "./apply-to-machines.js"

const kernel = (name: string, state: "connected" | "unreachable" = "connected") => ({ id: name as KernelId, connectivity: { state } as never })

test("the change goes to every other connected machine that has the setting; the rest are skipped without a failure", async () => {
  const sent: string[] = []
  const outcomes = await applyToMachines([kernel("mac"), kernel("phone"), kernel("b3"), kernel("laptop", "unreachable")], "mac" as KernelId, id => id !== "b3", async id => { sent.push(id) })
  assert.deepEqual(sent, ["phone"])
  assert.deepEqual(outcomes.map(item => `${item.kernel}:${item.state}`), ["mac:skipped", "phone:applied", "b3:skipped", "laptop:skipped"])
})

test("one machine failing does not stop the others and is reported for the log", async () => {
  const outcomes = await applyToMachines([kernel("a"), kernel("b")], null, () => true, async id => { if (id === "a") throw new Error("refused") })
  assert.equal(outcomes[0]?.state, "failed")
  assert.equal(outcomes[1]?.state, "applied")
})
