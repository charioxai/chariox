// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import type { AgentRef } from "@chariox/terminal-domain"
import { addDesk, initialShellState, openWindow, type ShellState } from "./shell-state.js"
import { tabsForFrame } from "./window-tabs.js"
import { carryTransition, returnCarriedAgent } from "./carry-state.js"

test("carryTransition and returnCarriedAgent short-circuit on the first matching tab without scanning trailing desks", () => {
  let shell: ShellState = openWindow(initialShellState(), { id: "room-first", kind: "room", kernel: "k1", roomId: "r1" })
  const firstTab = tabsForFrame(shell.desks[0]!.windows[0]!)[0]!
  for (let i = 1; i < 20; i += 1) {
    shell = addDesk(shell)
  }

  let trailingDeskReads = 0
  const desks = shell.desks.map((desk, idx) => {
    if (idx === 0) return desk
    const proxyDesk = { ...desk }
    Object.defineProperty(proxyDesk, "windows", {
      enumerable: true,
      get() { trailingDeskReads += 1; return desk.windows },
    })
    return proxyDesk
  })
  const trackedShell: ShellState = { ...shell, desks: desks as unknown as ShellState["desks"] }
  const target: AgentRef = { kernelId: "k1" as AgentRef["kernelId"], sessionId: "r1", agentId: "a1" }
  const bounds = {
    pointer: { x: 100, y: 100 },
    viewport: { width: 1200, height: 800 },
    workspace: { x: 0, y: 0, width: 1200, height: 800 },
  }

  const carried = carryTransition(null, { type: "start", shell: trackedShell, target, tab: firstTab, ...bounds })
  assert.ok(carried)
  assert.equal(carried.deskId, shell.desks[0]!.id)
  assert.equal(trailingDeskReads, 0, `expected 0 trailing desk scans in carryTransition, got ${trailingDeskReads}`)

  const returned = returnCarriedAgent(trackedShell, carried)
  assert.equal(returned.activeDeskId, shell.desks[0]!.id)
  // On origin/main without findTabSource short-circuit, returnCarriedAgent scans trailing desks twice (38 reads);
  // short-circuiting findTabSource eliminates the initial scan (<= 19 from downstream desk transforms).
  assert.ok(trailingDeskReads <= 19, `expected <= 19 trailing desk reads in returnCarriedAgent (0 from findTabSource), got ${trailingDeskReads}`)
})
