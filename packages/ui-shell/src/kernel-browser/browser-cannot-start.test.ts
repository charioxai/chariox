// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"

// Row 2089: on a machine without the program pivot_root the Browser window only showed "Try again", never the reason the machine gives.
const failure = (message: string) => new BrowserKernelRequestError({ code: "local_transport_error", message: `local transport \`kernel_browser\` failed: browser controller \`host.browser\` failed with ${message}` })
const stopped = "browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser"
const missing = "kernel_browser_failed: MP-08: the browser cannot start because the program pivot_root is missing on this machine. Install the package that has it (util-linux, on Ubuntu 26.04 util-linux-extra), then retry"

function machine(refusal: BrowserKernelRequestError) {
  let broken = true, running = false
  const tabs = [{ tab_id: "tab-1", document_id: "doc", url: "https://example.com/", title: "x", can_go_back: false, can_go_forward: false }]
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    const op = request.KernelBrowser.command.op
    if (op === "start") { if (broken) throw refusal; running = true }
    if (!running) throw failure(stopped)
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", ...(op === "mirror_subscribe" ? { subscription_id: "mirror-1" } : {}), tabs } } } as T
  } }
  return { controller: new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" }), repair: () => { broken = false } }
}

test("row 2089: the first open names the program the machine's browser needs, and Try again clears it", async () => {
  const { controller, repair } = machine(failure(missing))
  await controller.refreshWindowAccess(true)
  await controller.openHome()
  assert.match(controller.error ?? "", /^The browser cannot start because the program pivot_root is missing on this machine\. Install the package that has it: util-linux, on Ubuntu 26\.04 util-linux-extra\.$/)
  assert.doesNotMatch(controller.error ?? "", /MP-|kernel_browser|transport/)
  // the reads that follow keep the sentence while nothing changed
  await controller.refreshWindowAccess(true)
  assert.match(controller.error ?? "", /pivot_root/)
  repair()
  await controller.retry()
  // an automatic start may already be under way: Try again joins it
  for (let wait = 0; wait < 200 && !controller.tabs.length; wait++) await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(controller.tabs.length, 1)
  assert.equal(controller.error, null)
})

test("a first open that only lost its connection stays quiet and is tried again", async () => {
  const { controller } = machine(new BrowserKernelRequestError({ code: "target_not_connected", message: "target is not connected" }))
  await controller.refreshWindowAccess(true)
  await controller.openHome()
  assert.equal(controller.error, null)
  assert.equal(controller.homeOpened, false)
})

test("row 2089: a second screen, which only reads, says the same and its Try again starts the browser", async () => {
  let broken = true, starts = 0
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    const op = request.KernelBrowser.command.op
    if (op === "start") starts++
    if (broken || !starts) throw failure(missing)
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", ...(op === "mirror_subscribe" ? { subscription_id: "mirror-1" } : {}), tabs: [{ tab_id: "tab-1", document_id: "doc", url: "https://example.com/", title: "x", can_go_back: false, can_go_forward: false }] } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.refreshWindowAccess(true)
  assert.match(controller.cannotStart ?? "", /pivot_root is missing on this machine/)
  assert.equal(starts, 0, "a read starts nothing")
  broken = false
  await controller.retry()
  for (let wait = 0; wait < 200 && !controller.tabs.length; wait++) await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(controller.tabs.length, 1)
  assert.equal(controller.cannotStart, null)
})

test("row 2089: a screen that only waited opens no home page of its own once another screen started the browser", async () => {
  let running = false, opened = 0
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    if (!running) throw failure(missing)
    if (request.KernelBrowser.command.op === "open") opened++
    return { KernelBrowser: { result: { generation: 1, tabs: [] } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  await controller.refreshWindowAccess(true)
  await controller.openHome()
  running = true // the other screen's Try again: started, its home page not there yet
  await controller.refreshWindowAccess(true)
  await new Promise(resolve => setTimeout(resolve, 50))
  assert.equal(opened, 0)
  assert.equal(controller.cannotStart, null)
})
