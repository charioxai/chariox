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

test("Settings > Archived Rooms shows a plain empty state when nothing is archived and clears it once a Room is archived", async t => {
  const shell = await mount(t, { beforeStart: ({ kernel }) => { kernel.archivedRooms = [] } })
  await act(async () => { shell.kernel.setStatus(ready) })
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='archived']")
  await settle()
  const empty = shell.doc.querySelector("[data-archived-rooms-empty]")
  assert.ok(empty, "Archived Rooms must show an empty-state message instead of a blank page")
  assert.equal(empty.textContent?.trim(), "No archived Rooms yet.")
  await act(async () => {
    shell.kernel.archivedRooms = [{ id: "room-one", alias: "Design notes", project_id: null, archived_at_ms: Date.now() }]
    await shell.kernel.pushResources()
  })
  await settle()
  assert.equal(shell.doc.querySelector("[data-archived-rooms-empty]"), null, "empty-state message clears once an archived Room arrives")
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Design notes"])
})

test("row 2587: Settings > Archived Rooms shows an empty-state message when there are no archived Rooms and after restoring the last one", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus(ready) })
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='archived']")
  await settle()

  const empty = shell.doc.querySelector("[data-archived-rooms] [data-archived-rooms-empty]")
  assert.ok(empty, "empty Archived Rooms pane must render an empty-state message")
  assert.equal(empty.textContent, "No archived Rooms yet.")
  assert.equal(shell.doc.querySelectorAll("[data-archived-room]").length, 0)

  // When a Room is archived, the empty state disappears and the Room row renders.
  await act(async () => {
    shell.kernel.archivedRooms = [{ id: "room-only", alias: "Temp room", project_id: null, archived_at_ms: Date.now() }]
    await shell.kernel.pushResources()
  })
  await settle()
  assert.equal(shell.doc.querySelector("[data-archived-rooms-empty]"), null, "empty state hides when archived Rooms exist")
  assert.equal(shell.doc.querySelectorAll("[data-archived-room]").length, 1)

  // Restoring the last archived Room brings the empty-state message back immediately.
  await shell.click("[data-archived-room='room-only'] button")
  await settle()
  assert.equal(shell.doc.querySelectorAll("[data-archived-room]").length, 0)
  assert.equal(shell.doc.querySelector("[data-archived-rooms-empty]")?.textContent, "No archived Rooms yet.")
})

test("row 2587: Settings > Archived Rooms does not spin forever when no machine is connected", async t => {
  const shell = await mount(t)
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='archived']")
  await settle()

  assert.equal(shell.doc.querySelector("[data-archived-rooms] [data-loading-mark]"), null)
  assert.equal(shell.doc.querySelector("[data-archived-rooms] [data-archived-rooms-empty]")?.textContent, "No archived Rooms yet.")
})

test("warm-cache slice 1 (Archived Rooms): warm reopen paints frame 1, holds reorder on pointerdown, drops already-gone room without error, stays readable offline, and clears on sign-out/lock", async t => {
  const shell = await openArchive(t)
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash"])

  // 1. Warm reopen: close Settings and reopen Archived Rooms -> cached rows present on frame 1 without LoadingMark!
  await shell.click("[data-action='close-window']")
  await shell.click("[data-dock-item='settings']")
  await shell.click("[data-settings-section='archived']")
  assert.equal(shell.doc.querySelector("[data-archived-rooms] [data-loading-mark]"), null, "warm reopen never flashes loading mark")
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash"], "warm reopen paints cached archived Rooms on frame 1")

  // 2. Condition 3: quiet refresh does not shift rows while pointer is down; applies on pointerup!
  const inv = shell.doc.querySelector<HTMLElement>("[data-archived-rooms] .settings-kernel-inventory")!
  await act(async () => { inv.dispatchEvent(new window.Event("pointerdown", { bubbles: true })) })
  await act(async () => {
    shell.kernel.archivedRooms = [
      ...shell.kernel.archivedRooms,
      { id: "room-new", alias: "Release notes", project_id: null, archived_at_ms: Date.now() },
    ]
    await shell.kernel.pushResources()
  })
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash"], "list stays frozen while finger is down")
  await act(async () => { inv.dispatchEvent(new window.Event("pointerup", { bubbles: true })) })
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash", "Release notes"], "queued update applies smoothly after pointer lifts")

  // 3. Condition 2: Restore on an already-restored/missing room evicts it quietly without an error notice!
  shell.kernel.restoreRefusal = "Session not found"
  await shell.click("[data-archived-room='room-old'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Bug bash", "Release notes"], "already-gone room removed cleanly")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Couldn’t restore Old spike/, "no error notice in the person's face for an already-gone room")
  shell.kernel.restoreRefusal = null

  // 4. Condition 4: offline keeps known list readable with explicit stale indicator!
  await act(async () => { shell.kernel.setStatus({ state: "reconnecting", reason: "offline", networkOffline: true }) })
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Bug bash", "Release notes"], "known archived Rooms stay readable while offline")
  assert.ok(shell.doc.querySelector("[data-archived-rooms-stale='true']"), "offline shows explicit stale note instead of pretending to be fresh")

  // 5. Condition 1: sign-out/purge clears cached archived Rooms synchronously!
  await act(async () => { await shell.navigator.data!.purge() })
  assert.deepEqual(rows(shell), [], "sign-out/purge clears cached archived Rooms synchronously")
})
