// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { DataStore, KernelId, Navigator } from "@chariox/terminal-domain"

import { readyWorkflowWorkbench } from "../use-room-desk-views.js"
import { usePreparedWindowData } from "./prepare-window-data.js"
import { accountRegistryFor } from "./program-windows.js"

test("a pointer on the tile of the Vault or Files asks the machine once, before the press; other tiles ask nothing", async t => {
  const asked: string[] = []
  let refuse = false
  const read = async (feature: "vault" | "files", _navigator: Navigator, _data: DataStore, kernel: KernelId) => { asked.push(`${feature} ${kernel}`); if (refuse) throw Error("no answer") }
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
  const read = async (feature: "vault" | "files", _navigator: Navigator, _data: DataStore, kernel: KernelId) => { asked.push(`${feature} ${kernel}`) }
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
  assert.deepEqual(asked, ["vault k-1", "files k-1"])
  host.querySelector("button")!.dispatchEvent(new window.Event("pointerdown", { bubbles: true })); await idle()
  assert.equal(asked.length, 2, "an answer this fresh is not asked for again")
})

test("a desktop reads only the Vault ahead: its Files window opens as it did", async t => {
  const asked: string[] = []
  const read = async (feature: "vault" | "files") => { asked.push(feature) }
  const navigator = {} as Navigator, data = {} as DataStore
  function Shell() { usePreparedWindowData(navigator, data, "k-1" as KernelId, false, read); return <button type="button" data-dock-item="files">files</button> }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove() })
  await act(async () => root.render(<Shell/>))
  host.querySelector("button")!.dispatchEvent(new window.Event("pointerdown", { bubbles: true })); await new Promise(done => setTimeout(done, 300))
  assert.deepEqual(asked, ["vault"])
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
