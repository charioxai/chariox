// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "../test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, startNavigator, type KernelId, type Navigator } from "@chariox/terminal-domain"
import { FakeKernel, id } from "../shell-test-support.js"
import { openSubAgentFeed } from "../data/sub-agent-feed.js"
import { warmContacts } from "../data/warm-contacts.js"
import { usePreparedWindowData } from "./prepare-window-data.js"

const features = ["vault", "files", "contacts"]
const nextTask = () => new Promise<void>(resolve => setImmediate(resolve))

async function prepare(t: test.TestContext, navigator: Navigator, kernel: KernelId) {
  const asked: string[] = []
  const data = createDataStore({ principal: "person", persistence: null })
  const read = async (feature: string) => {
    asked.push(feature)
    if (feature === "contacts") await warmContacts(navigator, data, kernel)
  }
  function Shell() {
    usePreparedWindowData(navigator, data, kernel, false, read)
    return <div>{features.map(name => <button key={name} data-dock-item={name}>{name}</button>)}</div>
  }
  const host = document.body.appendChild(document.createElement("div")), root = createRoot(host)
  const request = window.requestIdleCallback, cancel = window.cancelIdleCallback
  let idle!: () => void
  window.requestIdleCallback = run => { idle = () => run({ didTimeout: false, timeRemaining: () => 10 }); return 1 }
  window.cancelIdleCallback = () => {}
  t.after(async () => {
    await act(async () => root.unmount())
    host.remove()
    window.requestIdleCallback = request
    window.cancelIdleCallback = cancel
  })
  await act(async () => root.render(<Shell/>))
  return { asked, idle, point: () => {
    for (const tile of host.querySelectorAll("button")) tile.dispatchEvent(new window.Event("pointerover", { bubbles: true }))
  } }
}

test("idle preparation during an outage keeps the shared link and the feed reads on return", async t => {
  const kernel = id("orchard")
  const link = new FakeKernel(kernel)
  const close = t.mock.method(link, "close")
  let opened = 0
  const navigator = startNavigator({
    directory: { list: async () => [{ kernelId: kernel, displayName: "Orchard", issuer: "cloud", presence: "online" }], onChanged: () => () => {} },
    openKernelLink: () => ++opened === 1 ? link : new FakeKernel(kernel),
  })
  t.after(() => navigator.close())
  await nextTask()
  const ready = () => link.setStatus({ state: "ready", protocol: 1051 })
  ready()
  const due = new Set<() => void>()
  const flushReads = () => {
    for (const run of [...due]) if (due.delete(run)) run()
  }
  const feed = openSubAgentFeed(navigator, kernel, "room-1", {
    after: (run, ms) => {
      if (ms === 0) due.add(run)
      return () => { due.delete(run) }
    },
  })
  t.after(() => feed.release())
  feed.observe([{ id: "agent-1", status: "idle", tools: 0, decisions: 0 }])
  const reads = () => link.requests.filter(request => "ListDescendants" in request).length
  const { idle, asked, point } = await prepare(t, navigator, kernel)
  await nextTask()
  flushReads()
  assert.equal(reads(), 1)
  await nextTask()
  link.setStatus({ state: "unreachable", reason: "connection lost" })
  idle()
  point()
  assert.equal(opened, 1)
  assert.equal(close.mock.callCount(), 0)
  assert.deepEqual(asked, [])
  ready()
  // Check ready itself, before the renewed Room subscription can ask again.
  flushReads()
  assert.equal(reads(), 2)
  point()
  assert.deepEqual(asked, features)
  assert.equal(opened, 1)
})

test("a cold connecting link still gets the idle requests", async t => {
  const kernel = id("orchard")
  const link = new FakeKernel(kernel)
  const navigator = { kernels: { get: () => ({ byId: { [kernel]: { link: link.status() } } }) }, openViewLink: () => link } as unknown as Navigator
  const { idle, asked } = await prepare(t, navigator, kernel)
  idle()
  assert.deepEqual(asked, features)
})
