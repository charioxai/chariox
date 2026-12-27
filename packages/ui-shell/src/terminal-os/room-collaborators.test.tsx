// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { Navigator } from "@chariox/terminal-domain"
import { ActionNoticeProvider } from "./data/data-context.js"
import { RoomCollaborators } from "./room-collaborators.js"
import { id } from "./shell-test-support.js"

const stubNavigator = {} as unknown as Navigator

async function renderCollaborators(t: TestContext, names: readonly string[] | null, canInvite = false) {
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(
    <ActionNoticeProvider notify={() => {}}>
      <RoomCollaborators navigator={stubNavigator} kernelId={id("k1")} roomId="r1" title="Design" names={names} canInvite={canInvite} inviteAvailable={canInvite} />
    </ActionNoticeProvider>,
  ))
  return host
}

test("Room > Collaborators shows a plain message when loading or empty and clears it once collaborators exist", async t => {
  const loadingHost = await renderCollaborators(t, null, false)
  const loading = loadingHost.querySelector("[data-collaborators-loading]")
  assert.ok(loading, "loading state must not be blank")
  assert.equal(loading.textContent?.trim(), "Loading collaborators…")

  const emptyHost = await renderCollaborators(t, [], false)
  const empty = emptyHost.querySelector("[data-collaborators-empty]")
  assert.ok(empty, "empty Collaborators panel must explain that there are no collaborators yet")
  assert.equal(empty.textContent?.trim(), "No collaborators yet.")

  const filledHost = await renderCollaborators(t, ["Ada", "Ben"], true)
  assert.equal(filledHost.querySelector("[data-collaborators-empty]"), null)
  assert.equal(filledHost.querySelector("[data-collaborators-loading]"), null)
  assert.deepEqual([...filledHost.querySelectorAll(".status-row span:last-child")].map(el => el.textContent), ["Ada", "Ben"])
})
