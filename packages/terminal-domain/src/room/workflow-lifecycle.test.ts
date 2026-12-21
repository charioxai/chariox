// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { changeWorkflow } from "./workflow-lifecycle.js"

test("MP-08 workflow footer mutations name the workflow, never its owning Room", async () => {
  const operations: unknown[] = []
  const design = async (operation: unknown) => { operations.push(operation) }
  assert.deepEqual(await changeWorkflow("w", { kind: "rename", alias: "review" }, design), { changed: true })
  assert.deepEqual(await changeWorkflow("w", { kind: "delete" }, design), { changed: true })
  assert.deepEqual(operations, [{ kind: "workflow_update", workflow_id: "w", patch: { alias: "review" } }, { kind: "workflow_remove", workflow_id: "w" }])
  assert.equal((await changeWorkflow("w", { kind: "archive" }, design)).changed, false)
  assert.equal(operations.length, 2)
})

test("MP-08 workflow footer keeps the window open until the kernel acknowledges the operation", async () => {
  let acknowledge = () => {}
  const pending = new Promise<void>(resolve => { acknowledge = resolve })
  let finished = false
  const result = changeWorkflow("w", { kind: "delete" }, () => pending).then(value => { finished = true; return value })
  await Promise.resolve()
  assert.equal(finished, false)
  acknowledge()
  assert.deepEqual(await result, { changed: true })
  assert.deepEqual(await changeWorkflow("w", { kind: "rename", alias: "review" }, async () => { throw Error("revision conflict") }), { changed: false, reason: "revision conflict" })
})
