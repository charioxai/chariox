// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { initialShellState, openWindow, type ShellState, type WindowTab } from "@chariox/terminal-os-model"
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"

import { DeskOverview } from "./desk-overview.js"
import { WindowAppIcons, WindowIcon, windowAppIcons } from "./window-icon.js"

const todo = { kernelId: "k1", installationId: "i1", icon: "data:image/svg+xml,todo" }
const icons = windowAppIcons([todo, { kernelId: "k1", installationId: "i2", icon: null }] as unknown as Parameters<typeof windowAppIcons>[0])
const app = (kernel: string, installationId: string) => ({ id: "t", kind: "app-view", title: "Todo", kernel, installationId }) as unknown as WindowTab
const drawn = (tab: WindowTab) => renderToStaticMarkup(<WindowAppIcons.Provider value={icons}><WindowIcon tab={tab} /></WindowAppIcons.Provider>)

test("an App's window shows the App's own icon; an App without one, or the same App elsewhere, keeps the glyph", () => {
  assert.match(drawn(app("k1", "i1")), /^<img class="icon window-app-icon" src="data:image\/svg\+xml,todo" alt=""/)
  assert.match(drawn(app("k1", "i2")), /^<svg class="icon icon-extensions"/)
  assert.match(drawn(app("k2", "i1")), /^<svg class="icon icon-extensions"/)
  assert.match(drawn({ id: "t", kind: "room", title: "Room" } as unknown as WindowTab), /^<svg class="icon icon-room"/)
})

test("the window overview draws an App's window with the App's own icon", async t => {
  const dom = new JSDOM('<!doctype html><main class="terminal-os"><div class="shell"><div id="app"></div></div></main>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const state: ShellState = openWindow(initialShellState(), app("k1", "i1"))
  await act(async () => root.render(<WindowAppIcons.Provider value={icons}><DeskOverview state={state} onSwitch={() => {}} onAdd={() => {}} onRemove={() => {}} onClose={() => {}} /></WindowAppIcons.Provider>))
  const header = [...dom.window.document.querySelectorAll("header")].find(node => node.textContent === "Todo")
  assert.equal(header?.firstElementChild?.getAttribute("src"), todo.icon)
})
