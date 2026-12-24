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

test("row 2089: every reason that stays until someone changes the machine is said, in the machine's own cases", async () => {
  // What the machine sends: browserUserMessages and the label of hostFailureMessage (kernel-browser-error-label.mjs), and a launch that failed.
  const cases: readonly (readonly [string, RegExp])[] = [
    ["MP-08: cannot use the unprivileged browser account. Check that useradd and getent are installed and that chariox-browser is a locked system account, then retry", /no usable account for its browser/],
    ["MP-08: browser confinement could not start because the kernel is already inside Bubblewrap (nested confinement). For a drill, ask the host operator to start a dedicated drill kernel as a host service with its own Chariox home, or use a dedicated lab machine", /already runs inside Bubblewrap/],
    ["MP-08: browser confinement could not create a private mount namespace. The root kernel service lacks effective CAP_SYS_ADMIN. Ask the host operator to check the service configuration or use a dedicated lab machine", /CAP_SYS_ADMIN/],
    ["MP-08: browser confinement could not prepare its private account directory. The root kernel service lacks effective CAP_CHOWN. Ask the host operator to check the service configuration or use a dedicated lab machine", /CAP_CHOWN/],
    ["MP-08: Linux denied browser confinement. Ask the host operator to check AppArmor, user namespace policy and the kernel service capabilities, then retry", /Check AppArmor/],
    ["MP-08: Linux does not permit an ordinary user the private area of the browser on this machine. Run the Chariox Setup on it again, then retry", /Run the Chariox Setup there again/],
    ["MD-2: host browser operation failed; refresh state or check host browser readiness (Error browser_policy_mount_denied kernel-browser-process.mjs:382:27)", /Run the Chariox Setup there again/],
    ["MP-08: the browser namespace probe did not complete successfully. Ask the host operator to check the service configuration and the Bubblewrap and util-linux installation, then retry", /check of the browser's closed area failed/],
    ["MP-08: the browser namespace launcher is unavailable. Install util-linux or repair the Chariox host installation, then retry", /program unshare is missing/],
    ["MD-2: host browser operation failed; refresh state or check host browser readiness (Error browser_executable_unavailable kernel-browser-process.mjs:41:9)", /no browser was found on this machine\. Run the Chariox Setup there again\.$/],
    ["MD-2: host browser operation failed; refresh state or check host browser readiness (Error browser_sandbox_unavailable kernel-browser-process.mjs:381:27)", /sandbox is not available/],
  ]
  for (const [message, said] of cases) {
    const { controller } = machine(failure(`kernel_browser_failed: ${message}`))
    await controller.refreshWindowAccess(true)
    await controller.openHome()
    assert.match(controller.cannotStart ?? "nothing said", said, message)
    assert.match(controller.cannotStart ?? "", /^The browser cannot start because .+\.$/)
    assert.doesNotMatch(controller.cannotStart ?? "", /MP-|MD-|kernel|browser_/)
  }
})

// The kernel gives this itself, before any browser controller runs, so it lacks the "failed with" of the cases above.
test("row 2295: a machine without Node says so at the first open and names the Setup", async () => {
  const { controller, repair } = machine(new BrowserKernelRequestError({ code: "local_transport_error", message: "local transport `kernel_browser` failed: MD-2: could not locate a trusted Node.js executable for the browser controller; install Node.js or set CHARIOX_NODE_BIN" }))
  await controller.refreshWindowAccess(true)
  await controller.openHome()
  assert.equal(controller.cannotStart, "The browser cannot start because the browser runtime (Node.js) is missing on this machine. Run the Chariox Setup there again.")
  repair()
  await controller.retry()
  for (let wait = 0; wait < 200 && !controller.tabs.length; wait++) await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(controller.tabs.length, 1, "Try again opens the browser once the Setup has run")
  assert.equal(controller.cannotStart, null)
})
