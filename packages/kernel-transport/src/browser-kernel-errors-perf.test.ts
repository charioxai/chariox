// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { isManagedProviderIsolationError, transportLogLevel } from "./browser-kernel-errors.js"

test("browser-kernel-errors avoids regex checks on exact closed-socket messages and empty errors", () => {
  const originalTest = RegExp.prototype.test
  let regexCalls = 0
  RegExp.prototype.test = function (this: RegExp, input: string) {
    regexCalls += 1
    return originalTest.call(this, input)
  }

  try {
    assert.equal(transportLogLevel("warn", { message: "kernel client closed" }), "debug")
    assert.equal(transportLogLevel("warn", { message: "kernel did not answer on the control socket" }), "debug")
    assert.equal(transportLogLevel("info", { message: "kernel client closed" }), "info")
    assert.equal(isManagedProviderIsolationError(""), false)
    assert.equal(isManagedProviderIsolationError(null), false)
    assert.equal(regexCalls, 0)
  } finally {
    RegExp.prototype.test = originalTest
  }

  assert.equal(isManagedProviderIsolationError("code=managed_provider_isolation"), true)
  assert.equal(isManagedProviderIsolationError("local transport managed_provider_isolation failed (local_transport_error)"), true)
})
