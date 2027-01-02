// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

const edit = { tool: "app_create", status: "completed", input: { name: "Nutrition", app_id: "local.private.a" + "1".repeat(64) } }
const release = { tool: "app_build", status: "completed", input: { app_id: edit.input.app_id } }

async function room(t: TestContext, calls: readonly object[], owner = true, previews = false, working = false) {
  const shell = await mount(t)
  shell.kernel.viewerOwnsRoom = owner
  const send = shell.kernel.send.bind(shell.kernel)
  shell.kernel.send = (async request => {
    const reply = structuredClone(await send(request)) as Record<string, any>
    const state = reply.SessionViewAttached?.state?.SessionState ?? reply.SessionState
    if (working && state) state.agent_activity["agent-1"] = { status: "working", busy: true, active_prompt_count: 1 }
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

test("row 2940: single underscore MCP create offers Release", async t => {
  assert.ok((await room(t, [{ ...edit, tool: "mcp_chariox_app_create" }])).button)
})

test("row 2940: single underscore tools.find preview offers Release", async t => {
  const wrapped = { tool: "mcp_chariox_chariox_tools_find", status: "completed", input: { call: { name: edit.tool, arguments: edit.input } } }
  assert.ok((await room(t, [wrapped], true, true)).button)
})

const start = { ...edit, input: { name: "Nutrition" } }
for (const [label, calls] of [
  ["after a failed start", [{ ...start, status: "failed" }, start]],
  ["after a validation error", [{ ...start, error: "Check the request" }, start]],
  ["after an incomplete attempt", [{ ...start, status: "running" }, start]],
  ["of the same new project", [start, start]],
  ["of the same installed project", [edit, edit]],
] as const) {
  test("row 2940: retry " + label + " offers one Release", async t => {
    const { shell, button } = await room(t, calls)
    assert.ok(button)
    assert.equal(shell.doc.querySelectorAll("[data-release-app]").length, 1)
  })
}

test("row 2940: hide Release while the builder is working", async t => {
  assert.equal((await room(t, [edit], true, false, true)).button, null)
})

test("row 2940: hide Release on connection loss", async t => {
  const { shell, button } = await room(t, [edit])
  assert.ok(button)
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "Connection lost" }) })
  assert.equal(shell.doc.querySelector("[data-release-app]"), null)
})

for (const [label, calls, owner] of [
  ["a single underscore MCP build", [edit, { ...release, tool: "mcp_chariox_app_build" }], true],
  ["two installed Apps with the same name", [edit, { ...edit, input: { name: "Nutrition", app_id: "local.private.a" + "2".repeat(64) } }], true],
  ["two new projects", [start, { ...start, input: { name: "Other" } }], true],
  ["only errors", [{ ...start, error: "Bad request" }, { ...start, status: "failed" }], true],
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
