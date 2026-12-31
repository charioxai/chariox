// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { KernelBrowserController } from "./controller.js"
import { browserHomeUrl } from "./omnibox.js"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { coordinateRoomBrowserHomeOpen, leaveRoomBrowser } from "../terminal-os/room-browser-link.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"

type TabRecord = { tab_id: string; url: string; title: string; document_id: string }

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

test("row 1800: closing and reopening Browser while the initial home tab is still opening creates one home tab, not two", async () => {
  const host = {} as RoomBrowserHost
  const tabs: TabRecord[] = []
  let openCalls = 0
  let mirrorCloses = 0
  let held1Closed = false
  const firstOpenGate = deferred<void>()

  const makeClient = (isClosed: () => boolean): UserAppKernelClient => ({
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      if (isClosed()) throw new Error("transport closed")
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        openCalls += 1
        const call = openCalls
        if (call === 1) await firstOpenGate.promise
        if (isClosed()) throw new Error("transport closed")
        const tab: TabRecord = { tab_id: `tab-${call}`, url: String(cmd.url ?? browserHomeUrl), title: "Google", document_id: `doc-${call}` }
        tabs.push(tab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tab.tab_id,
              tabs: [...tabs],
              active_tab_id: tab.tab_id,
              mirror_subscription: { subscription_id: `sub-${call}` },
            },
          },
        } as T
      }
      if (cmd.op === "mirror_close") {
        mirrorCloses += 1
        return { KernelBrowser: { result: { ok: true } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  })

  const client1 = makeClient(() => held1Closed)
  const controller1 = new KernelBrowserController({
    client: () => client1,
    bindingKey: () => "kernel-1",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-1", "person", run),
  })
  await controller1.refreshWindowAccess(true)
  assert.equal(controller1.tabs.length, 0)

  // Open #1 starts opening www.google.com (slow kernel response still in flight).
  const firstHome = controller1.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(openCalls, 1, "first open started one home tab")

  // Close Browser #1 while open #1 is still in flight.
  const leaving = leaveRoomBrowser(controller1, { close: () => { held1Closed = true } })
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(held1Closed, false, "transport stays open briefly until already-sent home open settles")

  // Reopen Browser #2 within a second while open #1 is still in flight.
  let held2Closed = false
  const client2 = makeClient(() => held2Closed)
  const controller2 = new KernelBrowserController({
    client: () => client2,
    bindingKey: () => "kernel-1",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-1", "person", run),
  })
  await controller2.refreshWindowAccess(true)
  assert.equal(controller2.tabs.length, 0, "kernel has not finished creating tab-1 yet")
  const secondHome = controller2.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(openCalls, 1, "second controller waits instead of sending a duplicate home open")

  // Now the kernel finishes creating tab-1.
  firstOpenGate.resolve()
  await Promise.all([firstHome, leaving, secondHome])

  assert.equal(openCalls, 1, "only one home tab open was sent")
  assert.equal(tabs.length, 1, "only one www.google.com tab exists")
  assert.equal(controller2.tabs.length, 1, "reopened Browser shows the single home tab")
  assert.equal(controller2.current?.tab.tab_id, "tab-1")
  assert.equal(held1Closed, true, "first transport closed cleanly once open settled")
  assert.equal(mirrorCloses, 1, "disposed first controller released its inline mirror subscription")

  // Explicit + New Tab still opens a second tab on demand.
  await controller2.open()
  assert.equal(openCalls, 2)
  assert.equal(controller2.tabs.length, 2)
  await leaveRoomBrowser(controller2, { close: () => { held2Closed = true } })
})

test("row 1800: closing Browser while starting a stopped browser aborts before open and lets reopen open one home tab", async () => {
  const host = {} as RoomBrowserHost
  let started = false
  let openCalls = 0
  const tabs: TabRecord[] = []
  const startGate = deferred<void>()
  let held1Closed = false

  const makeClient = (isClosed: () => boolean): UserAppKernelClient => ({
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      if (isClosed()) throw new Error("transport closed")
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        if (!started) throw new BrowserKernelRequestError({ code: "local_transport_error", message: "MP-11: browser_unavailable: user browser is stopped or unavailable" })
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "start") {
        await startGate.promise
        started = true
        return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
      }
      if (cmd.op === "open") {
        openCalls += 1
        const tab: TabRecord = { tab_id: `tab-${openCalls}`, url: String(cmd.url ?? browserHomeUrl), title: "Google", document_id: `doc-${openCalls}` }
        tabs.push(tab)
        return { KernelBrowser: { result: { generation: 1, tab_id: tab.tab_id, tabs: [...tabs], active_tab_id: tab.tab_id } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  })

  const client1 = makeClient(() => held1Closed)
  const controller1 = new KernelBrowserController({
    client: () => client1,
    bindingKey: () => "kernel-2",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-2", "person", run),
  })
  await controller1.refreshWindowAccess(true)
  const firstHome = controller1.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))

  // Close while `op: "start"` is still in flight; controller1 must not call `op: "open"` afterwards.
  const leaving = leaveRoomBrowser(controller1, { close: () => { held1Closed = true } })
  startGate.resolve()
  await Promise.all([firstHome, leaving])
  assert.equal(openCalls, 0, "disposed controller never opens a tab after start finishes")

  // Reopen Browser #2: sees started empty browser and opens exactly one home tab.
  const client2 = makeClient(() => false)
  const controller2 = new KernelBrowserController({
    client: () => client2,
    bindingKey: () => "kernel-2",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-2", "person", run),
  })
  await controller2.refreshWindowAccess(true)
  await controller2.openHome()
  assert.equal(openCalls, 1)
  assert.equal(controller2.tabs.length, 1)
  await controller2.closePages()
})

test("row 1800: reopened Browser with watch() parked in state_wait waits for fresh state and does not open a second home tab", async () => {
  const host = {} as RoomBrowserHost
  const tabs: TabRecord[] = []
  let openCalls = 0
  let stateWaits = 0
  const firstOpenGate = deferred<void>()
  const parkedWaitStarted = deferred<void>()
  let held1Closed = false

  const makeClient = (isClosed: () => boolean): UserAppKernelClient => ({
    localDaemonProtocolVersion: 1055,
    async send<T>(command: unknown, options?: { signal?: AbortSignal }): Promise<T> {
      if (isClosed()) throw new Error("transport closed")
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        if (cmd.op === "state_wait" && Number(cmd.wait_ms ?? 0) > 0) {
          stateWaits += 1
          parkedWaitStarted.resolve()
          await new Promise<void>((_, reject) => {
            if (options?.signal?.aborted) { reject(new Error("aborted")); return }
            options?.signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true })
          })
        }
        return { KernelBrowser: { result: { generation: 1, revision: `rev-${tabs.length}`, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        openCalls += 1
        const call = openCalls
        if (call === 1) await firstOpenGate.promise
        const tab: TabRecord = { tab_id: `tab-${call}`, url: String(cmd.url ?? browserHomeUrl), title: "Google", document_id: `doc-${call}` }
        tabs.push(tab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              revision: `rev-${tabs.length}`,
              tab_id: tab.tab_id,
              tabs: [...tabs],
              active_tab_id: tab.tab_id,
            },
          },
        } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  })

  const client1 = makeClient(() => held1Closed)
  const controller1 = new KernelBrowserController({
    client: () => client1,
    bindingKey: () => "kernel-watch",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-watch", "person", run),
  })
  await controller1.refreshWindowAccess(true)
  const firstHome = controller1.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  const leaving = leaveRoomBrowser(controller1, { close: () => { held1Closed = true } })

  // Reopen Browser #2 with watch() active: watch() parks in state_wait while controller2 waits on coordinateHomeOpen.
  const client2 = makeClient(() => false)
  const controller2 = new KernelBrowserController({
    client: () => client2,
    bindingKey: () => "kernel-watch",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-watch", "person", run),
  })
  await controller2.refreshWindowAccess(true)
  const secondHome = controller2.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  // While waiting on coordinateHomeOpen, controller2 must stay in opening state (never drop into empty "+" state).
  assert.equal(controller2.homeOpening, true, "reopened controller reports homeOpening while waiting")
  assert.equal(controller2.homeOpened, false, "homeOpened stays false while waiting so modal keeps 'Opening the home page…'")

  const stopWatch = controller2.watch(() => false)
  await parkedWaitStarted.promise
  assert.ok(stateWaits >= 1, "watch() parked in state_wait before first open completed")

  // First open now completes while controller2's watch() is parked in state_wait.
  firstOpenGate.resolve()
  await Promise.all([firstHome, leaving, secondHome])
  stopWatch()

  assert.equal(openCalls, 1, "parked state_wait must not cause a second op:open")
  assert.equal(tabs.length, 1, "only one home tab exists")
  assert.equal(controller2.tabs.length, 1, "controller2 read fresh state after aborting parked state_wait")
  assert.equal(controller2.homeOpening, false)
  assert.equal(controller2.homeOpened, true)
  await leaveRoomBrowser(controller2, { close: () => {} })
})

test("row 1800: closePages keeps BFCache return usable, dispose cuts startRestoring wait immediately, and mirror_close finishes before held.close", async () => {
  // Part A: BFCache pagehide (closePages without dispose) must still allow openHome()/retry() on return.
  const bfTabs: TabRecord[] = []
  let bfOpens = 0
  const bfClient: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (cmd?.op === "state" || cmd?.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...bfTabs], active_tab_id: bfTabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd?.op === "open") {
        bfOpens += 1
        const tab: TabRecord = { tab_id: `bf-${bfOpens}`, url: browserHomeUrl, title: "Google", document_id: `bf-doc-${bfOpens}` }
        bfTabs.push(tab)
        return { KernelBrowser: { result: { generation: 1, tab_id: tab.tab_id, tabs: [...bfTabs], active_tab_id: tab.tab_id } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }
  const bfController = new KernelBrowserController({
    client: () => bfClient,
    bindingKey: () => "kernel-bf",
    withoutBand: true,
    ownerScope: "person",
  })
  await bfController.refreshWindowAccess(true)
  await bfController.closePages()
  await bfController.openHome()
  assert.equal(bfOpens, 1, "controller returning from BFCache after closePages() can still openHome()")

  // Part B: dispose() cuts startRestoring() polling immediately instead of stalling 5 seconds.
  const host = {} as RoomBrowserHost
  let startCompleted = false
  const startClient: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (cmd?.op === "start") {
        startCompleted = true
        return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
      }
      throw new BrowserKernelRequestError({ code: "local_transport_error", message: "MP-11: browser_unavailable: user browser is stopped or unavailable" })
    },
  }
  const restoringController = new KernelBrowserController({
    client: () => startClient,
    bindingKey: () => "kernel-restore",
    withoutBand: true,
    ownerScope: "person",
    coordinateHomeOpen: run => coordinateRoomBrowserHomeOpen(host, "kernel-restore", "person", run),
  })
  await restoringController.refreshWindowAccess(true)
  const startAt = Date.now()
  const restoringHome = restoringController.openHome()
  await new Promise(resolve => setTimeout(resolve, 20))
  assert.equal(startCompleted, true)
  const leaveRestoring = leaveRoomBrowser(restoringController, { close: () => {} })
  await Promise.all([restoringHome, leaveRestoring])
  const elapsedMs = Date.now() - startAt
  assert.ok(elapsedMs < 500, `startRestoring() should abort promptly on dispose, took ${elapsedMs}ms`)

  // Part C: mirror_close on an async transport settles BEFORE held.close() tears down the link.
  const events: string[] = []
  const openGate = deferred<void>()
  let asyncClosed = false
  const asyncClient: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (cmd?.op === "state" || cmd?.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [], active_tab_id: null } } } as T
      }
      if (cmd?.op === "open") {
        await openGate.promise
        const tab: TabRecord = { tab_id: "tab-async", url: browserHomeUrl, title: "Google", document_id: "doc-async" }
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tab.tab_id,
              tabs: [tab],
              active_tab_id: tab.tab_id,
              mirror_subscription: { subscription_id: "sub-async" },
            },
          },
        } as T
      }
      if (cmd?.op === "mirror_close") {
        assert.equal(asyncClosed, false, "transport must still be open when mirror_close starts")
        await new Promise(resolve => setTimeout(resolve, 25))
        assert.equal(asyncClosed, false, "transport must still be open when mirror_close finishes")
        events.push("mirror_close_done")
        return { KernelBrowser: { result: { ok: true } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }
  const asyncController = new KernelBrowserController({
    client: () => asyncClient,
    bindingKey: () => "kernel-async",
    withoutBand: true,
    ownerScope: "person",
  })
  await asyncController.refreshWindowAccess(true)
  const asyncHome = asyncController.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  const asyncLeaving = leaveRoomBrowser(asyncController, {
    close: () => {
      asyncClosed = true
      events.push("held_closed")
    },
  })
  openGate.resolve()
  await Promise.all([asyncHome, asyncLeaving])
  assert.deepEqual(events, ["mirror_close_done", "held_closed"])
})
