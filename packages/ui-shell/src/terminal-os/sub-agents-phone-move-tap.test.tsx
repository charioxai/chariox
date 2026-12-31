// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import type { AgentRef, KernelId, Navigator } from "@chariox/terminal-domain"
import { SubAgentsCardBody, type SubAgentsCardHostDeps } from "./sub-agent-ui.js"
import { subAgentRows } from "./sub-agent-list.js"
import type { AgentTree } from "./sub-agent-tree.js"

const settle = () => act(async () => { await new Promise(done => setTimeout(done, 20)) })

test("at 390px phone with touch and without hover, tapping Move opens the agent list and tapping a choice reparents the sub-agent", async t => {
  const dom = new JSDOM('<!doctype html><div class="terminal-os" data-compact="true"><div class="shell"><div class="shell-overlay"><div id="app"></div></div></div></div>')
  const prev = {
    window: globalThis.window,
    document: globalThis.document,
    HTMLElement: globalThis.HTMLElement,
    Element: globalThis.Element,
    Node: globalThis.Node,
    MouseEvent: globalThis.MouseEvent,
    Event: globalThis.Event,
    IS_REACT_ACT_ENVIRONMENT: (globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT,
  }
  Object.assign(globalThis, {
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Element: dom.window.Element,
    Node: dom.window.Node,
    MouseEvent: dom.window.MouseEvent,
    Event: dom.window.Event,
    IS_REACT_ACT_ENVIRONMENT: true,
  })
  Object.assign(dom.window, {
    innerWidth: 390,
    innerHeight: 844,
    matchMedia: (query: string) => ({
      matches: query.includes("max-width: 700px") || query.includes("max-width: 960px"),
      media: query,
      addEventListener() {},
      removeEventListener() {},
    }),
  })
  const doc = dom.window.document
  const root = createRoot(doc.getElementById("app")!)
  t.after(async () => {
    await act(async () => root.unmount())
    Object.assign(globalThis, prev)
    dom.window.close()
  })

  const moves: Array<{ readonly target: AgentRef; readonly parent: AgentRef | null }> = []
  const navigator = {
    prompts: {
      setAgentParent: async (target: AgentRef, parent: AgentRef | null) => {
        moves.push({ target, parent })
      },
    },
  } as unknown as Navigator

  const room: AgentRef = { kernelId: "kernel-1" as KernelId, sessionId: "room-1", agentId: "agent-root" }
  const now = Date.now()
  const tree: AgentTree = {
    root: "agent-root",
    rev: 1,
    totals: { live: 2, running: 1, needs_user: 0 },
    nodes: [
      {
        agent_id: "sub-1",
        parent_agent_id: "agent-root",
        started_by: "Coordinator",
        kernel_id: null,
        alias: "release-helper",
        provider: "openai",
        model: "studio-model-pro",
        execution_mode: "build",
        permission_level: "yolo",
        effort: "high",
        depth: 1,
        state: "running",
        outcome: null,
        needs_user: false,
        deadline_ms: null,
        created_at_ms: now - 60_000,
      },
      {
        agent_id: "sub-2",
        parent_agent_id: "agent-root",
        started_by: "Coordinator",
        kernel_id: null,
        alias: "audit-reviewer",
        provider: "anthropic",
        model: "studio-model-fast",
        execution_mode: "plan",
        permission_level: "required",
        effort: "medium",
        depth: 1,
        state: "waiting",
        outcome: null,
        needs_user: false,
        deadline_ms: null,
        created_at_ms: now - 120_000,
      },
    ],
  }

  const deps: SubAgentsCardHostDeps = {
    useChoiceMenu: () => {},
    useAgents: () => ({
      [room.kernelId]: {
        [room.sessionId]: [
          { id: "agent-root", name: "Coordinator", status: "idle" } as never,
        ],
      },
    }),
    renderConfig: () => null,
    reportError: () => {},
  }

  await act(async () => root.render(
    <SubAgentsCardBody
      navigator={navigator}
      room={room}
      rows={subAgentRows(tree, now)}
      unreachable={false}
      open={() => {}}
      deps={deps}
    />,
  ))

  const moveBtn = doc.querySelector<HTMLButtonElement>('[data-sub-agent-id="sub-1"] [data-action="move-sub-agent"]')
  assert.ok(moveBtn, "Move under another agent button is present on phone without hover")

  // Tap Move without firing any mouseover/mouseenter hover events
  await act(async () => {
    moveBtn.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }))
  })
  await settle()

  const menu = doc.querySelector<HTMLElement>('[data-sub-agent-move="sub-1"]')
  assert.ok(menu, "tapping Move opens the list of target agents")
  const choice = menu.querySelector<HTMLButtonElement>('[data-action="move-sub-agent-to"][data-move-to="sub-2"]')
  assert.ok(choice, "agent list includes audit-reviewer as a move target")

  // Tap the choice to reparent sub-1 under sub-2
  await act(async () => {
    choice.dispatchEvent(new dom.window.MouseEvent("click", { bubbles: true, cancelable: true }))
  })
  await settle()

  assert.equal(moves.length, 1, "choosing an agent reparents the sub-agent once")
  assert.deepEqual(moves[0], {
    target: { kernelId: "kernel-1", sessionId: "room-1", agentId: "sub-1" },
    parent: { kernelId: "kernel-1", sessionId: "room-1", agentId: "sub-2" },
  })
  assert.equal(doc.querySelector('[data-sub-agent-move="sub-1"]'), null, "move menu closes after reparenting")
})
