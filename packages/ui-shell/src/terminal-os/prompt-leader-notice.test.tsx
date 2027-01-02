// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { fireEvent } from "@testing-library/react"
import { mount } from "./shell-test-support.js"

const menu = '[data-prompt-bar] [data-action="prompt-plus"]'
const choice = '.prompt-plus-menu button[aria-label="Tell Orchard"]'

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
      const button = shell.doc.querySelector<HTMLButtonElement>(choice)
      assert.ok(button, "the menu names the agent leading this task")
      return button
    }
    const button = await open()
    assert.equal(button.dataset.value, "")
    assert.equal(button.getAttribute("aria-haspopup"), "menu")
    await shell.click(choice)
    const choices = '[role="menu"][aria-label="Tell Orchard choices"] [role="menuitemradio"]'
    const options = [...shell.doc.querySelectorAll(choices)]
    assert.deepEqual(options.map(option => option.textContent), ["Never", "When there is a result", "After every turn"])
    assert.deepEqual(options.map(option => option.getAttribute("aria-checked")), ["true", "false", "false"])
    const mode = compact ? "every_turn" : "results"
    await shell.click(`${choices}[data-choice="${mode}"]`)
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
    assert.equal((await open()).dataset.value, "", "the next prompt starts with no follow")
  })
}

test("a prompt without a leader has no audience choice", async t => {
  const shell = await mount(t)
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1167 }))
  await shell.openRoom()
  await shell.click(menu)
  assert.ok(shell.doc.querySelector(".prompt-plus-menu"))
  assert.equal(shell.doc.querySelector('.prompt-plus-menu [aria-label^="Tell "]'), null)
})
