// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { JSDOM } from "jsdom"
import { PaneStrip } from "./pane-strip.js"
import { useRoomStrip } from "./use-room-strip.js"
import { standInId, useStandIns, type Spawn } from "./use-stand-ins.js"

const nothing = () => {}

function Strip({ spawns, listed, selected }: { readonly spawns: readonly Spawn[]; readonly listed: readonly string[]; readonly selected: string }) {
  const { became, waiting } = useStandIns(spawns, listed, true)
  const shown = listed.filter(id => !waiting.has(id))
  const pending = spawns.filter(row => !row.failed && !(row.agentId && shown.includes(row.agentId))).map(row => standInId(row.seq))
  const agents = [...shown, ...pending]
  const strip = useRoomStrip({ storage: null, principal: null, kernelId: "k", roomId: "r", agents, standIns: became, ready: true, selected: pending.at(-1) ?? selected, select: nothing })
  return <PaneStrip strip={strip} agents={agents} ready renderPane={id => <article key={id}>{id}</article>} label="Agents" overviewAgents={new Map()} />
}

async function drawn(t: { after(run: () => Promise<void>): void }, width: number) {
  const dom = new JSDOM('<!doctype html><div id="app"></div>')
  Object.assign(globalThis, { window: dom.window, document: dom.window.document, IS_REACT_ACT_ENVIRONMENT: true })
  Object.defineProperty(dom.window.HTMLElement.prototype, "offsetWidth", { configurable: true, get: () => width })
  Object.defineProperty(dom.window.HTMLElement.prototype, "clientHeight", { configurable: true, get: () => 700 })
  const root = createRoot(dom.window.document.getElementById("app")!)
  t.after(async () => { await act(async () => root.unmount()); dom.window.close() })
  const panes = () => [...dom.window.document.querySelectorAll<HTMLElement>("[data-strip-pane]")]
  return {
    show: (spawns: readonly Spawn[], listed: readonly string[], selected: string) => act(async () => root.render(<Strip spawns={spawns} listed={listed} selected={selected} />)),
    pane: (id: string) => panes().find(pane => pane.dataset.stripPane === id),
    names: () => panes().map(pane => pane.dataset.stripPane),
  }
}

test("a new agent the Room lists before the machine answers waits behind its stand-in, and then takes its very place", async t => {
  const strip = await drawn(t, 886)
  await strip.show([], ["a1"], "a1")
  await strip.show([{ seq: 1, failed: false }], ["a1"], "a1")
  const box = strip.pane(standInId(1))!, place = box.style.cssText, beside = strip.pane("a1")!.style.cssText
  await strip.show([{ seq: 1, failed: false }], ["a1", "a2"], "a1")
  assert.deepEqual(strip.names(), ["a1", standInId(1)], "never both")
  assert.equal(strip.pane("a1")!.style.cssText, beside)
  await strip.show([{ seq: 1, failed: false, agentId: "a2" }], ["a1", "a2"], "a2")
  assert.deepEqual(strip.names(), ["a1", "a2"])
  assert.ok(strip.pane("a2") === box, "the pane is not drawn anew")
  assert.equal(box.style.cssText, place, "and does not move")
  await strip.show([], ["a1", "a2"], "a2")
  assert.ok(strip.pane("a2") === box, "nor when the stand-in is forgotten")
  assert.equal(strip.pane("a1")!.style.cssText, beside)
})

test("an agent created beside the first of several keeps the column its stand-in had", async t => {
  const strip = await drawn(t, 2000)
  await strip.show([], ["a1", "a2", "a3"], "a1")
  await strip.show([{ seq: 4, failed: false }], ["a1", "a2", "a3"], "a1")
  const lefts = () => ["a1", "a2", "a3"].map(id => strip.pane(id)!.style.transform)
  const place = strip.pane(standInId(4))!.style.transform, others = lefts()
  await strip.show([{ seq: 4, failed: false, agentId: "a4" }], ["a1", "a2", "a3", "a4"], "a4")
  assert.equal(strip.pane("a4")!.style.transform, place)
  assert.deepEqual(lefts(), others)
})

test("someone else's new agent shows as soon as our own is answered, also when ours was refused", async t => {
  const strip = await drawn(t, 2000)
  await strip.show([], ["a1"], "a1")
  await strip.show([{ seq: 1, failed: false }], ["a1", "b1"], "a1")
  assert.deepEqual(strip.names(), ["a1", standInId(1)])
  await strip.show([{ seq: 1, failed: false, agentId: "a2" }], ["a1", "b1"], "a1")
  assert.deepEqual(strip.names(), ["a1", "b1", standInId(1)])
  await strip.show([{ seq: 2, failed: true }], ["a1", "b1"], "a1")
  assert.deepEqual(strip.names(), ["a1", "b1"])
})
