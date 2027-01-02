// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const edit = { tool: "app_create", status: "completed", input: { name: "Nutrition", app_id: "local.private.a" + "1".repeat(64) } }
const release = { tool: "app_build", status: "completed", input: { app_id: edit.input.app_id } }

async function room(t: TestContext, calls: readonly object[], owner = true, previews = false) {
  const shell = await mount(t)
  shell.kernel.viewerOwnsRoom = owner
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async request => {
    const reply = structuredClone(await send(request)) as Record<string, any>
    const outline = reply.SessionViewAttached?.history?.SessionHistoryOutline ?? reply.SessionHistoryOutline
    const turn = outline?.agents?.[0]?.turns?.[0]
    if (turn) {
      const tools = calls.map((call, index) => JSON.stringify({ id: String(index), ...call }))
      turn.entries = previews ? [] : tools.map((text, i) => ({
        entry_index: i + 2, entry: { kind: "provider_tool", agent_id: "agent-1", text },
      }))
      turn.blobs = previews ? tools.map((preview, i) => ({
        blob_id: String(i), kind: "provider_tool", title: "App", summary: "", preview,
        sequence_start: i + 2, sequence_end: i + 2, entry_count: 1, total_chars: preview.length, timestamp_ms: 2,
      })) : []
    }
    return reply
  }) as typeof shell.kernel.send
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 } as never) })
  await shell.openRoom()
  return { shell, button: shell.doc.querySelector<HTMLButtonElement>('[data-room-pane="agent-1"] [data-release-app]') }
}

test("row 2940: Release sends one request to the building agent and never claims installation", async t => {
  const { shell, button } = await room(t, [edit])
  assert.ok(button, "Release must appear beside the checked project in its Room")
  assert.equal(button.textContent, "Release")
  assert.match(button.closest("section")!.textContent!, /Nutrition/)
  shell.kernel.startedPromptId = "release-1"
  await act(async () => { button.click(); button.click(); await new Promise(resolve => setTimeout(resolve, 0)) })
  const requests = shell.kernel.requests.flatMap(r => "SubmitPrompt" in r ? [r.SubmitPrompt as { session_id: string; target_agent_id: string; prompt: string }] : [])
  assert.equal(requests.length, 1)
  assert.equal(requests[0]!.session_id, "room-1")
  assert.equal(requests[0]!.target_agent_id, "agent-1")
  assert.equal(requests[0]!.prompt, "Release the App you just prepared on this computer. Keep my saved entries.")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /App released/)
})

test("row 2940: the project is available from a condensed tools.find call", async t => {
  const { button } = await room(t, [{ tool: "mcp__chariox__chariox_tools_find", status: "completed", input: { call: { name: "app_create", arguments: { name: "Nutrition" } } } }], true, true)
  assert.ok(button)
})

for (const [label, calls, owner] of [
  ["a guest", [edit], false],
  ["an automatic release", [edit, release], true],
  ["a failed start", [{ ...edit, status: "failed" }], true],
  ["a search result", [{ tool: "chariox.tools.find", status: "completed", input: { query: "app_create" } }], true],
  ["an ambiguous project", [edit, { ...edit, input: { name: "Other" } }], true],
] as const) {
  test("row 2940: no Release for " + label, async t => {
    assert.equal((await room(t, calls, owner)).button, null)
  })
}
