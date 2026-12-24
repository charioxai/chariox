// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId } from "@chariox/terminal-domain"

import { DataProvider } from "../../data/data-context.js"
import { FilesBrowser } from "./files-browser.js"
import { initialFilesState } from "./files-state.js"
import { phoneFilesStyles } from "./files-styles.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("row 1747 phone Files folder menu rows align folder icon vertically with label via nav-row-primary", async (t) => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: query.includes("max-width: 700px"),
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  t.after(() => { window.matchMedia = prevMatchMedia })

  const host = document.createElement("div")
  host.className = "terminal-os"
  host.innerHTML = `<div class="shell"><div class="mount"></div></div>`
  document.body.appendChild(host)
  const mount = host.querySelector<HTMLElement>(".mount")!
  const root = createRoot(mount)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const kernelId = "kernel-1" as KernelId
  const folder = "/home/demo/projects"
  const emptyList: readonly never[] = []
  const device = {
    get: () => emptyList,
    update: () => {},
    subscribe: () => () => {},
  }
  const filesClient = {
    kernelId,
    cached: () => null,
    home: async () => ({ path: folder }),
    list: async () => ({ path: folder, entries: [], revision: 1 }),
    refresh: async () => ({ path: folder, entries: [], revision: 1 }),
    stat: async () => null,
    listFolderSyncs: async () => [],
    refreshFolderSyncs: async () => [],
    refreshTransfers: async () => [],
    watchFolder: () => () => {},
    subscribe: () => () => {},
  }
  const registry = {
    clipboard: { get: () => null, update: () => {}, subscribe: () => () => {} },
    forKernel: () => filesClient,
    subscribe: () => () => {},
  }
  const state = {
    ...initialFilesState,
    machines: {
      [kernelId]: {
        folder,
        treeRoot: folder,
        expanded: [] as readonly string[],
        selection: [] as readonly string[],
        chosenRow: null,
        pendingSelection: null,
        anchor: null,
        active: null,
        line: null,
        tabs: [] as readonly string[],
      },
    },
  }
  const store = createDataStore({ principal: "p1", persistence: null })

  await act(async () => {
    root.render(
      <DataProvider store={store}>
        <FilesBrowser
          registry={registry as never}
          kernel={{ id: kernelId, name: "Machine" }}
          picker={null}
          names={() => "Machine"}
          state={state}
          dispatch={() => {}}
          device={device as never}
          start={folder}
          request={null}
        />
      </DataProvider>,
    )
  })

  const trigger = mount.querySelector<HTMLButtonElement>('[data-phone-service-menu][aria-label="Files navigation"]')
  assert.ok(trigger, "phone Files navigation trigger must render")
  await act(async () => { trigger.click() })

  const nav = host.querySelector<HTMLElement>('.phone-files-navigation nav[aria-label="Folders"]')
  assert.ok(nav, "phone Files folder menu nav must open")
  const rows = [...nav.querySelectorAll<HTMLButtonElement>("button")]
  assert.ok(rows.length >= 2, "folder path chain must render multiple folder rows")
  for (const row of rows) {
    assert.equal(row.classList.contains("nav-row"), true, "folder row must keep nav-row")
    assert.equal(row.classList.contains("nav-row-primary"), true, "folder row must use nav-row-primary so icon and label center vertically")
    assert.ok(row.querySelector("svg.icon-folder"), "folder row must render the folder icon")
    const span = row.querySelector(":scope > span")
    assert.ok(span && span.textContent && span.textContent.length > 0, "folder row must wrap label text in a flex child span")
  }

  assert.match(phoneFilesStyles, /\.phone-files-navigation\s+nav\[aria-label="Folders"\]\s+\.nav-row-primary\s*\{\s*min-height:\s*var\(--touch-target\);/)
})
