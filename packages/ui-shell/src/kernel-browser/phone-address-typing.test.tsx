// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { addressTypingWaits, typeAfterAddress } from "./address-typing.js"
import { PhoneBrowserPages } from "./phone-browser-pages.js"

test("row 1698: on a phone, Enter in the address line gives the focus to the Browser window, and a letter typed there next waits", async t => {
  const dom = new JSDOM("<!doctype html><section data-room-browser tabindex='-1'></section>", { pretendToBeVisual: true, url: "http://localhost/" })
  const names = ["window", "document", "Node", "HTMLElement", "MutationObserver"] as const, scope = globalThis as unknown as Record<string, unknown>
  const before = names.map(name => scope[name]), acting = scope.IS_REACT_ACT_ENVIRONMENT
  for (const name of names) scope[name] = name === "window" ? dom.window : (dom.window as unknown as Record<string, unknown>)[name]
  scope.IS_REACT_ACT_ENVIRONMENT = true
  const browser = dom.window.document.querySelector("section")!, root = createRoot(browser)
  let end = () => {}
  t.after(async () => { end(); await act(async () => root.unmount()); names.forEach((name, index) => { scope[name] = before[index] }); scope.IS_REACT_ACT_ENVIRONMENT = acting; dom.window.close() })
  const controller = { current: null, tabs: [], closing: new Set<string>(), busy: false, agentIn: () => null } as unknown as Parameters<typeof PhoneBrowserPages>[0]["controller"]
  const noop = () => {}, address = { current: null as HTMLInputElement | null }, submitted: string[] = []
  await act(async () => root.render(<PhoneBrowserPages addressRef={address} url="bank.example" editing loading={false} headerAvailable controller={controller} historyAvailable={false} session={null} label={() => ""}
    onUrlChange={noop} onUrlFocus={noop} onUrlBlur={noop} onHistory={noop} onReload={noop} onNewTab={noop} onSelectTab={noop} onCloseTab={noop}
    onSubmit={(value, shown) => { submitted.push(value); if (shown) end = typeAfterAddress(shown, new Promise(noop)) }} />))
  const press = (on: Element, key: string) => act(async () => { on.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })) })
  await act(async () => address.current!.focus())
  await press(address.current!, "Enter")
  assert.deepEqual(submitted, ["bank.example"]); assert.equal(dom.window.document.activeElement, browser)
  await press(browser, "a"); assert.equal(addressTypingWaits(browser), true)
})
