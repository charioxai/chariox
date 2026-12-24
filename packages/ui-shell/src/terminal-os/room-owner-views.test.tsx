// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { test } from "node:test"
import { act } from "react"
import type { KernelId } from "@chariox/terminal-domain"
import { loadingPatience } from "./loading-patience.js"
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
  // Cloud lists the machine of someone who shared a Room as `shared`; a person's own machine never is.
  const shell = await mount(t, { roomBrowser, entries: [{ kernelId: "k1" as KernelId, displayName: "studio", issuer: "cloud", presence: "online", shared: true }], beforeStart: ({ kernel }) => {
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

test("row 1723: while the owner's machine has not answered, the menu keeps the places of the owner's views and says they are loading", async t => {
  let answer = () => {}
  const shell = await mount(t, { roomBrowser, beforeStart: ({ kernel }) => {
    kernel.stateGate = new Promise<void>(resolve => { answer = resolve })
  } })
  await openRoom(shell)
  await shell.click("[data-action='open-room-view']")
  const rows = () => [...shell.doc.querySelectorAll<HTMLButtonElement>("[data-open-room-view]")]
  const shown = () => rows().map(row => `${row.dataset.openRoomView}${row.disabled ? " disabled" : ""}${row.querySelector("small") ? ` ${row.querySelector("small")!.textContent}` : ""}`)
  const names = rows().map(row => row.dataset.openRoomView)
  assert.deepEqual(shown(), ["browser disabled Loading…", "terminal disabled Loading…", "files disabled Loading…", "vault", "history", "extensions disabled Loading…", "notifications", "slices"])
  await act(async () => { answer(); await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.deepEqual(shown(), names, "every entry stays in its place and can be pressed")
})

test("row 1723: after 8 seconds an entry of a machine that still does not answer shows its name only", async t => {
  const before = loadingPatience.ms
  loadingPatience.ms = 30
  t.after(() => { loadingPatience.ms = before })
  const shell = await mount(t, { roomBrowser, beforeStart: ({ kernel }) => { kernel.stateGate = new Promise<void>(() => {}) } })
  await openRoom(shell)
  await shell.click("[data-action='open-room-view']")
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 60)) })
  const browser = shell.doc.querySelector<HTMLButtonElement>("[data-open-room-view='browser']")
  assert.equal(browser?.textContent, "Browser")
  assert.equal(browser?.disabled, true)
})

test("row 1723: the machine's Apps have their places in the menu before the Room answers", async t => {
  let answer = () => {}
  const shell = await mount(t, { roomBrowser, beforeStart: ({ kernel }) => {
    kernel.stateGate = new Promise<void>(resolve => { answer = resolve })
    const original = kernel.send.bind(kernel)
    kernel.send = async <T,>(request: Parameters<typeof original>[0]): Promise<T> => {
      if (!("ListAppInstallations" in request)) return original<T>(request)
      const app = (installation_id: string, display_name: string, more = {}) => ({ installation_id, app_id: `com.example.${installation_id}`, display_name, generation: "1", active_release: { version: "1.0.0" }, ...more })
      // The Room's own list comes with its answer; the machine's list, which the Desktop shows, is there before.
      const { session_id } = (request as { readonly ListAppInstallations: { readonly session_id?: string | null } }).ListAppInstallations
      if (session_id) { await kernel.stateGate; return { AppInstallationsListed: { installations: [app("notes", "Notes")], next_cursor: null } } as T }
      return { AppInstallationsListed: { installations: [app("notes", "Notes"), app("draft", "Draft", { channel: "dev", dev_room_id: "another-room" })], next_cursor: null } } as T
    }
  } })
  await openRoom(shell)
  await shell.click("[data-action='open-room-view']")
  const apps = () => [...shell.doc.querySelectorAll<HTMLButtonElement>("[data-open-room-app]")].map(row => `${row.textContent}${row.disabled ? " disabled" : ""}`)
  assert.deepEqual(apps(), ["Notes disabled"], "an App in development in another Room is not expected here")
  await act(async () => { answer(); await new Promise(resolve => setTimeout(resolve, 50)) })
  assert.deepEqual(apps(), ["Notes"])
})
