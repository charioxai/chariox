// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The menu a list lies in carries the mark that takes its own blur away, exactly as long as a list is there.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"

test("a menu is marked while a list lies in it, also when one list follows another", async t => {
  const dom = new JSDOM(`<!doctype html><div class="shell"><div class="provider-menu agent-options-menu"><button id="provider"></button><button id="mode"></button></div><button id="prompt"></button><div id="root"></div></div>`, { url: "http://localhost/" })
  const names = ["window", "document", "Node", "HTMLElement", "Element", "MutationObserver", "IS_REACT_ACT_ENVIRONMENT"] as const
  const scope = globalThis as unknown as Record<string, unknown>, before = names.map(name => scope[name])
  for (const name of names) scope[name] = name === "IS_REACT_ACT_ENVIRONMENT" ? true : name === "window" ? dom.window : (dom.window as unknown as Record<string, unknown>)[name]
  const { OptionChooser } = await import("./option-chooser.js")
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => { await act(async () => root.unmount()); names.forEach((name, index) => { scope[name] = before[index] }); dom.window.close() })
  const menu = dom.window.document.querySelector(".agent-options-menu")!
  const list = (id: string) => <OptionChooser key={id} anchor={dom.window.document.getElementById(id)!} label={id} choices={[{ value: "a", label: "A" }]} selected="a" onClose={() => {}} onChoose={() => {}} />
  const show = (...ids: string[]) => act(async () => root.render(<>{ids.map(list)}</>))
  const state = () => [menu.querySelectorAll(":scope > .agent-option-submenu").length, menu.hasAttribute("data-has-list")]
  assert.deepEqual(state(), [0, false])
  await show("provider"); assert.deepEqual(state(), [1, true])
  await show("mode"); assert.deepEqual(state(), [1, true])
  await show("provider", "mode"); assert.deepEqual(state(), [2, true])
  await show("mode"); assert.deepEqual(state(), [1, true])
  await show(); assert.deepEqual(state(), [0, false])
  await show("prompt"); assert.deepEqual(state(), [0, false], "a list on the shell marks nothing")
})
