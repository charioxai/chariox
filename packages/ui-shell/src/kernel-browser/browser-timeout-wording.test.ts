// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { browserFailureReason } from "./diagnostics.js"
import { browserActionFailure, browserMacosKeychainNotice, isMacosKeychainNotice } from "./failure-wording.js"

// kernel-browser-error-label.mjs names up to three waiting callers of a timed-out browser request, joined by " < ".
const kernelTimeout = (callers: string) => Object.assign(
  new Error(`local transport \`kernel_browser\` failed: browser controller \`host.browser\` failed with kernel_browser_failed: MD-2: host browser operation failed; refresh state or check host browser readiness (Error browser_cdp_timeout Page.navigate ${callers}) (code=local_transport_error retryable=true)`),
  { code: "local_transport_error" })
const said = (error: Error) => browserActionFailure(error, browserFailureReason(error), "The browser action failed.")

test("a browser that answers too late is never called an interrupted connection", () => {
  for (const callers of ["kernel-browser-host.mjs:2561:30", "browser-controller-compatibility.mjs:66:35 < kernel-browser-host.mjs:2561:30", "browser-controller-compatibility.mjs:66:35 < kernel-browser-host.mjs:2561:30 < kernel-browser-host.mjs:3057:22"])
    assert.equal(said(kernelTimeout(callers)), "The browser action failed because the browser took too long to answer. Try again, or close and reopen Browser.")
})

test("a real interruption keeps its own message", () => {
  assert.equal(said(Object.assign(new Error("link lost"), { code: "local_transport_error" })), "The browser action failed because the connection to the machine was interrupted. Try again, or close and reopen Browser.")
})

test("row 2647: macOS keychain wait names the machine, never says on this Mac, and includes no code or command", () => {
  const err = Object.assign(
    new Error("local transport `kernel_browser` failed: browser controller `host.browser` failed with browser_macos_keychain_waiting: Studio Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself."),
    { code: "local_transport_error" },
  )
  const named = browserMacosKeychainNotice(browserFailureReason(err), "Miguel's Mac")
  assert.equal(named, "Miguel's Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
  assert.equal(isMacosKeychainNotice(named), true)
  assert.doesNotMatch(named!, /on this Mac|browser_|MP-|MD-|SecurityAgent|--use-mock/i)

  const unnamed = browserMacosKeychainNotice(browserFailureReason(err))
  assert.equal(unnamed, "That Mac is showing a keychain question on its own screen. Answer it there and this page opens by itself.")
  assert.equal(isMacosKeychainNotice(unnamed), true)
  assert.doesNotMatch(unnamed!, /on this Mac/i)
})
