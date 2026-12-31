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
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Bug bash; it stays archived\. Project Main is archived; restore Main to bring its Rooms back\./)
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /`p1`|room-bash/, "raw IDs are never echoed")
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

  // 3. Condition 2: Restore on an already-restored room confirms it is among living Rooms and drops it quietly without an error notice!
  shell.kernel.archivedRooms = shell.kernel.archivedRooms.filter(room => room.id !== "room-old")
  shell.kernel.listedSessions = [{ id: "room-old", status: "Parked" }]
  shell.kernel.restoreRefusal = "session `room-old` cannot perform `session.restore` while parked"
  await shell.click("[data-archived-room='room-old'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Bug bash", "Release notes"], "already-restored room removed cleanly")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Couldn’t restore Old spike/, "no error notice when the Room is already among living Rooms")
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

test("Archived Rooms Restore explains the reason in plain words and never drops a Room silently (already restored, Project archived meanwhile, deleted elsewhere, machine away)", async t => {
  const shell = await openArchive(t)
  await act(async () => {
    shell.kernel.archivedRooms = [
      ...shell.kernel.archivedRooms,
      { id: "room-still", alias: "Locked room", project_id: "p1", archived_at_ms: Date.now() },
      { id: "room-other", alias: "Other room", project_id: null, archived_at_ms: Date.now() },
    ]
    await shell.kernel.pushResources()
  })
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash", "Locked room", "Other room"])

  // 1. Already restored in another window: absent from archived list AND present among living Rooms -> drops quietly.
  shell.kernel.archivedRooms = shell.kernel.archivedRooms.filter(room => room.id !== "room-old")
  shell.kernel.listedSessions = [{ id: "room-old", status: "Parked" }]
  shell.kernel.restoreRefusal = "session `room-old` cannot perform `session.restore` while parked"
  await shell.click("[data-archived-room='room-old'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Bug bash", "Locked room", "Other room"], "already-restored room leaves the list cleanly")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /Couldn’t restore Old spike|cannot perform `session\.restore`/, "no error banner when the Room is genuinely among living Rooms")

  // 2. Deleted elsewhere: absent from archived list AND absent from living Rooms -> drops row and says it no longer exists.
  shell.kernel.archivedRooms = shell.kernel.archivedRooms.filter(room => room.id !== "room-bash")
  shell.kernel.restoreRefusal = "session `room-bash` was not found"
  await shell.click("[data-archived-room='room-bash'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Locked room", "Other room"], "deleted-elsewhere room leaves the list")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Bug bash; it no longer exists\./, "deleted-elsewhere room explains it no longer exists instead of vanishing silently")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /`room-bash`/, "raw room ID is never shown")

  // 3. Project archived meanwhile: kernel omits the Room from ListArchivedSessions AND refuses RestoreSession -> never vanishes silently; names Project Main and next step!
  shell.kernel.archivedRooms = shell.kernel.archivedRooms.filter(room => room.id !== "room-still")
  shell.kernel.restoreRefusal = "Room `room-still` belongs to archived Project `p1`; restore the Project to bring its Rooms back"
  await shell.click("[data-archived-room='room-still'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Other room"], "archived-project room leaves Archived Rooms list")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Locked room; it stays archived\. Project Main is archived; restore Main to bring its Rooms back\./, "Project archived meanwhile explains reason and names Project Main")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /`room-still`|`p1`/, "raw IDs are never shown")

  // 4. Plain kernel reason shown when Room stays archived (via plainFailureText, stripping transport wrappers and codes).
  shell.kernel.restoreRefusal = "local transport `session.restore` failed: You do not have permission to restore this Room. (code=ownership_denied retryable=false)"
  await shell.click("[data-archived-room='room-other'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Other room"], "refused room stays in the archived list")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Other room; it stays archived\. You do not have permission to restore this Room\./, "plain kernel refusal reason is shown")
  assert.doesNotMatch(shell.doc.body.textContent ?? "", /ownership_denied|local transport/, "transport wrapper and code words are stripped")

  // 5. Machine away / unreachable: row stays in the list and says the machine could not be reached.
  const origRequest = shell.navigator.requestKernel.bind(shell.navigator)
  const nav = shell.navigator as unknown as { requestKernel: (kernelId: unknown, req: Record<string, unknown>) => Promise<unknown> }
  nav.requestKernel = async (kernelId, req) => {
    if ("RestoreSession" in req || "ListArchivedSessions" in req) {
      throw new Error("Reconnecting to the machine…")
    }
    return origRequest(kernelId as never, req as never)
  }
  await shell.click("[data-archived-room='room-other'] button")
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Other room"], "room stays in the archived list when machine cannot be reached")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Other room; it stays archived\. studio could not be reached\. Try again once it reconnects\./, "machine-away refusal says the machine could not be reached")
  shell.kernel.restoreRefusal = null
})

test("Archived Rooms slow ListArchivedSessions after a refused restore never puts back a Room restored meanwhile (agy4 1008704)", async t => {
  const shell = await openArchive(t)
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike", "Bug bash"])

  let releaseStaleList: ((value: unknown) => void) | null = null
  const origRequest = shell.navigator.requestKernel.bind(shell.navigator)
  const nav = shell.navigator as unknown as { requestKernel: (kernelId: unknown, req: Record<string, unknown>) => Promise<unknown> }
  nav.requestKernel = (kernelId, req) => {
    if ("ListArchivedSessions" in req) {
      return new Promise(resolve => { releaseStaleList = resolve })
    }
    return origRequest(kernelId as never, req as never)
  }

  // 1. Restore room-old ("Old spike") -> refused -> slow ListArchivedSessions starts in flight.
  const staleSnapshot = [...shell.kernel.archivedRooms]
  shell.kernel.restoreRefusal = "Room `room-old` belongs to archived Project `p1`"
  await shell.click("[data-archived-room='room-old'] button")
  await settle()
  assert.ok(releaseStaleList !== null, "refused restore triggered ListArchivedSessions re-read")

  // 2. Meanwhile person restores room-bash ("Bug bash") -> succeeds -> live watch pushes only [room-old].
  shell.kernel.restoreRefusal = null
  await shell.click("[data-archived-room='room-bash'] button")
  await settle()
  assert.deepEqual(shell.kernel.archivedRooms.map(room => room.id), ["room-old"])

  // 3. Now room-old's stale ListArchivedSessions reply [room-old, room-bash] arrives.
  await act(async () => { releaseStaleList!({ ArchivedSessionsListed: { sessions: staleSnapshot } }) })
  await settle()
  assert.deepEqual(rows(shell).map(row => row.split(" | ")[0]), ["Old spike"], "already-restored Bug bash must NOT reappear from stale ListArchivedSessions reply")
  assert.match(shell.doc.body.textContent ?? "", /Couldn’t restore Old spike; it stays archived\./, "refused Old spike still shows plain-words notice")
})
