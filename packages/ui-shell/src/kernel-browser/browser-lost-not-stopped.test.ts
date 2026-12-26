// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"

// Rows 548 / 954 / 2311: a browser the kernel lost is not a browser that was stopped. Both answer browser_unavailable; only
// the refusal of a browser stopped on request retires the view. A lost one keeps the last picture, the view says it is
// restarting, and one that nobody brings back is started again with its Tabs.
const failure = (message: string) => `local transport \`kernel_browser\` failed: browser controller \`host.browser\` failed with ${message}`

function harness(refusal: string) {
  let down = false, starts = 0
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    if (request.KernelBrowser.command.op === "start") { starts++; down = false }
    if (down && request.KernelBrowser.command.op !== "mirror_close") throw new BrowserKernelRequestError({ code: "local_transport_error", message: failure(refusal) })
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", ...(request.KernelBrowser.command.op === "mirror_subscribe" ? { subscription_id: "mirror-1" } : {}), tabs: [{ tab_id: "tab-1", document_id: "doc", url: "https://example.com/", title: "x", can_go_back: false, can_go_forward: false }] } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  return { controller, setDown: (value: boolean) => { down = value }, starts: () => starts }
}

for (const lost of [
  "browser_unavailable: MP-08: the browser was lost and restarts after a short wait",
  "browser_unavailable: the browser was lost and restarts after a short wait",
  "browser_unavailable: MP-08: browser disconnected; interrupted action was not replayed (cause=browser_crashed_sigtrap: exit)",
]) {
  test(`a lost browser ("${lost}") keeps its picture and reads as restarting, not stopped`, async () => {
    const { controller, setDown } = harness(lost)
    await controller.open("https://example.com")
    assert.equal(controller.restarting, false)
    setDown(true)
    await controller.refreshWindowAccess(true)
    assert.equal(controller.restarting, true, "the view says the browser is restarting")
    assert.ok(controller.current, "the last picture stays while it does")
    setDown(false)
    await controller.refreshWindowAccess(true)
    assert.equal(controller.restarting, false, "the view is live again")
  })
}

test("a browser stopped on request retires the view and is not started again", async () => {
  const { controller, setDown, starts } = harness("kernel_browser_failed: MP-11: browser_unavailable: the browser was stopped on request; explicitly start/open the browser")
  await controller.open("https://example.com")
  setDown(true)
  await controller.refreshWindowAccess(true)
  assert.equal(controller.restarting, false, "a stopped browser is not restarting")
  assert.equal(controller.current, null, "the view retires")
  assert.equal(starts(), 0, "a stop on request stays in force")
})

for (const ended of [
  "browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser",
  "kernel_browser_failed: MP-11: browser_unavailable: user browser controller is stopped or unavailable; explicitly start/open the browser",
]) {
  test(`row 2311: a browser that ended by itself ("${ended}") is started again and keeps its Tabs`, async () => {
    const { controller, setDown, starts } = harness(ended)
    await controller.open("https://example.com")
    setDown(true)
    await controller.refreshWindowAccess(true)
    assert.equal(controller.restarting, true, "the view says the browser is restarting")
    assert.ok(controller.current, "the last picture stays while it does")
    assert.equal(controller.tabs.length, 1, "the tab list is not emptied")
    for (let i = 0; i < 40 && controller.restarting; i++) await new Promise(resolve => setTimeout(resolve, 50))
    assert.equal(starts(), 1, "the viewer starts it once")
    assert.equal(controller.restarting, false, "the view is live again")
    assert.deepEqual(controller.tabs.map(tab => tab.tab_id), ["tab-1"])
  })
}

test("row 2311: a Tab opened while a lost browser is being started stays shown when the old Tabs are back", async () => {
  const tab = (id: string, url: string) => ({ tab_id: id, document_id: `doc-${id}`, url, title: id, can_go_back: false, can_go_forward: false })
  const old = tab("tab-1", "https://example.com/"), opened = tab("tab-2", "https://example.org/")
  let tabs = [old], lost = false, answerStart = () => {}
  const started = new Promise<void>(resolve => { answerStart = resolve })
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    const op = request.KernelBrowser.command.op
    if (op === "start") await started
    else if (op === "open" && lost) { lost = false; tabs = [old, opened] } // the kernel starts the browser with its saved Tabs for an open too
    else if (lost) throw new BrowserKernelRequestError({ code: "local_transport_error", message: failure("MP-11: browser_unavailable: user browser controller is stopped or unavailable; explicitly start/open the browser") })
    return { KernelBrowser: { result: { generation: 1, tab_id: tabs.at(-1)!.tab_id, tabs } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.open(old.url)
  lost = true
  await controller.refreshWindowAccess(true)
  assert.equal(controller.restarting, true)
  await controller.open(opened.url)
  assert.equal(controller.current?.tab.tab_id, "tab-2")
  answerStart()
  await new Promise(resolve => setTimeout(resolve, 50))
  await controller.refreshWindowAccess(true)
  assert.equal(controller.current?.tab.tab_id, "tab-2", "the Tab the person opened stays")
  assert.equal(controller.restarting, false)
  assert.equal(controller.tabs.length, 2)
})

test("row 1810: a stopped browser whose start fails reports the missing browser immediately instead of spinning", async () => {
  let startCalls = 0
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 572,
    async send<T>(request: any) {
      const op = request.KernelBrowser.command.op
      if (op === "state" || op === "state_wait") {
        throw new BrowserKernelRequestError({
          code: "local_transport_error",
          message: failure("browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser"),
        })
      }
      if (op === "start") {
        startCalls++
        throw new BrowserKernelRequestError({
          code: "local_transport_error",
          message: failure("browser_executable_missing: no chromium binary found"),
        })
      }
      return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.refreshWindowAccess(true)
  await controller.openHome()
  assert.equal(startCalls, 1)
  assert.equal(controller.homeOpened, true, "openHome must stop spinning after start fails")
  assert.ok(controller.error, "controller.error must be set immediately when browser start fails")
  assert.match(controller.error, /no browser is installed on this machine/i)
})

test("row 1810: missing Node.js runtime on browser start reports missing runtime immediately instead of spinning", async () => {
  const client: UserAppKernelClient = {
    localDaemonProtocolVersion: 572,
    async send<T>(request: any) {
      const op = request.KernelBrowser.command.op
      if (op === "state" || op === "state_wait") {
        throw new BrowserKernelRequestError({
          code: "local_transport_error",
          message: failure("browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser"),
        })
      }
      if (op === "start") {
        throw new BrowserKernelRequestError({
          code: "local_transport_error",
          message: "local transport `kernel_browser` failed: could not locate a trusted Node.js executable for the browser controller",
        })
      }
      return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
    },
  }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.refreshWindowAccess(true)
  await controller.openHome()
  assert.equal(controller.homeOpened, true)
  assert.ok(controller.error)
  assert.match(controller.error, /Node\.js/i)
})
