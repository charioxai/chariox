// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act, useLayoutEffect, useReducer } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, type KernelId } from "@chariox/terminal-domain"
import { filesFolderResource, filesHomeResource } from "@chariox/terminal-domain/files"

import { DataProvider } from "../../data/data-context.js"
import { FilesBrowser } from "./files-browser.js"
import { filesReducer, initialFilesState } from "./files-state.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

function makeFixture() {
  const kernelId = "kernel-1" as KernelId
  const homePath = "/home/demo"
  const store = createDataStore({ principal: "p1", persistence: null })
  store.put(filesHomeResource, kernelId, undefined, { path: homePath })
  store.put(filesFolderResource, kernelId, { path: "/" }, {
    path: "/",
    entries: [{ path: "/home", name: "home", kind: "directory", size: 0, modifiedMs: null, revision: "1", mode: 0o755 }],
  })
  store.put(filesFolderResource, kernelId, { path: "/home" }, {
    path: "/home",
    entries: [{ path: homePath, name: "demo", kind: "directory", size: 0, modifiedMs: null, revision: "1", mode: 0o755 }],
  })
  store.put(filesFolderResource, kernelId, { path: homePath }, {
    path: homePath,
    entries: [{ path: `${homePath}/notes.txt`, name: "notes.txt", kind: "file", size: 12, modifiedMs: null, revision: "1", mode: 0o644 }],
  })
  const emptyList: readonly never[] = []
  const device = { get: () => emptyList, update: () => {}, subscribe: () => () => {} }
  const filesClient = {
    kernelId,
    cached: () => null,
    home: async () => homePath,
    list: async (path: string) => ({ path, entries: [], revision: "1" }),
    refresh: async (path: string) => ({ path, entries: [], revision: "1" }),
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
  return { kernelId, homePath, store, device, registry }
}

test("Row 1600: reopening Files with remembered home and folder listings renders columns on frame 1 without a LoadingMark flash", async t => {
  const prevMatchMedia = window.matchMedia
  window.matchMedia = ((query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as typeof window.matchMedia
  t.after(() => { window.matchMedia = prevMatchMedia })

  const { kernelId, homePath, store, device, registry } = makeFixture()
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  let sawLoadingMark = false
  const obs = new window.MutationObserver(() => {
    if (host.querySelector(".loading-mark, [data-loading-mark], [aria-label='Loading']")) sawLoadingMark = true
  })
  obs.observe(host, { subtree: true, childList: true })
  t.after(() => obs.disconnect())

  let firstCommitHadLoadingMark = false
  let firstCommitHadHomeColumn = false
  let firstCommitHadEntry = false

  function Harness() {
    const [state, dispatch] = useReducer(filesReducer, initialFilesState)
    useLayoutEffect(() => {
      firstCommitHadLoadingMark = Boolean(host.querySelector(".loading-mark, [data-loading-mark], [aria-label='Loading']"))
      firstCommitHadHomeColumn = Boolean(host.querySelector(`[data-files-column="${homePath}"]`))
      firstCommitHadEntry = Boolean(host.textContent?.includes("notes.txt"))
    }, [])
    return (
      <DataProvider store={store}>
        <FilesBrowser
          registry={registry as never}
          kernel={{ id: kernelId, name: "studio" }}
          picker={null}
          names={() => "studio"}
          state={state}
          dispatch={dispatch}
          device={device as never}
          start={null}
          request={null}
          ownWindow
        />
      </DataProvider>
    )
  }

  await act(async () => { root.render(<Harness />) })
  assert.equal(firstCommitHadLoadingMark, false, "frame 1 commit must not render LoadingMark when home and listings are already remembered")
  assert.equal(firstCommitHadHomeColumn, true, "frame 1 commit must render the remembered home column immediately")
  assert.equal(firstCommitHadEntry, true, "frame 1 commit must show remembered folder entries immediately")
  assert.equal(sawLoadingMark, false, "mounting Files with remembered home/listings must never flash LoadingMark")
  assert.ok(host.querySelector(`[data-files-column="${homePath}"]`), "home column stays mounted after start effect commits")
  assert.ok(host.textContent?.includes("notes.txt"), "home entry stays visible after mount")
})
