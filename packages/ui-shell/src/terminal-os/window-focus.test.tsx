// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"

import { mount } from "./shell-test-support.js"

test("the keyboard is never left on nothing when a window opens, goes away or closes", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  const at = () => shell.doc.activeElement?.closest("[data-window-id]")?.getAttribute("data-window-feature") ?? shell.doc.activeElement?.className ?? null
  const press = async (selector: string) => {
    const control = shell.doc.querySelector<HTMLElement>(selector)
    assert.ok(control, `nothing matches ${selector}`)
    control.focus()
    await shell.click(selector)
  }
  await press("[data-desktop-builtin='machines']")
  assert.equal(at(), "machines", "a window opened from the Desktop has the keyboard")
  await press("[data-dock-item='files']")
  await press("[data-window-feature='files'] [data-action='close-window']")
  assert.equal(at(), "machines", "the window in front takes over from the closed one")
  await press("[data-window-feature='machines'] [data-action='minimize-window']")
  assert.equal(at(), "desktop", "with no window left it is on the Desktop")
  await press("[data-dock-item='files']")
  const gone = shell.doc.createElement("button")
  gone.addEventListener("click", () => gone.remove())
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(gone)
  gone.focus()
  await act(async () => { gone.click(); await new Promise(done => setTimeout(done, 200)) })
  assert.equal(at(), "files", "a control that goes with its own press leaves the keyboard in its window")
})

test("a window opened from the dock takes the keyboard from it", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  for (const feature of ["files", "settings", "files"]) {
    const tile = shell.doc.querySelector<HTMLElement>(`[data-dock-item='${feature}']`)
    assert.ok(tile !== null)
    tile.focus()
    await shell.click(`[data-dock-item='${feature}']`)
    assert.equal(shell.doc.activeElement?.closest("[data-window-id]")?.getAttribute("data-window-feature") ?? null, feature)
  }
})

test("a button that is off while it works has the keyboard again afterwards, and a press beside it does not bring it back", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  await shell.click("[data-dock-item='files']")
  const save = shell.doc.createElement("button")
  save.addEventListener("click", () => { save.blur(); save.disabled = true; setTimeout(() => { save.disabled = false }, 20) })
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(save)
  save.focus()
  await act(async () => { save.click(); await new Promise(done => setTimeout(done, 200)) })
  assert.ok(shell.doc.activeElement === save)
  save.blur()
  await act(async () => { shell.doc.querySelector<HTMLElement>(".desktop")!.click(); await new Promise(done => setTimeout(done, 450)) })
  assert.ok(shell.doc.activeElement !== save)
})

test("a button that is off for longer has the keyboard again when it is back, unless the person went on", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  await shell.click("[data-dock-item='files']")
  const body = shell.doc.querySelector("[data-window-feature='files'] .window-body")!, save = shell.doc.createElement("button"), other = shell.doc.createElement("input")
  save.addEventListener("click", () => { save.blur(); save.disabled = true; setTimeout(() => { save.disabled = false }, 250) })
  body.append(save, other)
  save.focus()
  await act(async () => { save.click(); await new Promise(done => setTimeout(done, 180)) })
  assert.equal(shell.doc.activeElement?.closest(".window-frame")?.getAttribute("data-window-feature"), "files", "the window has the keyboard while the button is off")
  await act(async () => { await new Promise(done => setTimeout(done, 300)) })
  assert.ok(shell.doc.activeElement === save, `the keyboard is on ${shell.doc.activeElement?.className}`)
  await act(async () => { save.click(); await new Promise(done => setTimeout(done, 180)); other.focus(); await new Promise(done => setTimeout(done, 300)) })
  assert.ok(shell.doc.activeElement === other, "the person had gone on")
})

test("a button inside an App whose tab was moved into another window has the keyboard again afterwards", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  await shell.click("[data-dock-item='files']")
  // An App carries the id of its tab, and the window has its own.
  const app = shell.doc.createElement("section"), connect = shell.doc.createElement("button")
  app.dataset.windowId = "tab-of-the-app"; app.tabIndex = -1; app.append(connect)
  connect.addEventListener("click", () => { connect.blur(); connect.disabled = true; setTimeout(() => { connect.disabled = false }, 20) })
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(app)
  connect.focus()
  await act(async () => { connect.click(); await new Promise(done => setTimeout(done, 200)) })
  assert.ok(shell.doc.activeElement === connect, `the keyboard is on ${shell.doc.activeElement?.className}`)
})

test("a finger on the dock or on a tab puts the keyboard nowhere, so the window takes it", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  const tap = async (selector: string) => {
    (shell.doc.activeElement as HTMLElement | null)?.blur()
    await shell.click(selector)
    await act(async () => { await new Promise(done => setTimeout(done, 200)) })
  }
  const inFront = () => shell.doc.activeElement?.closest("[data-window-id]")?.getAttribute("data-window-feature") ?? null
  shell.doc.querySelector<HTMLElement>(".desktop")!.focus()
  await tap("[data-dock-item='files']"); assert.equal(inFront(), "files")
  await tap("[data-dock-item='settings']"); assert.equal(inFront(), "settings")
  await tap("[data-dock-item='files']"); assert.equal(inFront(), "files")
  await tap("[data-window-feature='files'] .window-body"); assert.equal(inFront(), "files")
  // A menu that is closed but still in the page is not in the way.
  const closed = shell.doc.createElement("div"); closed.setAttribute("role", "menu"); closed.hidden = true
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(closed)
  await tap("[data-window-feature='files'] .window-body"); assert.equal(inFront(), "files")
  // A folder's row makes way for what is in the folder.
  const row = shell.doc.createElement("button"); row.dataset.folder = ""; row.addEventListener("click", () => row.remove())
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(row)
  await tap("[data-folder]"); assert.equal(inFront(), "files")
})

test("a pressed row that goes away inside an open menu leaves the keyboard in that menu", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  const menu = shell.doc.createElement("div"); menu.setAttribute("role", "menu"); menu.innerHTML = "<button type='button' data-row>Provider</button><button type='button'>Model</button>"
  shell.doc.querySelector(".shell")!.append(menu)
  const row = menu.querySelector("button")!
  row.addEventListener("click", () => row.remove()); row.focus()
  await shell.click("[data-row]")
  await act(async () => { await new Promise(done => setTimeout(done, 200)) })
  assert.ok(shell.doc.activeElement === menu)
})

test("a field that puts the keyboard down by itself does not get it back, with a key or with a finger", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  await shell.click("[data-dock-item='files']")
  const field = shell.doc.createElement("input"); field.dataset.field = ""
  field.addEventListener("keydown", event => { if (event.key === "Escape") field.blur() })
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(field)
  const later = (run: () => void) => act(async () => { run(); await new Promise(done => setTimeout(done, 450)) })
  field.focus()
  await later(() => field.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Escape", bubbles: true })))
  assert.ok(shell.doc.activeElement !== field, "Escape put the keyboard down")
  field.focus()
  // A swipe is neither a click nor a key: only the tap before it is a press.
  await later(() => { field.click(); field.blur() })
  assert.ok(shell.doc.activeElement !== field, "a swipe put the keyboard down")
})

for (const [name, work] of [
  ["is switched off while it works", (opener: HTMLButtonElement) => { opener.blur(); opener.disabled = true; setTimeout(() => { opener.disabled = false }, 20) }],
  ["goes away", (opener: HTMLButtonElement) => { opener.remove() }],
] as const) test(`a control that ${name} and opens another window does not bring its own window forward again`, async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  for (const feature of ["files", "settings", "files"]) await shell.click(`[data-dock-item='${feature}']`)
  // A place inside the window behind that can take the keyboard, as a list or a transcript can. The other window comes forward without a press of its own.
  const list = shell.doc.createElement("div"), opener = shell.doc.createElement("button")
  list.tabIndex = -1; list.append(opener)
  opener.addEventListener("click", () => { work(opener); shell.doc.querySelector("[data-window-feature='settings']")!.dispatchEvent(new shell.doc.defaultView!.MouseEvent("pointerdown", { bubbles: true })) })
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(list)
  opener.focus()
  await act(async () => { opener.click(); await new Promise(done => setTimeout(done, 450)) })
  assert.equal(shell.doc.querySelector("[data-window-id][data-focused='true']")?.getAttribute("data-window-feature"), "settings")
  assert.equal(shell.doc.activeElement?.closest("[data-window-id]")?.getAttribute("data-window-feature"), "settings")
})

test("on a phone a window that comes back has the keyboard in the field the person was in", async t => {
  const shell = await mount(t, { compact: true })
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  const tap = async (selector: string) => {
    (shell.doc.activeElement as HTMLElement | null)?.blur()
    await shell.click(selector)
    await act(async () => { await new Promise(done => setTimeout(done, 450)) })
  }
  await tap("[data-dock-item='files']")
  const field = shell.doc.createElement("input")
  shell.doc.querySelector("[data-window-feature='files'] .window-body")!.append(field)
  await act(async () => { field.focus() })
  await tap("[data-dock-item='settings']")
  assert.ok(shell.doc.activeElement !== field)
  await tap("[data-dock-item='files']")
  assert.ok(shell.doc.activeElement === field, `the keyboard is on ${shell.doc.activeElement?.className}`)
  // A tap beside every control leaves the field, so it does not come back with the window.
  const body = shell.doc.querySelector<HTMLElement>("[data-window-feature='files']")!
  await act(async () => { body.dispatchEvent(new shell.doc.defaultView!.MouseEvent("mousedown", { bubbles: true })); body.focus() })
  await tap("[data-dock-item='settings']")
  await tap("[data-dock-item='files']")
  assert.ok(shell.doc.activeElement !== field, "the field was left before")
})

test("a click or keydown on a non-element target never throws in useWindowFocus", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  const errors: unknown[] = []
  const onError = (event: ErrorEvent) => { errors.push(event.error); event.preventDefault() }
  shell.doc.defaultView!.addEventListener("error", onError)
  t.after(() => shell.doc.defaultView?.removeEventListener("error", onError))
  const textNode = shell.doc.createTextNode("plain")
  shell.doc.body.append(textNode)
  await act(async () => {
    textNode.dispatchEvent(new shell.doc.defaultView!.MouseEvent("click", { bubbles: true }))
    shell.doc.dispatchEvent(new shell.doc.defaultView!.KeyboardEvent("keydown", { key: "Enter", bubbles: true }))
  })
  assert.deepEqual(errors, [])
})

test("row 2263: closing New Room after Create never pulls focus back to the previous Room behind it", async t => {
  const shell = await mount(t)
  await act(async () => { shell.kernel.setStatus({ state: "ready", protocol: 572 }) })
  await shell.openRoom()
  const input = () => shell.doc.querySelector<HTMLTextAreaElement>("[data-prompt-input]")!
  await act(async () => {
    input().value = "Room A stays here"
    input().dispatchEvent(new shell.doc.defaultView!.Event("input", { bubbles: true }))
  })
  const roomFrame = shell.doc.querySelector<HTMLElement>(".window-frame[data-focused='true']")!
  assert.ok(roomFrame, "Room A window is focused")
  await act(async () => { roomFrame.focus() })
  shell.kernel.createGate = new Promise<void>(() => {})
  await shell.press({ key: "c", code: "KeyC", ctrlKey: true, metaKey: true })
  await shell.click("[data-new-room] button[type='submit']")
  assert.equal(roomFrame.dataset.focused, "false", "creating Room takes focus from Room A")
  assert.equal(input().value, "", "the new creating Room starts with its own empty draft")
})
