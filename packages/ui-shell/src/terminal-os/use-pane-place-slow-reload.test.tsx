// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2821: after a full reload on a slow line the reader comes back to where they were, and the pane is never hidden for long.
import "./test-dom.js"
import assert from "node:assert/strict"
import test, { type TestContext } from "node:test"
import { act, useRef } from "react"
import { createRoot } from "react-dom/client"
import { readPanePlace, savePanePlace, type PaneAddress } from "@chariox/terminal-os-model"
import type { ClientStorage, KernelId } from "@chariox/terminal-domain"
import { PanePlaceContext, usePanePlace, type PaneHistory } from "./use-pane-place.js"

const address: PaneAddress = { kernelId: "k1" as KernelId, roomId: "r1", agentId: "a1" }
const saved = { turnId: "t1", offset: 30 }

/** One pane whose reader was in turn t1 before the reload. `show` draws it with these turns and this state of its history. */
async function reloadedPane(t: TestContext) {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000 })
  const view = document.defaultView as Window & typeof globalThis
  const prevRaf = view.requestAnimationFrame, prevCancel = view.cancelAnimationFrame
  view.requestAnimationFrame = fn => view.setTimeout(() => fn(Date.now()), 16) as unknown as number
  view.cancelAnimationFrame = id => view.clearTimeout(id)
  const store = new Map<string, string>()
  const storage: ClientStorage = {
    read(key) { const raw = store.get(key.name); return raw === undefined ? undefined : key.parse(raw) },
    write(key, value) { store.set(key.name, key.serialize(value)); return { saved: true } },
  }
  savePanePlace(storage, "p1", address, saved)
  const seen = { hidden: false, placed: 0, pages: 0, move: () => {} }
  function Probe({ turns, history }: { readonly turns: readonly string[]; readonly history: PaneHistory }) {
    const area = useRef<HTMLDivElement>(null), moved = useRef<(() => void) | null>(null)
    const result: unknown = usePanePlace(area, () => { seen.placed += 1; return true }, moved, address, true, turns.join(), history, () => { seen.pages += 1 }, () => true)
    seen.hidden = typeof result === "boolean" ? result : (result as { readonly hidden: boolean }).hidden
    seen.move = () => moved.current?.()
    return <div ref={area}>{turns.map(id => <div key={id} data-turn-id={id} />)}</div>
  }
  const host = document.createElement("div")
  document.body.appendChild(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    view.requestAnimationFrame = prevRaf
    view.cancelAnimationFrame = prevCancel
  })
  const show = (turns: readonly string[], history: PaneHistory) => act(async () => root.render(<PanePlaceContext.Provider value={{ storage, principal: "p1" }}><Probe turns={turns} history={history} /></PanePlaceContext.Provider>))
  const wait = (ms: number) => act(async () => { t.mock.timers.tick(ms) })
  return { seen, show, wait, kept: () => readPanePlace(storage, "p1", address) }
}

test("row 2821: a Room that takes longer than 2.5 s to load still returns its reader to their place", async t => {
  const pane = await reloadedPane(t)
  await pane.show([], "loading")
  assert.equal(pane.seen.hidden, true)
  await pane.wait(2_500)
  assert.equal(pane.seen.hidden, false, "the pane is not hidden for longer while the Room loads")
  await pane.wait(6_000)
  await pane.show(["t1", "t2"], "whole")
  assert.equal(pane.seen.placed, 1, "the place is restored as soon as its turn is there")
  assert.equal(pane.seen.hidden, false)
})

test("row 2821: slow earlier pages still lead to the place, and the pane shows meanwhile", async t => {
  const pane = await reloadedPane(t)
  await pane.show(["t9"], "older")
  assert.equal(pane.seen.pages, 1)
  await pane.show(["t9"], "paging")
  await pane.wait(2_500)
  assert.equal(pane.seen.hidden, false, "the pane is hidden for 2.5 s at most")
  await pane.show(["t5", "t9"], "older")
  assert.equal(pane.seen.pages, 2, "the search goes on after the pane shows")
  await pane.show(["t5", "t9"], "paging")
  await pane.wait(2_000)
  await pane.show(["t1", "t5", "t9"], "older")
  assert.equal(pane.seen.placed, 1)
})

test("row 2821: a person who moves the pane while it loads is not taken back later", async t => {
  const pane = await reloadedPane(t)
  await pane.show(["t9"], "loading")
  await pane.wait(3_000)
  await act(async () => pane.seen.move())
  await pane.show(["t1", "t9"], "whole")
  assert.equal(pane.seen.placed, 0)
  assert.equal(pane.seen.pages, 0)
})

test("row 2821: a search that finds nothing ends, and the saved place stays as it was", async t => {
  const pane = await reloadedPane(t)
  await pane.show(["t9"], "older")
  await pane.show(["t9"], "paging")
  await pane.wait(60_000)
  await pane.show(["t1", "t9"], "older")
  assert.equal(pane.seen.placed, 0, "a place found much later does not pull the reader away from the end")
  assert.deepEqual(pane.kept(), saved)
})
