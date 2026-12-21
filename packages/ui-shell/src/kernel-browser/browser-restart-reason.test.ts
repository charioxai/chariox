// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserBeingRestarted, browserFailureReason } from "./diagnostics.js"
import { browserRestartingNotice, browserViewInterrupted } from "./failure-wording.js"

// Rows 548 and 954: the kernel's browser host (kernel-browser-host.mjs) still sends its lost-browser messages with
// the "MP-08: " tracker prefix. The view must read them as a restarting browser and keep the crash cause.
const wrapped = (message: string) => new Error(`local transport \`kernel_browser\` failed: browser controller \`host.browser\` failed with browser_unavailable: ${message}`)

for (const prefix of ["MP-08: ", ""]) {
  const label = prefix ? "with the MP-08 prefix" : "without a prefix"
  test(`rows 548/954: a lost browser ${label} reads as restarting, not stopped`, () => {
    const lost = browserFailureReason(wrapped(`${prefix}the browser was lost and restarts after a short wait`))
    assert.equal(lost, "browser_restarting")
    assert.equal(browserFailureReason(wrapped(`${prefix}browser disconnected; interrupted action was not replayed`)), "browser_restarting")
    assert.equal(browserBeingRestarted(lost), true)
    assert.equal(browserRestartingNotice(lost), "The browser is restarting…")
    assert.equal(browserViewInterrupted(lost), "The browser view stopped because the browser is restarting. Reconnecting…")
  })

  test(`row 954: the crash cause survives a lost-browser message ${label}`, () => {
    const sigtrap = browserFailureReason(wrapped(`${prefix}browser disconnected; interrupted action was not replayed (cause=browser_crashed_sigtrap: Chrome crashed with SIGTRAP at dbus/bus.cc:1245)`))
    assert.equal(sigtrap, "browser_crashed_sigtrap")
    assert.equal(browserRestartingNotice(sigtrap), "The browser crashed (SIGTRAP) and is restarting…")
    const oom = browserFailureReason(wrapped(`${prefix}the browser was lost and restarts after a short wait (cause=browser_exited_oom: Chrome ran out of memory)`))
    assert.equal(oom, "browser_exited_oom")
    assert.equal(browserRestartingNotice(oom), "The browser ran out of memory and is restarting…")
  })
}

test("row 548: other browser_unavailable messages still read as unavailable", () => {
  assert.equal(browserFailureReason(new Error("failed with browser_unavailable: MP-11: user browser controller is stopped")), "browser_unavailable")
  assert.equal(browserFailureReason(wrapped("MP-08: the browser was lost somewhere else")), "browser_unavailable")
})
