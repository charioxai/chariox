// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { KernelBrowserController } from "./controller.js"
import type { UserAppKernelClient } from "../user-app-views/contract.js"

function mockClient(tabs: Array<{ tab_id: string; url: string; title: string }>): UserAppKernelClient {
  return {
    localDaemonProtocolVersion: 1100,
    send: async (message: unknown) => {
      const cmd = (message as { KernelBrowser?: { command?: { op?: string } } }).KernelBrowser?.command
      if (cmd?.op === "state" || cmd?.op === "state_wait") {
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              active_tab_id: tabs[0]?.tab_id ?? null,
              tabs,
              revision: "rev-1",
            },
          },
        }
      }
      return { KernelBrowser: { result: { ok: true } } }
    },
  } as unknown as UserAppKernelClient
}

test("Row 1449: KernelBrowserController defers automatic background tab prewarming during active foreground input and resumes once quiet", async t => {
  let now = 10_000
  const client = mockClient([
    { tab_id: "t1", url: "https://duckdb.org/", title: "DuckDB" },
    { tab_id: "t2", url: "https://github.com/", title: "GitHub" },
    { tab_id: "t3", url: "https://linear.app/", title: "Linear" },
  ])
  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "k1",
    now: () => now,
  })
  t.after(async () => { await controller.closePages() })

  await controller.refreshWindowAccess(true)
  assert.equal(controller.current?.tab.tab_id, "t1")
  assert.equal(controller.retained.length, 0)

  // User starts scrolling/interacting in the foreground tab via the real mirror activity -> claimTab path.
  controller.claimTab("t1", false)
  // Foreground tab finishes its first paint while the user is scrolling.
  controller.presented(controller.current!.attachmentRevision)
  assert.equal(controller.retained.length, 0, "must not start background prewarm during active foreground input")

  // A subsequent state refresh while still within the quiet window must also keep prewarming deferred.
  now += 500
  await controller.refreshWindowAccess(true)
  assert.equal(controller.retained.length, 0, "must stay deferred while foreground quiet window has not elapsed")

  // Advance close to the end of the quiet window so the retry timer fires promptly in the test.
  now = 11_480
  await controller.refreshWindowAccess(true)
  assert.equal(controller.retained.length, 0)

  // Once the quiet window elapses, the deferred retry timer prewarms the next unvisited tab (t2).
  now = 11_500
  await new Promise(resolve => setTimeout(resolve, 60))
  assert.deepEqual(controller.retained.map(v => v.tab.tab_id), ["t2"], "expected t2 to prewarm once foreground input went quiet")
  assert.equal(controller.retained[0]?.warming, true)

  // While t2 finishes painting, the user scrolls t1 again -> t3 must wait until quiet again.
  controller.claimTab("t1", false)
  controller.presented(controller.retained[0]!.attachmentRevision)
  assert.deepEqual(controller.retained.map(v => v.tab.tab_id), ["t2"], "must not chain-prewarm t3 while user is actively scrolling t1")

  // Explicit tab-hover prewarm still works immediately when the user deliberately hovers t3.
  controller.prewarm("t3")
  assert.deepEqual(controller.retained.map(v => v.tab.tab_id).sort(), ["t2", "t3"])
})

test("Row 1449: closePages cancels any pending deferred prewarm retry timer", async () => {
  let now = 20_000
  const client = mockClient([
    { tab_id: "t1", url: "https://duckdb.org/", title: "DuckDB" },
    { tab_id: "t2", url: "https://github.com/", title: "GitHub" },
  ])
  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "k2",
    now: () => now,
  })

  await controller.refreshWindowAccess(true)
  controller.claimTab("t1", false)
  now = 21_480
  controller.presented(controller.current!.attachmentRevision)
  assert.equal(controller.retained.length, 0)

  await controller.closePages()
  now = 21_550
  await new Promise(resolve => setTimeout(resolve, 60))
  assert.equal(controller.retained.length, 0, "pending deferred prewarm timer must not fire after closePages()")
})

test("Row 3011: falling back to tabs[0] when active_tab_id is null claims foreground when focused, without stealing when unfocused", async t => {
  const sent: Array<Record<string, unknown>> = []
  const makeClient = (tabs: Array<{ tab_id: string; url: string; title: string }>) => ({
    localDaemonProtocolVersion: 1135,
    send: async (message: unknown) => {
      const cmd = (message as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (cmd) sent.push(cmd)
      const inner = cmd?.op === "room" ? (cmd.command as Record<string, unknown>) : cmd
      if (inner?.op === "state" || inner?.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, active_tab_id: null, tabs, revision: "rev-1" } } }
      }
      return { KernelBrowser: { result: { active_tab_id: inner?.tab_id ?? null } } }
    },
  } as unknown as UserAppKernelClient)

  // Focused person Browser falls back to tabs[0] -> must send show_tab as with a tab click.
  const personClient = makeClient([
    { tab_id: "p1", url: "https://example.com/", title: "Example" },
    { tab_id: "p2", url: "https://other.example/", title: "Other" },
  ])
  const personCtrl = new KernelBrowserController({
    client: () => personClient,
    bindingKey: () => "k-person",
    ownerScope: "person",
    focused: true,
  })
  t.after(async () => { await personCtrl.closePages() })
  await personCtrl.refreshWindowAccess(true)
  assert.equal(personCtrl.current?.tab.tab_id, "p1")
  assert.equal(sent.some(cmd => cmd.op === "show_tab" && cmd.tab_id === "p1"), true, "focused fallback to tabs[0] must claim foreground via show_tab")

  // Unfocused Room pane falls back to tabs[0] -> must NOT steal Chrome's front via show_tab.
  sent.length = 0
  const roomClient = makeClient([{ tab_id: "r1", url: "https://room.example/", title: "Room", owner_room_id: "room-1" } as { tab_id: string; url: string; title: string }])
  const roomCtrl = new KernelBrowserController({
    client: () => roomClient,
    bindingKey: () => "k-room",
    roomId: "room-1",
    focused: false,
  })
  t.after(async () => { await roomCtrl.closePages() })
  await roomCtrl.refreshWindowAccess(true)
  assert.equal(roomCtrl.current?.tab.tab_id, "r1")
  const roomShowSent = sent.some(cmd => {
    const inner = cmd.op === "room" ? (cmd.command as Record<string, unknown>) : cmd
    return inner?.op === "show_tab"
  })
  assert.equal(roomShowSent, false, "unfocused pane fallback must not steal foreground via show_tab")
})

test("Row 3011: background prewarm skips unloaded deferred tabs", async t => {
  const client = {
    localDaemonProtocolVersion: 1135,
    send: async (message: unknown) => {
      const cmd = (message as { KernelBrowser?: { command?: { op?: string } } }).KernelBrowser?.command
      if (cmd?.op === "state" || cmd?.op === "state_wait") {
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              active_tab_id: "t1",
              tabs: [
                { tab_id: "t1", url: "https://front.example/", title: "Front" },
                { tab_id: "t2", url: "https://deferred.example/", title: "Deferred", deferred: true },
                { tab_id: "t3", url: "https://loaded.example/", title: "Loaded" },
              ],
              revision: "rev-1",
            },
          },
        }
      }
      return { KernelBrowser: { result: { ok: true } } }
    },
  } as unknown as UserAppKernelClient

  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "k-def", now: () => 50_000 })
  t.after(async () => { await controller.closePages() })
  await controller.refreshWindowAccess(true)
  controller.presented(controller.current!.attachmentRevision)
  assert.deepEqual(controller.retained.map(v => v.tab.tab_id), ["t3"], "automatic prewarm must skip deferred t2 and warm loaded t3")
  controller.prewarm("t2")
  assert.deepEqual(controller.retained.map(v => v.tab.tab_id), ["t3"], "explicit hover prewarm must also skip unloaded deferred t2")
})
