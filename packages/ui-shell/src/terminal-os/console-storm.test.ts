// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"
import { emitBrowserDiagnostic } from "../kernel-browser/diagnostics.js"
import { reportBackgroundReadError, reportUiError } from "./ui-error.js"

test("Row 1467: emitBrowserDiagnostic dispatches DOM CustomEvent silently by default and only logs console.debug when trace flag is enabled", t => {
  const debugSpy = t.mock.method(console, "debug", () => {})
  const backing = new Map<string, string>()
  const fakeStorage = {
    getItem: (k: string) => backing.get(k) ?? null,
    setItem: (k: string, v: string) => { backing.set(k, v) },
    removeItem: (k: string) => { backing.delete(k) },
  }

  let dispatched = 0
  const container = {
    ownerDocument: {
      defaultView: {
        localStorage: fakeStorage,
        CustomEvent: class FakeCustomEvent {
          constructor(public readonly type: string, public readonly init?: { detail?: unknown }) {}
        },
      },
    },
    dispatchEvent(ev: { type: string }) {
      if (ev.type === "chariox-browser-diagnostic") dispatched += 1
      return true
    },
  } as unknown as HTMLElement

  // Simulate 500 rapid Mirror v2 apply_* timing samples (~50 frames).
  for (let i = 0; i < 500; i += 1) {
    emitBrowserDiagnostic(container, { stage: "apply_present", reason: "timing", elapsed_ms: i, wire: 2, duration_ms: 1 })
  }
  assert.equal(dispatched, 500, "all 500 DOM CustomEvents still dispatch to listeners/probes")
  assert.equal(debugSpy.mock.callCount(), 0, "default mode must emit 0 console.debug lines for Mirror timing diagnostics")

  // Opt-in developer trace flag re-enables console.debug output.
  backing.set("chariox.debug.browser-diagnostic", "1")
  emitBrowserDiagnostic(container, { stage: "mirror_first_paint", reason: "painted", elapsed_ms: 42, wire: 2 })
  assert.equal(debugSpy.mock.callCount(), 1, "explicit trace flag enables browser-diagnostic console.debug")
})

test("Row 1467: reportUiError and reportBackgroundReadError cap repeated identical errors within a burst window", t => {
  const errorSpy = t.mock.method(console, "error", () => {})
  const debugSpy = t.mock.method(console, "debug", () => {})

  for (let i = 0; i < 500; i += 1) {
    reportUiError("row1467-burst-error", new Error("repeated failure"))
    reportBackgroundReadError("row1467-burst-bg", new Error("kernel request timed out"))
  }

  assert.ok(errorSpy.mock.callCount() >= 1 && errorSpy.mock.callCount() <= 3, `expected <= 3 error logs in burst, got ${errorSpy.mock.callCount()}`)
  assert.ok(debugSpy.mock.callCount() >= 1 && debugSpy.mock.callCount() <= 3, `expected <= 3 debug logs in burst, got ${debugSpy.mock.callCount()}`)

  // A distinct scope/message still logs immediately without being blocked by another scope's burst.
  const before = errorSpy.mock.callCount()
  reportUiError("row1467-distinct-error", new Error("fresh actionable failure"))
  assert.equal(errorSpy.mock.callCount(), before + 1, "distinct errors are never suppressed by another scope's burst")
})
