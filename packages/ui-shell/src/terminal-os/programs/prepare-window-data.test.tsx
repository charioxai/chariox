// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { DataStore, KernelId, Navigator } from "@chariox/terminal-domain"
import { createDataStore, createStore } from "@chariox/terminal-domain"
import { filesFolderResource, filesHomeResource, type FilesRegistryApi } from "@chariox/terminal-domain/files"
import { DataProvider } from "../data/data-context.js"

import { readyWorkflowWorkbench } from "../use-room-desk-views.js"
import { FilesBrowser } from "./files/files-browser.js"
import { restoreFilesState } from "./files/files-state.js"
import { usePreparedWindowData } from "./prepare-window-data.js"
import { accountRegistryFor } from "./program-windows.js"

test("a pointer on the tile of the Vault or Files asks the machine once, before the press; other tiles ask nothing", async t => {
  const asked: string[] = []
  let refuse = false
  const read = async (feature: "vault" | "files" | "contacts", _navigator: Navigator, _data: DataStore, kernel: KernelId) => { asked.push(`${feature} ${kernel}`); if (refuse) throw Error("no answer") }
  const navigator = {} as Navigator, data = {} as DataStore
  function Shell({ kernel }: { readonly kernel: string | null }) {
    usePreparedWindowData(navigator, data, kernel as KernelId | null, true, read)
    return <div>{["vault", "files", "terminal"].map(name => <button key={name} type="button" data-dock-item={name}><span>{name}</span></button>)}</div>
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const over = async (name: string, type = "pointerover") => { host.querySelector(`[data-dock-item=${name}] span`)!.dispatchEvent(new window.Event(type, { bubbles: true })); await new Promise(done => setTimeout(done, 0)) }
  await act(async () => root.render(<Shell kernel={null}/>))
  await over("vault")
  assert.deepEqual(asked, [], "no machine, nothing to ask")
  await act(async () => root.render(<Shell kernel="k-1"/>))
  await over("terminal"); await over("vault"); await over("vault", "pointerdown"); await over("files", "pointerdown")
  assert.deepEqual(asked, ["vault k-1", "files k-1"])
  await act(async () => root.render(<Shell kernel="k-2"/>))
  refuse = true; await over("vault")
  refuse = false; await over("vault"); await over("vault")
  assert.deepEqual(asked.slice(2), ["vault k-2", "vault k-2"], "a machine that did not answer is asked again")
})

test("each machine is asked once while the browser is idle, so a quick tap finds the answer there", async t => {
  const asked: string[] = []
  const read = async (feature: "vault" | "files" | "contacts", _navigator: Navigator, _data: DataStore, kernel: KernelId) => { asked.push(`${feature} ${kernel}`) }
  const navigator = {} as Navigator, data = {} as DataStore
  function Shell({ kernel }: { readonly kernel: string | null }) {
    usePreparedWindowData(navigator, data, kernel as KernelId | null, true, read)
    return <button type="button" data-dock-item="vault">vault</button>
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  const idle = () => new Promise(done => setTimeout(done, 300))
  await act(async () => root.render(<Shell kernel={null}/>)); await idle()
  assert.deepEqual(asked, [], "no machine, nothing to ask")
  await act(async () => root.render(<Shell kernel="k-1"/>)); await idle()
  assert.deepEqual(asked, ["vault k-1", "files k-1", "contacts k-1"])
  host.querySelector("button")!.dispatchEvent(new window.Event("pointerdown", { bubbles: true })); await idle()
  assert.equal(asked.length, 3, "an answer this fresh is not asked for again")
})

test("a desktop reads Vault, Files and Contacts ahead so each opens whole in one frame", async t => {
  const asked: string[] = []
  const read = async (feature: "vault" | "files" | "contacts") => { asked.push(feature) }
  const navigator = {} as Navigator, data = {} as DataStore
  function Shell() { usePreparedWindowData(navigator, data, "k-1" as KernelId, false, read); return <button type="button" data-dock-item="files">files</button> }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Shell/>))
  host.querySelector("button")!.dispatchEvent(new window.Event("pointerdown", { bubbles: true })); await new Promise(done => setTimeout(done, 300))
  assert.deepEqual(asked.sort(), ["contacts", "files", "vault"])
})

test("FilesBrowser renders prepared Miller columns synchronously on first paint without an empty glass frame", async t => {
  const prevObserver = window.ResizeObserver
  const prevMatchMedia = window.matchMedia
  window.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} } as unknown as typeof ResizeObserver
  window.matchMedia = (() => ({ matches: false, addEventListener() {}, removeEventListener() {} })) as unknown as typeof window.matchMedia
  const kernelId = "k-files" as KernelId
  const data = createDataStore({ principal: "user-1", persistence: null })
  data.put(filesHomeResource, kernelId, undefined, { path: "/tmp/home" })
  const listing = (path: string, name: string) => ({
    path,
    revision: "1",
    entries: [{ name, path: `${path === "/" ? "" : path}/${name}`, kind: "directory" as const, size: 0, modifiedMs: 1, mode: 0o755, revision: "1" }],
  })
  data.put(filesFolderResource, kernelId, { path: "/" }, listing("/", "tmp"))
  data.put(filesFolderResource, kernelId, { path: "/tmp" }, listing("/tmp", "home"))
  data.put(filesFolderResource, kernelId, { path: "/tmp/home" }, listing("/tmp/home", "docs"))

  const files = {
    kernelId,
    home: async () => "/tmp/home",
    list: async (path: string) => listing(path, "x"),
    watchFolder: () => () => {},
    cached: () => null,
    refreshTransfers: async () => [],
    refreshFolderSyncs: async () => [],
  }
  const registry = {
    forKernel: () => files,
    clipboard: { get: () => null, subscribe: () => () => {} },
  } as unknown as FilesRegistryApi
  const device = createStore<readonly never[]>([])
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.ResizeObserver = prevObserver
    window.matchMedia = prevMatchMedia
  })
  // No-op dispatch proves FilesBrowser paints prepared Miller columns directly on Frame 1 from rememberedHome without waiting for useEffect dispatch("start").
  await act(async () => {
    root.render(
      <DataProvider store={data}>
        <FilesBrowser
          registry={registry}
          kernel={{ id: kernelId, name: "Box" }}
          picker={null}
          names={() => "Box"}
          state={restoreFilesState(null)}
          dispatch={() => {}}
          device={device}
          start={null}
          request={null}
          ownWindow
        />
      </DataProvider>,
    )
  })
  const html = host.innerHTML
  assert.ok(!html.includes("loading-mark"), "first render with prepared data must not paint a LoadingMark placeholder")
  assert.ok(html.includes("docs"), "first render must already paint the prepared home directory entries")
  assert.ok(html.includes("tmp") && html.includes("home"), "first render must already paint the prepared path bar and ancestor columns")
})

test("the pointer near a Room's Workflows button fetches the Workflow view's code before the press", async t => {
  const navigator = {} as Navigator, data = {} as DataStore, read = async () => {}
  function Room() {
    usePreparedWindowData(navigator, data, "k-1" as KernelId, false, read)
    return <div>{["agents", "workflows"].map(name => <button key={name} type="button" data-room-panel={name}><span>{name}</span></button>)}</div>
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Room/>))
  const over = (name: string) => host.querySelector(`[data-room-panel=${name}] span`)!.dispatchEvent(new window.Event("pointerover", { bubbles: true }))
  over("agents"); await new Promise(done => setTimeout(done, 50))
  assert.ok(readyWorkflowWorkbench() === null, "another view fetches nothing")
  over("workflows")
  for (let turn = 0; turn < 200 && readyWorkflowWorkbench() === null; turn++) await new Promise(done => setTimeout(done, 25))
  assert.ok(readyWorkflowWorkbench() !== null)
})

test("an open Vault has its entries before the first press, a locked one is asked for none", async t => {
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  function Shell({ navigator }: { readonly navigator: Navigator }) { usePreparedWindowData(navigator, {} as DataStore, "k-1" as KernelId, false); return null }
  for (const unlocked of [true, false]) {
    const asked: string[] = []
    const navigator = {
      kernels: { get: () => ({ byId: { "k-1": { link: { state: "ready", protocol: 9_999 } } } }), subscribe: () => () => {} },
      watchKernelResource: () => () => {},
      requestKernel: async (_kernel: KernelId, request: Record<string, unknown>) => {
        const name = Object.keys(request)[0]!; asked.push(name)
        if (name === "GetCredentialVaultStatus") return { CredentialVaultStatus: { status: { unlocked }, unlock: { default: { kind: "once" }, durations: [{ kind: "once" }] } } }
        if (name === "ListCredentials") return { CredentialsListed: { credentials: [] } }
        throw Error("no answer")
      },
    } as unknown as Navigator
    await act(async () => root.render(<Shell key={String(unlocked)} navigator={navigator}/>))
    const status = () => accountRegistryFor(navigator).vaultForKernel("k-1" as KernelId).state.get().locked
    for (let turn = 0; turn < 200 && status() === null; turn++) await new Promise(done => setTimeout(done, 25))
    await new Promise(done => setTimeout(done, 50))
    assert.equal(status(), !unlocked)
    assert.equal(accountRegistryFor(navigator).entriesForKernel("k-1" as KernelId).state.get().received, unlocked)
    assert.equal(asked.includes("ListCredentials"), unlocked)
  }
})
