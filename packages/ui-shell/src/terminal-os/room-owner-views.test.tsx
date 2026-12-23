// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { act } from "react"
import { mount } from "./shell-test-support.js"

type Shell = Awaited<ReturnType<typeof mount>>
const ownerViews = ["browser", "terminal", "files", "extensions"]
const roomBrowser = {} as NonNullable<NonNullable<Parameters<typeof mount>[1]>["roomBrowser"]>

async function openRoom(shell: Shell) {
  await act(async () => shell.kernel.setStatus({ state: "ready", protocol: 1051 }))
  await shell.openRoom()
}
async function offeredViews({ doc, click }: Shell): Promise<string[]> {
  await click("[data-action='open-room-view']")
  const views = [...doc.querySelectorAll("[data-open-room-view]")].map(item => item.getAttribute("data-open-room-view") ?? "")
  await click("[data-action='open-room-view']")
  return views
}
const ownerOnly = (views: readonly string[]) => ownerViews.filter(view => views.includes(view))

test("row 1508: the Room's owner is offered Browser, Terminal, Files and Extensions without a Cloud sign-in", async t => {
  const shell = await mount(t, { roomBrowser })
  await openRoom(shell)
  assert.deepEqual(ownerOnly(await offeredViews(shell)), ownerViews)
})

test("row 1508: a guest is never offered the owner's views, before or after the Room answers", async t => {
  let answer = () => {}
  const shell = await mount(t, { roomBrowser, beforeStart: ({ kernel }) => {
    kernel.viewerOwnsRoom = false
    kernel.stateGate = new Promise<void>(resolve => { answer = resolve })
  } })
  const seen = new Set<string>()
  const observer = new shell.doc.defaultView!.MutationObserver(() => {
    for (const item of shell.doc.querySelectorAll("[data-open-room-view]")) seen.add(item.getAttribute("data-open-room-view") ?? "")
  })
  observer.observe(shell.doc.body, { childList: true, subtree: true })
  await openRoom(shell)
  assert.deepEqual(ownerOnly(await offeredViews(shell)), [], "while the Room is loading")
  await act(async () => { answer(); await new Promise(resolve => setTimeout(resolve, 50)) })
  const views = await offeredViews(shell)
  observer.disconnect()
  assert.ok(views.includes("history"), "the guest still has the Room's shared views")
  assert.deepEqual(ownerOnly([...seen]), [])
})
