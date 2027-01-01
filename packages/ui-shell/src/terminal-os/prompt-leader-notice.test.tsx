// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import { mount } from "./shell-test-support.js"

const menu = '[data-prompt-bar] [data-action="prompt-plus"]'
const choice = '.prompt-plus-menu select[aria-label="Tell Orchard"]'

for (const compact of [false, true]) {
  test(`one prompt can ask the leader for a notice on ${compact ? "phone" : "desktop"}`, async t => {
    const shell = await mount(t, {
      compact,
      beforeStart: ({ kernel }) => {
        kernel.startedPromptId = "harvest"
        if (!compact) kernel.moreAgents = ["Orchard"]
        Object.assign(kernel.agentSettings, { parent_agent_id: compact
          ? { agent_id: "orchard", room_id: "workshop", started_by: "Orchard" }
          : { agent_id: "Orchard" } })
      },
    })
    await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1167 }))
    await shell.openRoom()
    const open = async () => {
      await shell.click(menu)
      const select = shell.doc.querySelector<HTMLSelectElement>(choice)
      assert.ok(select, "the menu names the agent leading this task")
      return select
    }
    const select = await open()
    assert.equal(select.value, "")
    assert.deepEqual([...select.options].map(option => option.text), ["Not", "When there is a result", "After every turn"])
    const mode = compact ? "every_turn" : "results"
    await shell.choose(choice, mode)
    const input = shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
    await act(async () => {
      fireEvent.focus(input)
      input.value = "Check the fruit"
      fireEvent.input(input)
    })
    await shell.click('[data-action="send-prompt"]')
    const prompts = shell.kernel.requests.filter(request => "SubmitPrompt" in request)
    assert.equal(prompts.length, 1)
    assert.equal((prompts[0]!.SubmitPrompt as { notify?: string }).notify, mode)
    assert.equal((await open()).value, "", "the next prompt starts with no follow")
  })
}

test("a prompt without a leader has no audience choice", async t => {
  const shell = await mount(t)
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1167 }))
  await shell.openRoom()
  await shell.click(menu)
  assert.ok(shell.doc.querySelector(".prompt-plus-menu"))
  assert.equal(shell.doc.querySelector('.prompt-plus-menu select[aria-label^="Tell "]'), null)
})
