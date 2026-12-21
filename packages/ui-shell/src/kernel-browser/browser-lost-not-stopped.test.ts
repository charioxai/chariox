// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "@chariox/kernel-transport/browser-kernel-errors"
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { KernelBrowserController } from "./controller.js"

// Rows 548 / 954: a browser the kernel lost and is bringing back is not a browser that was stopped. The kernel's browser host
// sends both as browser_unavailable; only its fixed "stopped" refusals retire the view. A lost browser keeps the last
// picture and the view says it is restarting.
const failure = (message: string) => `local transport \`kernel_browser\` failed: browser controller \`host.browser\` failed with ${message}`

function harness(refusal: string) {
  let down = false
  const client: UserAppKernelClient = { localDaemonProtocolVersion: 454, async send<T>(request: any) {
    if (down && request.KernelBrowser.command.op !== "mirror_close") throw new BrowserKernelRequestError({ code: "local_transport_error", message: failure(refusal) })
    return { KernelBrowser: { result: { generation: 1, tab_id: "tab-1", ...(request.KernelBrowser.command.op === "mirror_subscribe" ? { subscription_id: "mirror-1" } : {}), tabs: [{ tab_id: "tab-1", document_id: "doc", url: "https://example.com/", title: "x", can_go_back: false, can_go_forward: false }] } } } as T
  } }
  const controller = new KernelBrowserController({ client: () => client, bindingKey: () => "owner/kernel" })
  return { controller, setDown: (value: boolean) => { down = value } }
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

for (const stopped of [
  "browser_unavailable: MP-11: user browser is stopped or unavailable; explicitly start/open the browser",
  "browser_unavailable: user browser is stopped or unavailable; explicitly start/open the browser",
  "kernel_browser_failed: MP-11: browser_unavailable: user browser controller is stopped or unavailable; explicitly start/open the browser",
  "kernel_browser_failed: browser_unavailable: the browser was stopped on request; explicitly start/open the browser",
]) {
  test(`a stopped browser ("${stopped}") still retires the view`, async () => {
    const { controller, setDown } = harness(stopped)
    await controller.open("https://example.com")
    setDown(true)
    await controller.refreshWindowAccess(true)
    assert.equal(controller.restarting, false, "a stopped browser is not restarting")
    assert.equal(controller.current, null, "the view retires")
  })
}
