// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { pageRuntimeState } from "./page-runtime-state.js"

test("independently evaluated bundles reuse page owners", async () => {
  const second = await import(`${new URL("page-runtime-state.js", import.meta.url).href}?document-bundle`)
  const first = pageRuntimeState("test-owner", () => ({ value: 1 }))
  assert.equal(second.pageRuntimeState("test-owner", () => ({ value: 2 })), first)
  assert.equal(Object.getOwnPropertyDescriptor(globalThis, Symbol.for("chariox.page.test-owner"))?.enumerable, false)
})

test("errors from an early transport retain their structured classification in the renderer bundle", async () => {
  const first = await import("./browser-kernel-errors.js")
  const second = await import(`${new URL("browser-kernel-errors.js", import.meta.url).href}?document-bundle`)
  const missing = new second.BrowserKernelRequestError({ code: "attachment_not_found", message: "attachment expired" })
  assert.ok(first.isAttachmentNotFoundError(missing))
  const isolation = new second.BrowserKernelRequestError({ code: "managed_provider_isolation", message: "denied" })
  assert.ok(first.isManagedProviderIsolationError(isolation))
})

test("Cloud error presentation recognizes errors from either addressed bundle", async () => {
  const first = await import("./errors.js")
  const second = await import(`${new URL("./errors.js", import.meta.url).href}?document-bundle`)
  assert.ok(new second.BrowserMutationError("denied", {}, 401) instanceof first.BrowserMutationError)
  assert.ok(new second.BrowserRequestError("busy", {}, 429) instanceof first.BrowserRequestError)
  assert.ok(new second.BrowserEdgeAuthError(false) instanceof first.BrowserEdgeAuthError)
  assert.ok(new second.BrowserNetworkError("/public", null) instanceof first.BrowserNetworkError)
})
