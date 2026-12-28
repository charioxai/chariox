// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { memoryStorage, mount } from "./shell-test-support.js"

const ready = { state: "ready", protocol: 1030 } as const
const settle = (ms = 30) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })
const day = 24 * 60 * 60 * 1000
type Shell = Awaited<ReturnType<typeof mount>>
const rows = (shell: Shell) => [...shell.doc.querySelectorAll<HTMLElement>("[data-archived-room]")].map(row => `${row.querySelector(".kernel-choice-name > span")?.textContent} | ${row.querySelector("small")?.textContent}`)

async function openArchive(t: Parameters<typeof mount>[0]) {
  const shell = await mount(t, { beforeStart: ({ kernel }) => {
    kernel.archivedRooms = [
      { id: "room-old", alias: "Old spike", project_id: null, archived_at_ms: Date.now() - 2 * day },
      { id: "room-bash", alias: "Bug bash", project_id: "p1", archived_at_ms: Date.now() - 3 * 60 * 1000 },
    ]
  } })
  await act(async () => { shell.kernel.setStatus(ready) })
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='archived']")
  await settle()
  return shell
}

test("Settings > Archived Rooms lists the kernel's archived Rooms from its feed: name, then machine, project and when", async t => {
  const shell = await openArchive(t)
  assert.equal(shell.doc.querySelector("[data-settings-section='archived']")?.textContent, "Archived Rooms")
  assert.deepEqual(rows(shell), ["Old spike | studio · No project · archived 2d ago", "Bug bash | studio · Main · archived 3m ago"])
  assert.equal(shell.doc.querySelector("[data-archived-room='room-old'] button")?.getAttribute("data-ui-action"), "room.restore", "Restore is the catalogue's room.restore")
})

test("Restore asks the kernel to restore that Room; the row leaves at once and the kernel's next list keeps it out", async t => {
  const shell = await openArchive(t)
  await shell.click("[data-archived-room='room-old'] button")
  assert.deepEqual(shell.kernel.requests.filter(request => "RestoreSession" in request), [{ RestoreSession: { session_id: "room-old" } }])
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Bug bash"])
})

test("A Room archived while the section is open joins the list when the kernel pushes it; a refused Restore keeps the row and says why", async t => {
  const shell = await openArchive(t)
  await act(async () => { shell.kernel.archivedRooms = [...shell.kernel.archivedRooms, { id: "room-new", alias: "Release notes", project_id: null, archived_at_ms: Date.now() }]; await shell.kernel.pushResources() })
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash", "Release notes"], "rows already shown keep their place; the new one follows")
  shell.kernel.restoreRefusal = "The Room's Project is archived; restore the Project."
  await shell.click("[data-archived-room='room-bash'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash", "Release notes"], "a refused Room comes back")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Bug bash; it stays archived\. The Room's Project is archived; restore the Project\./)
})

test("See archive is the expanded panel's last line: it opens Settings at Archived Rooms and closes an unpinned panel; compact has none", async t => {
  const shell = await mount(t, { storage: memoryStorage() })
  await act(async () => { shell.kernel.setStatus(ready) })
  await settle()
  await shell.click("[data-dock-start]")
  assert.ok(shell.doc.querySelector("[data-agents-panel] [data-action='see-archive']") === null, "compact has no See archive")
  await shell.click("[data-agents-panel] [data-action='panel-width']")
  const sections = [...shell.doc.querySelectorAll<HTMLElement>("[data-agents-panel] .agents-section")]
  assert.equal(sections.at(-1)?.dataset.section, "archive", "the last line of the list")
  assert.equal(shell.doc.querySelector("[data-action='see-archive']")?.getAttribute("data-ui-action"), "settings.open")
  await shell.click("[data-agents-panel] [data-action='see-archive']")
  assert.ok(shell.doc.querySelector("[data-agents-panel]") === null, "an unpinned panel closes")
  assert.equal(shell.doc.querySelector("[data-settings-section='archived']")?.getAttribute("aria-current"), "true")
})

test("row 1600: reopening Settings > Archived Rooms renders cached archived rooms immediately before the machine pushes again", async t => {
  const shell = await openArchive(t)
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash"])

  // Close Settings, hold future resource watches silent, and reopen Settings > Archived Rooms.
  await shell.click(".window-frame:not([hidden]) [data-action='close-window']")
  shell.kernel.watchResources = async () => []
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='archived']")

  assert.deepEqual(
    rows(shell).map(row => row.split(" | ")[0]),
    ["Old spike", "Bug bash"],
    "remembered archived rooms render on frame 1 from DataStore without waiting for a fresh feed push",
  )
})
