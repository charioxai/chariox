// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

test("row 1706: a restored Room hides the stale Room-ended archive work strip while still showing explicit user stops", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await shell.openRoom()

  const emitWork = (work: Record<string, unknown>) => act(async () => {
    shell.kernel.emit({ event: "agent_work_updated", session_id: "room-1", work })
    await new Promise(resolve => setTimeout(resolve, 25))
  })
  const stackText = () => shell.doc.querySelector("[data-agent-work-stack]")?.textContent ?? ""

  // Restoring a Room archived mid-turn leaves a cancelled task with reason "Room ended or agent removed".
  await emitWork({
    work_id: "prompt-archived",
    revision: 2,
    agent_id: "agent-1",
    prompt_id: "prompt-archived",
    state: "cancelled",
    reason: "Room ended or agent removed",
  })
  assert.doesNotMatch(stackText(), /Room ended or agent removed/)
  assert.doesNotMatch(stackText(), /Stopped/)

  // An explicit user stop on a later turn still shows its Stopped receipt.
  await emitWork({
    work_id: "prompt-stopped",
    revision: 3,
    agent_id: "agent-1",
    prompt_id: "prompt-stopped",
    state: "cancelled",
    reason: "Stopped by the user",
  })
  assert.match(stackText(), /Stopped by the user/)
  assert.match(stackText(), /Stopped/)
})
