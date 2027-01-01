// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

import type { AgentRef, KernelId, Navigator } from "@chariox/terminal-domain"
import type { SubAgentRow } from "./sub-agent-list.js"
import { SubAgentsCardBody, type SubAgentsCardHostDeps } from "./sub-agent-ui.js"

test("sub-agent Move choice menu carries a visible Move … under another agent title above its choices", async t => {
  const host = document.createElement("div")
  host.className = "terminal-os shell"
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
  })

  const room: AgentRef = { kernelId: "k1" as KernelId, sessionId: "r1", agentId: "a1" }
  const rows: SubAgentRow[] = [
    {
      id: "sub-1",
      name: "docs-checker",
      word: "waiting",
      status: "waiting",
      settings: { provider: "claude", model: "claude-haiku" },
      config: { accountProfile: "default", worktree: "", provider: "claude", model: "claude-haiku", effort: "", mode: "build", permission: "yolo" },
      dimmed: false,
      children: [],
    },
    {
      id: "sub-2",
      name: "audit-reviewer",
      word: "done",
      status: "done",
      settings: { provider: "claude", model: "claude-haiku" },
      config: { accountProfile: "default", worktree: "", provider: "claude", model: "claude-haiku", effort: "", mode: "build", permission: "yolo" },
      dimmed: false,
      children: [],
    },
  ]
  const deps: SubAgentsCardHostDeps = {
    useAgents: () => ({
      list: [
        { id: "a1", kernelId: "k1" as KernelId, sessionId: "r1", name: "agent-1", parentId: null, kind: "agent" },
        { id: "a2", kernelId: "k1" as KernelId, sessionId: "r1", name: "audit-reviewer", parentId: null, kind: "agent" },
      ],
    }) as never,
    useChoiceMenu: () => {},
    renderConfig: () => "claude-haiku",
    reportError: () => {},
  }
  const navigator = {
    prompts: { setAgentParent: async () => {} },
  } as unknown as Navigator

  await act(async () => {
    root.render(
      <SubAgentsCardBody
        navigator={navigator}
        room={room}
        rows={rows}
        unreachable={false}
        open={() => {}}
        deps={deps}
      />,
    )
  })

  const moveBtn = host.querySelector<HTMLButtonElement>('[data-action="move-sub-agent"]')
  assert.ok(moveBtn, "Move button renders for sub-agent row")
  assert.equal(moveBtn.getAttribute("aria-label"), "Move docs-checker under another agent")

  await act(async () => { moveBtn.click() })

  const menu = host.querySelector<HTMLElement>('[data-sub-agent-move="sub-1"]')
  assert.ok(menu, "Move choice menu opens")
  assert.equal(menu.getAttribute("aria-label"), "Move docs-checker under another agent")

  const title = menu.querySelector<HTMLElement>("[data-sub-agent-move-title]")
  assert.ok(title, "Move choice menu renders a visible title")
  assert.equal(title.textContent, "Move docs-checker under another agent")
  assert.ok(title.classList.contains("choice-section-label"), "Move title uses standard choice-section-label styling")

  const choices = [...menu.querySelectorAll<HTMLButtonElement>('[data-action="move-sub-agent-to"]')]
  assert.deepEqual(
    choices.map(btn => btn.textContent?.trim()),
    ["audit-reviewer", "A Room agent of its own"],
  )
})
