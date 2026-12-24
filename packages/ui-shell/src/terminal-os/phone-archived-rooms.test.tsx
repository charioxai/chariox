// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// C1 Archived Rooms phone parity: Settings > Archived Rooms pushed screen, See archive in phone Start, and an agent's settings.open archived on phone.
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import type { KernelEventRecord } from "@chariox/terminal-domain"
import { uiSurfaceMinimumProtocolVersion } from "@chariox/terminal-domain/dist/ui-surface/ui-surface-minimum.js"

import { appears } from "./appears-test-support.js"
import { mount } from "./shell-test-support.js"

const ready = { state: "ready", protocol: uiSurfaceMinimumProtocolVersion } as const
const settle = (ms = 60) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
const day = 24 * 60 * 60 * 1000

test("Phone Start See archive opens Settings pushed to Archived Rooms, Restore restores, and Back returns to sections", async t => {
  const shell = await mount(t, {
    compact: true,
    beforeStart: ({ kernel }) => {
      kernel.archivedRooms = [
        { id: "room-old", alias: "Old spike", project_id: null, archived_at_ms: Date.now() - 2 * day },
        { id: "room-bash", alias: "Bug bash", project_id: "p1", archived_at_ms: Date.now() - 3 * 60 * 1000 },
      ]
    },
  })
  await act(async () => { shell.kernel.setStatus(ready) })
  await settle()

  await shell.click("[data-dock-start]")
  const seeArchive = await appears(() => shell.doc.querySelector<HTMLButtonElement>("[data-phone-start-panel] [data-action='see-archive']"), "phone Start shows See archive")
  assert.equal(seeArchive.getAttribute("data-ui-action"), "settings.open")

  await shell.click("[data-phone-start-panel] [data-action='see-archive']")
  await appears(() => shell.doc.querySelector("[data-archived-rooms]"), "Settings pushed directly to Archived Rooms")
  await appears(() => shell.doc.querySelector("[data-archived-room='room-old'] button"), "the archived Room is listed with Restore")
  assert.ok(!shell.doc.querySelector("[data-phone-start-panel]"), "phone Start closes when opening Archived Rooms")
  assert.equal(shell.doc.querySelector(".settings-shell .inner-panel")?.hasAttribute("hidden"), true, "section list is hidden while detail screen is pushed")
  assert.equal(shell.doc.querySelector("[data-archived-room='room-old'] button")?.getAttribute("data-ui-action"), "room.restore")

  await shell.click("[data-archived-room='room-old'] button")
  assert.deepEqual(shell.kernel.requests.filter(req => "RestoreSession" in req), [{ RestoreSession: { session_id: "room-old" } }])
  await settle()
  assert.ok(!shell.doc.querySelector("[data-archived-room='room-old']"), "restored Room leaves immediately")
  assert.ok(shell.doc.querySelector("[data-archived-room='room-bash']"), "remaining archived Room stays visible")

  await shell.click("[data-phone-page-back]")
  await settle()
  assert.equal(shell.doc.querySelector(".settings-shell .inner-panel")?.hasAttribute("hidden"), false, "Back returns to Settings sections")
  assert.equal(shell.doc.querySelector(".settings-shell .room-workspace")?.hasAttribute("hidden"), true, "detail view hides after Back")
})

test("C1 agent settings.open archived opens Archived Rooms on a registered phone surface; Restore stays the person's", async t => {
  const shell = await mount(t, {
    compact: true,
    beforeStart: ({ kernel }) => {
      kernel.archivedRooms = [
        { id: "room-old", alias: "Old spike", project_id: null, archived_at_ms: Date.now() - 2 * day },
      ]
    },
  })
  await act(async () => { shell.kernel.setStatus(ready) })
  await settle(80)

  await act(async () => {
    shell.kernel.emit({
      event: "ui_action_requested", surface_id: "uis-1", call_id: "uic-arch-open",
      agent: { id: "agent-1", name: "Ada", colour: "violet" },
      action: "settings.open", input: { section: "archived" }, deadline_ms: 20_000,
    } as unknown as KernelEventRecord)
  })
  await settle(1200)
  assert.ok(shell.doc.querySelector("[data-archived-rooms]"), "settings.open archived opens Archived Rooms on phone")
  assert.ok(shell.doc.querySelector("[data-archived-room='room-old']"), "archived Room row is shown")

  await act(async () => {
    shell.kernel.emit({
      event: "ui_action_requested", surface_id: "uis-1", call_id: "uic-arch-restore",
      agent: { id: "agent-1", name: "Ada", colour: "violet" },
      action: "room.restore", input: { room: "Old spike" }, deadline_ms: 20_000,
    } as unknown as KernelEventRecord)
  })
  await settle(1200)
  assert.deepEqual(shell.kernel.requests.filter(req => "RestoreSession" in req), [], "an agent never restores a Room: room.restore is the person's (the kernel's person-only list)")
  const restoreAnswer = shell.kernel.requests.find(req => "AnswerUiAction" in req && (req as { AnswerUiAction: { call_id: string } }).AnswerUiAction.call_id === "uic-arch-restore") as { AnswerUiAction: { ok: boolean; code?: string } } | undefined
  assert.equal(restoreAnswer?.AnswerUiAction.code, "unknown_action", "the screen refuses a room.restore its catalogue does not declare")
})
