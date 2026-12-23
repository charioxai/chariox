// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import type { DataStore, KernelId, Navigator } from "@chariox/terminal-domain"

import { usePreparedWindowData } from "./prepare-window-data.js"

test("a pointer on the tile of the Vault or Files asks the machine once, before the press; other tiles ask nothing", async t => {
  const asked: string[] = []
  let refuse = false
  const read = async (feature: "vault" | "files", _navigator: Navigator, _data: DataStore, kernel: KernelId, phone: boolean) => { asked.push(`${feature} ${kernel} ${phone}`); if (refuse) throw Error("no answer") }
  const navigator = {} as Navigator, data = {} as DataStore
  function Shell({ kernel }: { readonly kernel: string | null }) {
    usePreparedWindowData(navigator, data, kernel as KernelId | null, false, read)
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
  assert.deepEqual(asked, ["vault k-1 false", "files k-1 false"])
  await act(async () => root.render(<Shell kernel="k-2"/>))
  refuse = true; await over("vault")
  refuse = false; await over("vault"); await over("vault")
  assert.deepEqual(asked.slice(2), ["vault k-2 false", "vault k-2 false"], "a machine that did not answer is asked again")
})

test("each machine is asked once while the browser is idle, so a quick tap finds the answer there", async t => {
  const asked: string[] = []
  const read = async (feature: "vault" | "files", _navigator: Navigator, _data: DataStore, kernel: KernelId, phone: boolean) => { asked.push(`${feature} ${kernel} ${phone}`) }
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
  assert.deepEqual(asked, ["vault k-1 true", "files k-1 true"])
  host.querySelector("button")!.dispatchEvent(new window.Event("pointerdown", { bubbles: true })); await idle()
  assert.equal(asked.length, 2, "an answer this fresh is not asked for again")
})
