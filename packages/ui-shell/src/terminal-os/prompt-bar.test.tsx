// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>
const input = (shell: Shell) => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!

test("WT-07 the Prompt bar has a field with plus, mute, microphone and Send icons", async t => {
  const shell = await mount(t)
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)) })
  assert.ok(shell.doc.querySelector("[data-prompt-bar]"))
  assert.equal(input(shell).placeholder, "Ask to start a new Room…")
  assert.deepEqual([...shell.doc.querySelectorAll("[data-prompt-bar] .prompt-plus, [data-prompt-bar] .prompt-toolbar button")].map(button => button.getAttribute("aria-label")), ["Add to the prompt", "Unmute", "Talk", "Use microphone", "Send prompt"])
  assert.ok(shell.doc.querySelector(".prompt-toolbar [data-action='attach-files']") === null, "files are added through plus")
  assert.ok(shell.doc.querySelector("[data-prompt-target], [data-action='capture-prompt'], [data-action='prompt-queue'], [data-action='prompt-commands'], [data-action='new-room']") === null)
})

test("row 1813: context-window ring lives inside the + menu instead of the prompt bar on desktop and phone", async t => {
  for (const compact of [false, true]) {
    await t.test(compact ? "phone" : "desktop", async sub => {
      const shell = await mount(sub, {
      compact,
      beforeStart: ({ kernel }) => {
        const send = kernel.send.bind(kernel)
        kernel.send = async <T,>(request: Parameters<typeof send>[0]): Promise<T> => {
          if ("GetAgentUsageSnapshot" in request) {
            const asked = (request as { GetAgentUsageSnapshot: { session_id: string; agent_id: string } }).GetAgentUsageSnapshot
            return {
              AgentUsageSnapshot: {
                snapshot: {
                  session_id: asked.session_id,
                  agent_id: asked.agent_id,
                  route: { target: "local", target_kernel_id: "k1" },
                  context: { used_tokens: 42_000, limit_tokens: 200_000 },
                },
              },
            } as T
          }
          return send<T>(request)
        }
      },
    })
    await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1051 }) })
    await shell.openRoom()
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })

    assert.equal(
      shell.doc.querySelector("[data-prompt-bar] .prompt-toolbar .prompt-context-ring"),
      null,
      `compact=${compact}: context ring must not sit inside prompt toolbar`,
    )
    const plus = shell.doc.querySelector<HTMLButtonElement>("[data-prompt-bar] [data-action='prompt-plus']")!
    assert.ok(plus, "plus button present")
    await act(async () => { plus.click(); await new Promise(resolve => setTimeout(resolve, 25)) })
    const usageItem = shell.doc.querySelector<HTMLButtonElement>(".prompt-plus-menu [data-action='agent-usage']")
    assert.ok(usageItem, `compact=${compact}: usage item must appear inside + menu`)
    assert.ok(usageItem.querySelector(".prompt-context-ring"), `compact=${compact}: usage item renders the context ring`)
      await act(async () => { usageItem.click(); await new Promise(resolve => setTimeout(resolve, 25)) })
      assert.ok(shell.doc.querySelector("[data-agent-usage-menu]"), `compact=${compact}: clicking usage item opens AgentUsageMenu`)
    })
  }
})
