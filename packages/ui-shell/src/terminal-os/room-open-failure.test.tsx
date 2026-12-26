// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { paneStyles } from "./pane-styles.js"
import { roomOpenFailureText } from "./room-open-failure.js"
import { arrangement, mount } from "./shell-test-support.js"

const wait = (ms = 60) => act(async () => { await new Promise(resolve => setTimeout(resolve, ms)) })

test("row 2162 roomOpenFailureText keeps loading states quiet and maps known failures without inventing new wording", () => {
  assert.equal(roomOpenFailureText("loading", null), null)
  assert.equal(roomOpenFailureText("loading", "Connecting to the machine…"), null)
  assert.equal(roomOpenFailureText("offline", "Connecting to the machine…"), null)
  assert.equal(roomOpenFailureText("ready", null), null)
  assert.equal(roomOpenFailureText("archived", null), null)
  assert.equal(
    roomOpenFailureText("failed", "local transport `durable_state.fenced` failed: This machine can no longer save. (code=saving_stopped retryable=false)"),
    null,
    "saving_stopped stays on its own branch",
  )
  assert.equal(
    roomOpenFailureText("failed", "Release: session `r1` was not found (code=session_not_found retryable=false)"),
    "This Room is no longer available. Close it and reopen it from the Sidebar.",
  )
  assert.equal(
    roomOpenFailureText("failed", "relay transport `attach_session_view` failed with code `session_not_found` (retryable=false): session not found"),
    "This Room is no longer available. Close it and reopen it from the Sidebar.",
  )
  assert.equal(
    roomOpenFailureText("offline", "Chariox was restarted. Open it again to go on."),
    "Chariox was restarted. Open it again to go on.",
  )
  assert.equal(
    roomOpenFailureText("offline", "Machine access expired. Reconnect from the Navigator."),
    "Machine access expired. Reconnect from the Navigator.",
  )
  assert.equal(
    roomOpenFailureText("offline", "The machine's protocol 900 is older than 1023. Update the machine."),
    "This machine needs an update, so this Room cannot be opened. Update Chariox on this machine.",
  )
  assert.equal(
    roomOpenFailureText("offline", "This device is offline."),
    "This Room could not be opened because this device is offline; it will open when you are back online.",
  )
  assert.equal(
    roomOpenFailureText("offline", "The connection to the relay was lost."),
    "This Room could not be opened because this machine cannot be reached right now; it will open when the machine is back.",
  )
  assert.equal(
    roomOpenFailureText("failed", "local transport `attach_session_view` failed: You do not have access to this Room. (code=permission_denied retryable=false)"),
    "This Room could not be opened: You do not have access to this Room.",
  )
  assert.equal(
    roomOpenFailureText("failed", "The machine did not attach this Room. Retry opening it."),
    "The machine did not attach this Room. Retry opening it.",
  )
  assert.equal(
    roomOpenFailureText("failed", "kernel request timed out"),
    "This Room could not be opened; close it and reopen it from the Sidebar.",
  )
})

test("row 2162 an unreachable Room says why it could not be opened instead of grey placeholder lines, and clears when it opens", async t => {
  const shell = await mount(t, {
    shell: arrangement([]),
    beforeStart: ({ kernel }) => { kernel.attachRefusal = "relay target daemon is not connected" },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await wait()

  const line = shell.doc.querySelector("[data-room-open-error]")
  assert.ok(line, "the pane tells the person why the Room could not be opened")
  assert.equal(line.tagName, "P", "plain line, not a card or box")
  assert.equal(line.className, "pane-transcript-progress")
  assert.equal(line.getAttribute("role"), "alert")
  assert.equal(line.closest(".ap-error-final"), null, "no box in the way")
  assert.match(paneStyles, /\[data-room-open-error\]\s*\{[^}]*border-top:\s*0/, "no stray divider line above the plain open-failure sentence")
  assert.equal(line.textContent, "This Room could not be opened because this machine cannot be reached right now; it will open when the machine is back.")
  assert.equal(shell.doc.querySelector(".agent-pane .ap-skeleton"), null, "grey placeholder lines are gone")

  shell.kernel.attachRefusal = null
  await act(async () => {
    shell.kernel.setStatus({ state: "reconnecting", reason: "Reconnecting to the machine…" })
    shell.kernel.setStatus({ state: "ready", protocol: 1041 })
  })
  await wait(80)

  assert.equal(shell.doc.querySelector("[data-room-open-error]"), null, "goes away by itself when the Room opens")
})

test("row 2162 a missing Room reuses the existing unavailable wording without grey placeholder lines", async t => {
  const shell = await mount(t, {
    shell: arrangement([]),
    beforeStart: ({ kernel }) => { kernel.attachRefusal = "Release: session `r1` was not found (code=session_not_found retryable=false)" },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await wait()

  const line = shell.doc.querySelector("[data-room-open-error]")
  assert.equal(line?.textContent, "This Room is no longer available. Close it and reopen it from the Sidebar.")
  assert.equal(shell.doc.querySelector(".agent-pane .ap-skeleton"), null)
})

test("row 2162 a kernel refusal shows the kernel's own reason in one plain line", async t => {
  const shell = await mount(t, {
    shell: arrangement([]),
    beforeStart: ({ kernel }) => { kernel.attachRefusal = "local transport `attach_session_view` failed: You do not have access to this Room. (code=permission_denied retryable=false)" },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await shell.openRoom()
  await wait()

  const line = shell.doc.querySelector("[data-room-open-error]")
  assert.equal(line?.textContent, "This Room could not be opened: You do not have access to this Room.")
  assert.equal(shell.doc.querySelector(".agent-pane .ap-skeleton"), null)
})

test("row 2162 a Room opened on a machine that needs an update says so instead of loading for ever", async t => {
  const shell = await mount(t, {
    shell: arrangement([]),
    beforeStart: ({ kernel }) => { kernel.attachRefusal = "The machine's protocol 900 is older than 1023. Update the machine." },
  })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 1041 }) })
  await wait(40)
  await act(async () => { shell.kernel.setStatus({ state: "needs-update", protocol: 900 }) })
  await shell.openRoom()
  await wait()

  const line = shell.doc.querySelector("[data-room-open-error]")
  assert.equal(line?.textContent, "This machine needs an update, so this Room cannot be opened. Update Chariox on this machine.")
  assert.equal(shell.doc.querySelector(".agent-pane .ap-skeleton"), null)
})
