// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { navigatorOutline, type OutlineKernel } from "@chariox/terminal-domain"
import { DataProvider } from "./data/data-context.js"
import { StoreWindow } from "./programs/store-window.js"
import { mount } from "./shell-test-support.js"

test("the Store offers Your Apps after Feeds only while it has a page", async t => {
  const { navigator, data, doc, kernel } = await mount(t)
  const host = doc.createElement("div")
  doc.body.append(host)
  const root = createRoot(host)
  const kernels = navigatorOutline(navigator.kernels.get(), navigator.rooms.get(), navigator.agents.get())
  const tabs = () => [...host.querySelectorAll("[data-store-section]")].map(tab => tab.textContent)
  const render = async (ready: boolean) => {
    const page = { renderYourApps: ({ machine, query }: { machine: OutlineKernel; query: string }) =>
      ready ? <p data-own-page={machine.id}>Drafts {query}</p> : null }
    await act(async () => root.render(<DataProvider store={data}>
      <StoreWindow navigator={navigator} kernels={kernels} initialKernelId={kernel.kernelId}
        compact openApp={() => {}} {...page} />
    </DataProvider>))
  }
  try {
    await render(false)
    assert.deepEqual(tabs(), ["Apps", "Feeds"])
    await render(true)
    assert.deepEqual(tabs(), ["Apps", "Feeds", "Your Apps"])
    assert.equal(host.querySelector("[data-own-page]"), null)
    await act(async () => host.querySelector<HTMLButtonElement>('[data-store-section="your-apps"]')!.click())
    assert.equal(host.querySelector("[data-own-page]")?.getAttribute("data-own-page"), kernel.kernelId)
    assert.equal(host.querySelector("[data-store-grid]"), null)
    await render(false)
    assert.deepEqual(tabs(), ["Apps", "Feeds"])
    assert.equal(host.querySelector("[data-own-page]"), null)
    assert.equal(host.querySelector('[data-store-section][aria-selected="true"]')?.textContent, "Apps")
  } finally {
    await act(async () => root.unmount())
    host.remove()
  }
})
