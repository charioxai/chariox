// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// At phone width the Variant list opens as a sheet with Back, like the five lists beside it. It was a small box over the menu.
import assert from "node:assert/strict"
import test from "node:test"
import { JSDOM } from "jsdom"
import { act } from "react"
import { createRoot } from "react-dom/client"

test("the Variant list is a sheet at phone width, with and without choices", async t => {
  const dom = new JSDOM('<!doctype html><div class="shell"><div class="provider-menu agent-options-menu"><button id="variant"></button></div></div><div id="root"></div>', { pretendToBeVisual: true })
  dom.window.matchMedia = ((query: string) => ({ matches: true, media: query, addEventListener() {}, removeEventListener() {} })) as never
  const names = ["window", "document", "Node", "HTMLElement", "Element", "MutationObserver", "IS_REACT_ACT_ENVIRONMENT"] as const
  const scope = globalThis as unknown as Record<string, unknown>, before = names.map(name => scope[name])
  for (const name of names) scope[name] = name === "IS_REACT_ACT_ENVIRONMENT" ? true : name === "window" ? dom.window : (dom.window as unknown as Record<string, unknown>)[name]
  const { VariantChooser } = await import("./variant-chooser.js")
  const root = createRoot(dom.window.document.getElementById("root")!)
  t.after(async () => { await act(async () => root.unmount()); names.forEach((name, index) => { scope[name] = before[index] }); dom.window.close() })
  for (const variants of [[], [{ value: "high", label: "High" }]]) {
    await act(async () => root.render(<VariantChooser key={variants.length} anchor={dom.window.document.getElementById("variant")!} launch={{} as never} provider="" accountProfile="" model="" variants={variants} selectedVariant="" selectedServiceTier={null as never} supportsServiceTier={false} onClose={() => {}} onChooseVariant={() => {}} onChooseServiceTier={() => {}} />))
    assert.ok(dom.window.document.querySelector(".variant-chooser-menu")?.hasAttribute("data-phone-sheet"), `${variants.length} choices`)
  }
})
