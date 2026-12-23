// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { BrowserKernelRequestError } from "./browser-kernel-errors.js"
import { userDomainRefusalReasons } from "./user-domain-refusal.js"
for (const reason of userDomainRefusalReasons) test("kernel refusal survives browser projection: " + reason, () => {
  const error = new BrowserKernelRequestError({message:"User-domain request refused",code:"user_domain_"+reason,retryable:false})
  assert.equal(error.refusalReason, reason)
  assert.equal(error.retryable, false)
})
test("page messages and unknown response codes cannot impersonate kernel refusals", () => {
  for (const code of ["local_transport_error", "kernel_browser_failed", "user_domain_internal"]) {
    assert.equal(new BrowserKernelRequestError({message:"user_domain_not_granted",code,retryable:false}).refusalReason,null)
  }
})
