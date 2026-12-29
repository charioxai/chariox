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

test("row 3037: Enter while home open is in flight drops home inline mirror and navigates the same tab directly to the typed address", async () => {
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
        const tab: TabRecord = { tab_id: `tab-${tabs.length + 1}`, url, title: url, document_id: `doc-${tabs.length + 1}` }
        tabs.push(tab)
        return {
          KernelBrowser: {
            result: {
              generation: 1,
              tab_id: tab.tab_id,
              tabs: [...tabs],
              active_tab_id: tab.tab_id,
              mirror_subscription: { subscription_id: `sub-${tabs.length}` },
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
      { op: "navigate", url: "https://example.com/", tab_id: "tab-1" },
    ],
    "typed address reuses the same tab instead of opening a second tab",
  )
  assert.equal(tabs.length, 1, "still only one tab")
  assert.equal(controller.current?.tab.tab_id, "tab-1")
  assert.equal(controller.current?.tab.url, "https://example.com/")
  assert.equal(closedSubs.includes("sub-1"), true, "superseded home inline mirror subscription is closed without attaching")
  assert.equal(observedPublishedUrls.includes(browserHomeUrl), false, "superseded home page is never published as active view")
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
