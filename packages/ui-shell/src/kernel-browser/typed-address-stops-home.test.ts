// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { KernelBrowserController } from "./controller.js"
import { openingPlaceholderText } from "./modal.js"
import { browserHomeUrl } from "./omnibox.js"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"

type TabRecord = { tab_id: string; url: string; title: string; document_id: string }

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}

test("row 3037: Enter on a typed address during cold startRestoring cancels home page and opens typed URL directly in one tab", async () => {
  let started = false
  const tabs: TabRecord[] = []
  const openedUrls: string[] = []
  const startGate = deferred<void>()
  const openSent = deferred<void>()
  let stateAfterStartCalls = 0

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        if (!started) throw new BrowserKernelRequestError({ code: "local_transport_error", message: "MP-11: browser_unavailable: user browser is stopped or unavailable" })
        stateAfterStartCalls += 1
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "start") {
        await startGate.promise
        started = true
        return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        openedUrls.push(url)
        openSent.resolve()
        await startGate.promise
        const tab: TabRecord = { tab_id: `tab-${openedUrls.length}`, url, title: url, document_id: `doc-${openedUrls.length}` }
        tabs.push(tab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tab.tab_id,
              tabs: [...tabs],
              active_tab_id: tab.tab_id,
            },
          },
        } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "kernel-cold",
    withoutBand: true,
    ownerScope: "person",
  })

  await controller.refreshWindowAccess(true)
  const homePromise = controller.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(controller.homeOpening, true)

  // Person types an address and presses Enter while cold `start` is still in flight.
  const navPromise = controller.navigate("https://example.com/")
  await openSent.promise

  assert.equal(controller.homeOpening, false, "homeOpening must clear immediately when person submits a typed address")
  assert.equal(controller.homeOpened, true, "homeOpened must suppress any fallback home open")
  assert.equal(controller.openingUrl, "https://example.com/", "controller exposes the typed URL while opening")

  startGate.resolve()
  await Promise.all([homePromise, navPromise])

  assert.deepEqual(openedUrls, ["https://example.com/"], "home page (google.com) must never be requested")
  assert.equal(tabs.length, 1, "exactly one tab exists")
  assert.equal(controller.current?.tab.url, "https://example.com/")
  assert.equal(controller.openingUrl, null, "openingUrl clears once the tab opens")
  assert.equal(stateAfterStartCalls, 0, "superseded startRestoring skips post-start state polling")
})

test("row 3037: Enter while cold home open is in flight drops home mirror, opens clean tab with no Back-to-home history, and closes superseded home tab", async () => {
  const tabs: TabRecord[] = []
  const calls: Array<{ op: string; url?: string; tab_id?: string }> = []
  const closedSubs: string[] = []
  const homeOpenGate = deferred<void>()
  const observedPublishedUrls: Array<string | null> = []

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        calls.push({ op: "open", url })
        if (calls.length === 1) await homeOpenGate.promise
        const tab: TabRecord = { tab_id: `tab-${calls.length}`, url, title: url, document_id: `doc-${calls.length}` }
        tabs.push(tab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tab.tab_id,
              tabs: [...tabs],
              active_tab_id: tab.tab_id,
              mirror_subscription: { subscription_id: `sub-${calls.length}` },
            },
          },
        } as T
      }
      if (cmd.op === "navigate") {
        const url = String(cmd.url ?? "")
        const tabId = String(cmd.tab_id ?? "")
        calls.push({ op: "navigate", url, tab_id: tabId })
        const tab = tabs.find(t => t.tab_id === tabId)
        if (tab) {
          tab.url = url
          tab.title = "Example"
          tab.document_id = "doc-nav"
        }
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tabId,
              tabs: [...tabs],
              active_tab_id: tabId,
            },
          },
        } as T
      }
      if (cmd.op === "close") {
        const tabId = String(cmd.tab_id ?? "")
        calls.push({ op: "close", tab_id: tabId })
        const idx = tabs.findIndex(t => t.tab_id === tabId)
        if (idx >= 0) tabs.splice(idx, 1)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tabs: [...tabs],
              active_tab_id: tabs[0]?.tab_id ?? null,
            },
          },
        } as T
      }
      if (cmd.op === "mirror_close") {
        closedSubs.push(String(cmd.subscription_id ?? ""))
        return { KernelBrowser: { result: { ok: true } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "kernel-warm",
    withoutBand: true,
    ownerScope: "person",
  })
  controller.subscribe(() => {
    observedPublishedUrls.push(controller.current?.tab.url ?? null)
  })

  await controller.refreshWindowAccess(true)
  const homePromise = controller.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(calls.length, 1)
  assert.equal(calls[0]!.url, browserHomeUrl)

  // Person types a URL and presses Enter while open(google.com) is still in flight.
  const navPromise = controller.navigate("https://example.com/")
  assert.equal(controller.homeOpening, false, "homeOpening clears at once")
  assert.equal(controller.openingUrl, "https://example.com/")

  homeOpenGate.resolve()
  await Promise.all([homePromise, navPromise])

  assert.deepEqual(
    calls,
    [
      { op: "open", url: browserHomeUrl },
      { op: "open", url: "https://example.com/" },
      { op: "close", tab_id: "tab-1" },
    ],
    "typed address opens a clean tab without home in Back history and closes the superseded home tab",
  )
  assert.equal(tabs.length, 1, "still only one tab after closing superseded home tab")
  assert.equal(controller.tabs.length, 1, "controller tab strip has only the typed tab")
  assert.equal(controller.current?.tab.tab_id, "tab-2")
  assert.equal(controller.current?.tab.url, "https://example.com/")
  assert.equal(closedSubs.includes("sub-1"), true, "superseded home inline mirror subscription is closed without attaching")
  assert.equal(observedPublishedUrls.includes(browserHomeUrl), false, "superseded home page is never published as active view")
})

test("row 3037: Enter while initial home tab is still loading replaces it with a clean tab (no Back to half-loaded home), while settled home navigates normally", async () => {
  type HistoryTab = TabRecord & { can_go_back?: boolean }
  const tabs: HistoryTab[] = []
  const calls: Array<{ op: string; url?: string; tab_id?: string }> = []
  let nextId = 0

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        calls.push({ op: "open", url })
        nextId += 1
        const tab: HistoryTab = { tab_id: `tab-${nextId}`, url, title: url === browserHomeUrl ? "" : "Example", document_id: `doc-${nextId}`, can_go_back: false }
        tabs.push(tab)
        return { KernelBrowser: { result: { generation: 1, tab_id: tab.tab_id, tabs: [...tabs], active_tab_id: tab.tab_id } } } as T
      }
      if (cmd.op === "navigate") {
        const url = String(cmd.url ?? "")
        const tabId = String(cmd.tab_id ?? "")
        calls.push({ op: "navigate", url, tab_id: tabId })
        const tab = tabs.find(t => t.tab_id === tabId)
        if (tab) { tab.url = url; tab.title = "Second"; tab.can_go_back = true; tab.document_id = `doc-nav-${calls.length}` }
        return { KernelBrowser: { result: { generation: 1, tab_id: tabId, tabs: [...tabs], active_tab_id: tabId } } } as T
      }
      if (cmd.op === "close") {
        const tabId = String(cmd.tab_id ?? "")
        calls.push({ op: "close", tab_id: tabId })
        const idx = tabs.findIndex(t => t.tab_id === tabId)
        if (idx >= 0) tabs.splice(idx, 1)
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "kernel-loading-home",
    withoutBand: true,
    ownerScope: "person",
  })

  await controller.refreshWindowAccess(true)
  await controller.openHome()
  assert.equal(controller.current?.tab.url, browserHomeUrl)
  assert.equal(controller.isReplacingLoadingHomeTab(), true)

  // Person submits a typed address while the initial home tab is still loading: must open clean tab and close home tab (no Back to home).
  await controller.navigate("https://example.com/")
  assert.deepEqual(calls, [
    { op: "open", url: browserHomeUrl },
    { op: "open", url: "https://example.com/" },
    { op: "close", tab_id: "tab-1" },
  ])
  assert.equal(tabs.length, 1)
  assert.equal(controller.tabs.length, 1)
  assert.equal(controller.current?.tab.tab_id, "tab-2")
  assert.equal(controller.current?.tab.url, "https://example.com/")
  assert.equal(controller.current?.tab.can_go_back, false)

  // Navigating again from the loaded typed page uses normal same-tab navigation (so Back returns to example.com).
  await controller.navigate("https://example.org/")
  assert.equal(calls.at(-1)?.op, "navigate")
  assert.equal(calls.at(-1)?.tab_id, "tab-2")
  assert.equal(controller.current?.tab.can_go_back, true)

  // Contrast: if the person lets the home page finish loading & paint first, navigating later reuses the same tab normally.
  const settledTabs: HistoryTab[] = []
  const settledCalls: Array<{ op: string; url?: string; tab_id?: string }> = []
  const settledClient: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...settledTabs], active_tab_id: settledTabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        settledCalls.push({ op: "open", url })
        const tab: HistoryTab = { tab_id: "tab-home", url, title: "Google", document_id: "doc-home", can_go_back: false }
        settledTabs.push(tab)
        return { KernelBrowser: { result: { generation: 1, tab_id: tab.tab_id, tabs: [...settledTabs], active_tab_id: tab.tab_id } } } as T
      }
      if (cmd.op === "navigate") {
        const url = String(cmd.url ?? "")
        const tabId = String(cmd.tab_id ?? "")
        settledCalls.push({ op: "navigate", url, tab_id: tabId })
        const tab = settledTabs.find(t => t.tab_id === tabId)
        if (tab) { tab.url = url; tab.title = "Dest"; tab.can_go_back = true; tab.document_id = "doc-dest" }
        return { KernelBrowser: { result: { generation: 1, tab_id: tabId, tabs: [...settledTabs], active_tab_id: tabId } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }
  const settledController = new KernelBrowserController({
    client: () => settledClient,
    bindingKey: () => "kernel-settled-home",
    withoutBand: true,
    ownerScope: "person",
  })
  await settledController.refreshWindowAccess(true)
  await settledController.openHome()
  settledController.presented(settledController.current?.attachmentRevision)
  assert.equal(settledController.isReplacingLoadingHomeTab(), false)
  await settledController.navigate("https://example.com/")
  assert.deepEqual(settledCalls, [
    { op: "open", url: browserHomeUrl },
    { op: "navigate", url: "https://example.com/", tab_id: "tab-home" },
  ])
})

test("row 3037: last typed address wins while home open is in flight, and a home open failure still opens the typed URL", async () => {
  const tabs: TabRecord[] = []
  const calls: Array<{ op: string; url?: string; tab_id?: string }> = []
  const homeOpenGate = deferred<void>()

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        calls.push({ op: "open", url })
        if (url === browserHomeUrl) {
          await homeOpenGate.promise
          throw new BrowserKernelRequestError({ code: "browser_navigation_failed", message: "offline" })
        }
        const tab: TabRecord = { tab_id: "tab-local", url, title: "Local", document_id: "doc-local" }
        tabs.push(tab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tab.tab_id,
              tabs: [...tabs],
              active_tab_id: tab.tab_id,
            },
          },
        } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "kernel-offline-home",
    withoutBand: true,
    ownerScope: "person",
  })

  await controller.refreshWindowAccess(true)
  const homePromise = controller.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))

  // User types url1 then changes mind and types url2 before home open settles (and home open fails offline).
  const firstNav = controller.navigate("http://127.0.0.1:4001/first")
  const secondNav = controller.navigate("http://127.0.0.1:4001/second")

  homeOpenGate.resolve()
  await Promise.all([homePromise, firstNav, secondNav])

  assert.deepEqual(calls, [
    { op: "open", url: browserHomeUrl },
    { op: "open", url: "http://127.0.0.1:4001/second" },
  ])
  assert.equal(controller.error, null, "superseded home page failure must not leak an error")
  assert.equal(controller.current?.tab.url, "http://127.0.0.1:4001/second")
  assert.equal(tabs.length, 1)
})

test("row 3037: Enter before openHome starts suppresses home page, invalid URL fails cleanly, and opening placeholder names typed host", async () => {
  const tabs: TabRecord[] = []
  const openedUrls: string[] = []
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        openedUrls.push(url)
        const tab: TabRecord = { tab_id: `tab-${openedUrls.length}`, url, title: url, document_id: `doc-${openedUrls.length}` }
        tabs.push(tab)
        return { KernelBrowser: { result: { generation: 1, tab_id: tab.tab_id, tabs: [...tabs], active_tab_id: tab.tab_id } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "kernel-early",
    withoutBand: true,
    ownerScope: "person",
  })

  // Invalid URL fails cleanly without suppressing openHome.
  await controller.navigate("javascript:alert(1)")
  assert.match(controller.error ?? "", /http or https/i)
  assert.equal(controller.homeOpened, false)

  // Valid URL before openHome runs opens directly and suppresses openHome.
  await controller.navigate("https://docs.example.org/guide")
  await controller.refreshWindowAccess(true)
  await controller.openHome()

  assert.deepEqual(openedUrls, ["https://docs.example.org/guide"])
  assert.equal(tabs.length, 1)
  assert.equal(openingPlaceholderText(null), "Opening the home page…")
  assert.equal(openingPlaceholderText("https://docs.example.org/guide"), "Opening docs.example.org…")
  assert.equal(openingPlaceholderText("about:blank"), "Opening the page…")
})

test("row 3037: address submitted while closing superseded home inline mirror coalesces, wins, and settles all waiters", async () => {
  const tabs: TabRecord[] = []
  const calls: Array<{ op: string; url?: string; tab_id?: string; subscription_id?: string }> = []
  const homeOpenGate = deferred<void>()
  const mirrorCloseStarted = deferred<void>()
  const mirrorCloseGate = deferred<void>()

  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 1051,
    async send<T>(command: unknown): Promise<T> {
      const cmd = (command as { KernelBrowser?: { command?: Record<string, unknown> } }).KernelBrowser?.command
      if (!cmd) throw new Error("unexpected command")
      if (cmd.op === "state" || cmd.op === "state_wait") {
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      if (cmd.op === "open") {
        const url = String(cmd.url ?? browserHomeUrl)
        calls.push({ op: "open", url })
        if (url === browserHomeUrl) {
          await homeOpenGate.promise
          const homeTab: TabRecord = { tab_id: "tab-home", url, title: "Home", document_id: "doc-home" }
          tabs.push(homeTab)
          return {
            KernelBrowser: {
              result: {
                generation: 1,
                tab_id: homeTab.tab_id,
                tabs: [...tabs],
                active_tab_id: homeTab.tab_id,
                mirror_subscription: { subscription_id: "sub-home-inline" },
              },
            },
          } as T
        }
        const typedTab: TabRecord = { tab_id: `tab-${tabs.length + 1}`, url, title: "Typed", document_id: `doc-${tabs.length + 1}` }
        tabs.push(typedTab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: typedTab.tab_id,
              tabs: [...tabs],
              active_tab_id: typedTab.tab_id,
            },
          },
        } as T
      }
      if (cmd.op === "mirror_close") {
        calls.push({ op: "mirror_close", subscription_id: String(cmd.subscription_id ?? "") })
        mirrorCloseStarted.resolve()
        await mirrorCloseGate.promise
        return { KernelBrowser: { result: { ok: true } } } as T
      }
      if (cmd.op === "close") {
        const tabId = String(cmd.tab_id ?? "")
        calls.push({ op: "close", tab_id: tabId })
        const idx = tabs.findIndex(tab => tab.tab_id === tabId)
        if (idx >= 0) tabs.splice(idx, 1)
        return { KernelBrowser: { result: { generation: 1, tabs: [...tabs], active_tab_id: tabs[0]?.tab_id ?? null } } } as T
      }
      return { KernelBrowser: { result: { ok: true } } } as T
    },
  }

  const controller = new KernelBrowserController({
    client: () => client,
    bindingKey: () => "kernel-close-race",
    withoutBand: true,
    ownerScope: "person",
  })

  await controller.refreshWindowAccess(true)
  const homePromise = controller.openHome()
  await new Promise(resolve => setTimeout(resolve, 10))

  // Submit URL A while home open is in flight, then let home open return so mirror_close starts.
  const firstNav = controller.navigate("http://127.0.0.1:4001/first")
  homeOpenGate.resolve()
  await mirrorCloseStarted.promise

  // Submit URL B while mirror_close for the superseded home inline subscription is still awaiting.
  const secondNav = controller.navigate("http://127.0.0.1:4001/second")
  mirrorCloseGate.resolve()

  const settled = await Promise.race([
    Promise.all([homePromise, firstNav, secondNav]).then(() => "settled" as const),
    new Promise<"timed_out">(resolve => setTimeout(() => resolve("timed_out"), 1000)),
  ])
  assert.equal(settled, "settled", "both URL A and URL B navigate() promises must settle")

  assert.deepEqual(calls, [
    { op: "open", url: browserHomeUrl },
    { op: "mirror_close", subscription_id: "sub-home-inline" },
    { op: "open", url: "http://127.0.0.1:4001/second" },
    { op: "close", tab_id: "tab-home" },
  ])
  assert.equal(controller.current?.tab.url, "http://127.0.0.1:4001/second")
  assert.deepEqual(tabs.map(t => t.url), ["http://127.0.0.1:4001/second"])
})
