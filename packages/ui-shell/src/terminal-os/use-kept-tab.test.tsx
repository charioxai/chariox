// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { useKeptTab } from "./use-kept-tab.js"

test("a tab comes back after a reload, and a window that was closed starts on its first tab", async t => {
  const dom = new JSDOM("<!doctype html><div id=one></div><div id=two></div><div id=three></div>", { url: "https://machine.test/" })
  const names = ["window", "document", "IS_REACT_ACT_ENVIRONMENT"] as const
  const scope = globalThis as unknown as Record<string, unknown>, before = names.map(name => scope[name])
  scope.window = dom.window; scope.document = dom.window.document; scope.IS_REACT_ACT_ENVIRONMENT = true
  t.after(() => { names.forEach((name, index) => { scope[name] = before[index] }); dom.window.close() })
  function View() {
    const [tab, setTab] = useKeptTab("center", ["inbox", "sources"])
    return <button type="button" onClick={() => setTab("sources")}>{tab}</button>
  }
  const open = async (id: string) => {
    const host = dom.window.document.getElementById(id)!, root = createRoot(host)
    await act(async () => root.render(<View />))
    return { root, button: host.querySelector("button")! }
  }
  const first = await open("one")
  assert.equal(first.button.textContent, "inbox")
  await act(async () => first.button.click())
  // A reload does not unmount: the next page starts while the kept tab is there.
  const reloaded = await open("two")
  assert.equal(reloaded.button.textContent, "sources")
  await act(async () => { reloaded.root.unmount(); first.root.unmount() })
  const again = await open("three")
  assert.equal(again.button.textContent, "inbox")
  await act(async () => again.root.unmount())
})
