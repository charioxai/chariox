// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { createDataStore, createStore, noKernels, type KernelId, type KernelsState, type MachinesState, type Navigator, type OutlineKernel, type VaultEntry } from "@chariox/terminal-domain"
import { mount } from "./shell-test-support.js"
import { DataProvider } from "./data/data-context.js"
import { MachinesWindow } from "./machines/machines-window.js"
import { VaultSecretTable } from "./programs/vault-secret-table.js"

const settle = () => act(async () => { await new Promise(resolve => setTimeout(resolve, 40)) })

function withDom(): { readonly doc: Document; readonly close: () => void } {
  const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "https://example.test/" })
  const prev = { window: globalThis.window, document: globalThis.document, HTMLElement: globalThis.HTMLElement, Node: globalThis.Node, Element: globalThis.Element }
  Object.assign(globalThis, {
    IS_REACT_ACT_ENVIRONMENT: true,
    window: dom.window,
    document: dom.window.document,
    HTMLElement: dom.window.HTMLElement,
    Node: dom.window.Node,
    Element: dom.window.Element,
  })
  return {
    doc: dom.window.document,
    close: () => {
      dom.window.close()
      Object.assign(globalThis, prev)
    },
  }
}

test("Row 1107 Gap 1: Settings Suspense fallback renders LoadingMark instead of plain Loading text", async t => {
  const pending = new Promise<never>(() => {})
  function SuspendingSection(): null {
    throw pending
  }
  const shell = await mount(t, {
    extensions: {
      settings: {
        sections: [{ id: "ext-slow", label: "Slow section", icon: "bolt", order: 10, render: () => <SuspendingSection /> }],
      },
    },
  })
  try {
    await shell.click("[data-dock-item='settings']")
    await settle()
    await shell.click("[data-settings-section='ext-slow']")
    await settle()
    const surface = shell.doc.querySelector(".settings-view")
    assert.ok(surface !== null, "Settings workspace surface renders")
    assert.ok(surface.querySelector("[data-loading-mark]") !== null, "Settings Suspense fallback renders shared LoadingMark")
    assert.doesNotMatch(surface.textContent ?? "", /Loading…/, "Settings Suspense fallback does not render plain Loading text")
  } finally {
    await shell.dispose()
  }
})

test("Row 1107 Gap 3b: Machines renewing status sits in the tab bar so MachineTree never shifts", async () => {
  const { doc, close } = withDom()
  const machines = createStore<MachinesState>({
    phase: "known",
    from: "k1" as KernelId,
    at: 1,
    directory: null,
    listed: {},
    offline: [],
    directories: {},
    protocols: new Map(),
    names: {},
    renamedFrom: {},
    transitionedFrom: {},
    kernelTransitionedFrom: new Map(),
    kernelNames: new Map(),
    inventoried: new Set(),
    carried: {},
    carriedOffline: [],
    renewing: false,
  })
  const kernels = createStore<KernelsState>(noKernels)
  const navigator = {
    machines,
    kernels,
    watchResource: () => () => {},
    readResource: () => ({ phase: "known", value: null, renewing: false, error: null }),
    removeOfflineMachine: async () => ({ changed: true }),
    forgetKernels: async () => ({ changed: true }),
    watchKernelRemovals: () => () => {},
  } as unknown as Navigator
  const host = doc.createElement("div")
  doc.body.append(host)
  const data = createDataStore({ principal: "person-1", persistence: null })
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(<DataProvider store={data}><MachinesWindow navigator={navigator} outline={[] as OutlineKernel[]} notify={() => {}} /></DataProvider>)
    })
    assert.ok(host.querySelector("[data-machines-renewing]") === null, "renewing notice is absent when not renewing")

    await act(async () => {
      machines.update(state => ({ ...state, renewing: true }))
    })
    const renewing = host.querySelector("[data-machines-renewing]")
    assert.ok(renewing !== null, "renewing status is rendered when machines.renewing is true")
    assert.ok(host.querySelector(".machines-tabs [data-machines-renewing]") !== null, "renewing status is placed in the fixed .machines-tabs bar")
    assert.ok(host.querySelector(".inventory-table-scroll [data-machines-renewing]") === null, "renewing status is not inserted above MachineTree inside .inventory-table-scroll")
  } finally {
    await act(async () => { root.unmount() })
    await data.flush()
    close()
  }
})

test("Row 1107 Gap 4a: Vault Last used column omits dead no-op sort button while populated columns stay sortable", async () => {
  const { doc, close } = withDom()
  const entries: VaultEntry[] = [
    { id: "e1", name: "Alpha", kind: "Password", usage: "example.com", hosts: ["example.com"], createdAt: 1000, updatedAt: 1000, creator: "owner", provider: null, roomId: null, ownerCreated: true, vaultKey: "e1" } as unknown as VaultEntry,
  ]
  const kernel = { id: "k1" as KernelId, name: "home", projects: [] } as unknown as OutlineKernel
  const host = doc.createElement("div")
  doc.body.append(host)
  const root = createRoot(host)
  try {
    await act(async () => {
      root.render(<VaultSecretTable entries={entries} kernel={kernel} expanded={null} choose={() => {}} detail={() => null} close={() => {}} />)
    })
    const headers = [...host.querySelectorAll("table[data-vault-table] thead th")]
    assert.deepEqual(headers.map(th => th.textContent), ["Name", "Kind", "Use", "Created by", "Created", "Last used", "Actions"])
    for (let i = 0; i < 5; i += 1) {
      assert.ok(headers[i]!.querySelector("button") !== null, `column ${headers[i]!.textContent} keeps sort button`)
    }
    const lastUsedHeader = headers[5]!
    assert.ok(lastUsedHeader.querySelector("button") === null, "Last used column has no dead no-op sort button")
    assert.equal(lastUsedHeader.getAttribute("aria-sort"), null, "Last used column does not advertise aria-sort")
  } finally {
    await act(async () => { root.unmount() })
    close()
  }
})
