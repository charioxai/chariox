// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { resolvePromptTarget, type KernelId } from "@chariox/terminal-domain"
import { activeDesk, initialShellState, openWindow } from "./shell-state.js"
import { shellPromptContext } from "./prompt-context.js"
import { selectRoomView, selectRoomWorkflow } from "./room-view-state.js"

test("WT-10 a selected node on the Room's workflow canvas targets that workflow", () => {
  const state = openWindow(initialShellState(), { id: "", kind: "room", title: "Review", kernel: "k", roomId: "r", panelSection: "workflows", workflowId: "w", selectedNodeId: "n", promptAgentId: "other" })
  const context = shellPromptContext(state)
  assert.equal(context.window?.kind, "workflow")
  assert.deepEqual(resolvePromptTarget(context, () => ["other", "a"]), { kind: "workflowNode", node: { kernelId: "k" as KernelId, sessionId: "r", workflowId: "w", nodeId: "n" } })
})

test("WT-10 choosing another workflow clears the old node instead of steering the Room agent", () => {
  let state = openWindow(initialShellState(), { id: "", kind: "room", title: "Review", kernel: "k", roomId: "r", panelSection: "workflows", workflowId: "w", selectedNodeId: "n", promptAgentId: "other" })
  const frame = activeDesk(state).windows[0]!
  state = selectRoomWorkflow(state, frame.id, frame.id, "second")
  assert.equal(resolvePromptTarget(shellPromptContext(state), () => ["other"]).kind, "none")
  assert.equal(activeDesk(state).windows[0]!.selectedNodeId, null)
  state = selectRoomView(state, frame.id, frame.id, "agents")
  assert.deepEqual(resolvePromptTarget(shellPromptContext(state), () => ["other"]), { kind: "agent", agent: { kernelId: "k", sessionId: "r", agentId: "other" }, source: "window" })
})

test("WT-10 agent panes in a Workflow window target their agent when its Agents view is selected", () => {
  const state = openWindow(initialShellState(), { id: "", kind: "workflow", title: "Review", kernel: "k", roomId: "r", panelSection: "agents", workflowId: "w", selectedNodeId: "n", promptAgentId: "a" })
  assert.deepEqual(resolvePromptTarget(shellPromptContext(state), () => ["a"]), { kind: "agent", agent: { kernelId: "k", sessionId: "r", agentId: "a" }, source: "window" })
})

// Row 1135: with nothing in front the composer proposes the default assistant (the Prompt bar), never the agent last focused.
test("an empty Desktop does not take the remembered agent, and neither does a focused program window", () => {
  const remembered = { kernelId: "k" as KernelId, sessionId: "r", agentId: "a" }
  assert.deepEqual(resolvePromptTarget(shellPromptContext(initialShellState(), remembered), () => ["a"]), { kind: "newRoom", kernelId: null })
  assert.deepEqual(resolvePromptTarget(shellPromptContext(initialShellState()), () => ["a"]), { kind: "newRoom", kernelId: null })
  const vault = openWindow(initialShellState(), { id: "", kind: "feature", title: "Vault", feature: { id: "vault" } } as never)
  assert.equal(resolvePromptTarget(shellPromptContext(vault, remembered), () => ["a"]).kind, "newRoom")
})

test("a Browser window sends a prompt or a note to the agent last focused, else New Room", () => {
  const remembered = { kernelId: "k" as KernelId, sessionId: "r", agentId: "a" }
  const browser = openWindow(initialShellState(), { id: "", kind: "feature", title: "Browser", feature: { id: "browser" }, kernel: "k" } as never)
  assert.deepEqual(resolvePromptTarget(shellPromptContext(browser, remembered), () => ["a"]), { kind: "agent", agent: remembered, source: "remembered" })
  assert.deepEqual(resolvePromptTarget(shellPromptContext(browser), () => ["a"]), { kind: "newRoom", kernelId: null })
})

test("row 917 every non-Room program window resolves to newRoom and never says takes no prompts", () => {
  const remembered = { kernelId: "k" as KernelId, sessionId: "r", agentId: "a" }
  const tabs = [
    { id: "", kind: "feature", title: "Settings", feature: { id: "settings" } },
    { id: "", kind: "feature", title: "Notification center", feature: { id: "notifications" } },
    { id: "", kind: "feature", title: "Machines", feature: { id: "machines" } },
    { id: "", kind: "feature", title: "Vault", feature: { id: "vault" } },
    { id: "", kind: "feature", title: "Files", feature: { id: "files" }, kernel: "k" },
    { id: "", kind: "feature", title: "Terminal", feature: { id: "terminal" }, kernel: "k" },
    { id: "", kind: "feature", title: "Extensions", feature: { id: "extensions" }, kernel: "k" },
    { id: "", kind: "feature", title: "Skills", feature: { id: "skills" }, kernel: "k" },
    { id: "", kind: "project", title: "Main", kernel: "k", projectId: "p1" },
    { id: "", kind: "environment", title: "Env", kernel: "k", projectId: "p1" },
    { id: "", kind: "app-view", title: "App", kernel: "k", installationId: "i1" },
  ]
  for (const tab of tabs) {
    const state = openWindow(initialShellState(), tab as never)
    const target = resolvePromptTarget(shellPromptContext(state, remembered), () => ["a"])
    assert.deepEqual(target, { kind: "newRoom", kernelId: null }, `${tab.title} resolves to newRoom`)
    assert.equal(JSON.stringify(target).includes("takes no prompts"), false)
  }
})
