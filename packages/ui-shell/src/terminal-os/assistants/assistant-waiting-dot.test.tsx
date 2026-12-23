// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { addWindowTab, initialShellState, openWindow } from "@chariox/terminal-os-model"
import { mount } from "../shell-test-support.js"

const makeWaitingAssistant = () => [{
  assistant_id: "assistant-00000000000000000000000000000001",
  name: "Helper",
  provider: "claude",
  model: "claude-opus-4-6",
  account_profile: null,
  effort: null,
  is_default: true,
  default_since_ms: 1_797_239_000_001,
  thread: { session_id: "hidden-assistant-1", agent_id: "assistant-agent-1" },
  machine_alias: "studio",
  activity: "waiting" as const,
  created_at_ms: 1_797_239_000_001,
}]

test("row 1816: Assistants window header and thread pane header show orange waiting dot when assistant waits", async t => {
  const singleTabShell = openWindow(initialShellState(), {
    id: "t-asst",
    kind: "feature",
    feature: { id: "assistants" },
    title: "Assistants",
  })

  const single = await mount(t, {
    shell: singleTabShell,
    beforeStart: ({ kernel }) => {
      kernel.assistants = makeWaitingAssistant()
      kernel.interactions = [{
        surface: "card",
        card_type: "provider_native_permission",
        id: "int-1",
        agent_id: "assistant-agent-1",
        kind: "permission",
        level: "normal",
        title: "Run command",
        message: "Proceed with cleanup?",
        requested_at_ms: 1,
        choices: [{ id: "yes", label: "Allow once", style: "primary" }],
      }]
    },
  })
  await act(async () => { single.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await single.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  assert.ok(
    single.doc.querySelector(".window-single-title [data-tab-waiting]"),
    "single-tab Assistants window header must show the orange waiting dot",
  )
  assert.ok(
    single.doc.querySelector(".agent-head .agent-dot.waiting"),
    "AssistantThread AgentPane header must show the orange waiting dot while an interaction waits",
  )
})

test("row 1816: hidden Assistants tab shows orange waiting dot when an assistant waits", async t => {
  const singleTabShell = openWindow(initialShellState(), {
    id: "t-asst",
    kind: "feature",
    feature: { id: "assistants" },
    title: "Assistants",
  })
  const frameId = singleTabShell.desks[0]!.windows[0]!.id
  const twoTabShell = addWindowTab(singleTabShell, frameId, {
    id: "t-settings",
    kind: "feature",
    feature: { id: "settings" },
    title: "Settings",
  })

  const hidden = await mount(t, {
    shell: twoTabShell,
    beforeStart: ({ kernel }) => { kernel.assistants = makeWaitingAssistant() },
  })
  await act(async () => { hidden.kernel.setStatus({ state: "ready", protocol: 1051 }) })
  await hidden.kernel.pushResources()
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 120)) })

  const asstTab = [...hidden.doc.querySelectorAll(".window-tab")].find(el => /Assistants/i.test(el.textContent || ""))
  assert.ok(asstTab, "Assistants tab is rendered in the tab strip")
  assert.ok(
    asstTab.querySelector("[data-tab-waiting]"),
    "hidden Assistants tab must show the orange waiting dot when an assistant waits",
  )
})
