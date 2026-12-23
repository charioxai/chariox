// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import type { OutlineKernel } from "../navigator/outline.js"
import { elapsedAgo, environmentKernels, fileSizeText, importFailureText, importRowText, setupStateText, updatingText } from "./project-environment-text.js"

const kernel = (id: string, connectivity: OutlineKernel["connectivity"], projectIds: readonly string[]) => ({ id, name: id, connectivity, projects: projectIds.map(project => ({ id: project, name: project, pinned: false, rooms: [] })) }) as unknown as OutlineKernel

test("only connected kernels of protocol 1014 or newer that hold the Project are offered", () => {
  const kernels = [
    kernel("a", { state: "connected", protocol: 1014 }, ["p1"]),
    kernel("old", { state: "connected", protocol: 973 }, ["p1"]),
    kernel("unknown", { state: "connected", protocol: null }, ["p1"]),
    kernel("away", { state: "reconnecting", reason: "x" }, ["p1"]),
    kernel("other", { state: "connected", protocol: 1015 }, ["p2"]),
    kernel("b", { state: "connected", protocol: 1015 }, ["p2", "p1"]),
  ]
  assert.deepEqual(environmentKernels(kernels, "p1").map(entry => entry.id), ["a", "b"])
})

test("setup state reads as the toolbar words", () => {
  const now = 10 * 24 * 3_600_000
  assert.equal(setupStateText({ state: "notRun" }, now), "Setup not run")
  assert.equal(setupStateText({ state: "running", operationId: "o", startedAtMs: 0 }, now), "Running")
  assert.equal(setupStateText({ state: "ok", operationId: "o", endedAtMs: now - 3 * 3_600_000 }, now), "Setup ran 3 h ago")
  assert.equal(setupStateText({ state: "failed", operationId: "o", endedAtMs: now - 12 * 60_000, exitCode: 1, reason: null }, now), "Setup failed 12 min ago")
  assert.equal(setupStateText({ state: "cancelled", operationId: "o", endedAtMs: now - 2 * 24 * 3_600_000 }, now), "Setup cancelled 2 d ago")
  assert.equal(elapsedAgo(now - 5_000, now), "just now")
})

test("file sizes read as the mocks do", () => {
  assert.deepEqual([310, 1200, 2800, 999_960, 4_500_000].map(fileSizeText), ["310 B", "1.2 KB", "2.8 KB", "1.0 MB", "4.5 MB"])
})

test("an Import reads as Updating from, with the rows finished so far", () => {
  const entry = (state: "pending" | "importing" | "imported" | "failed") => ({ kind: "secret" as const, name: "T", state, reason: null })
  const transfer = { operationId: "o", projectId: "p", checkoutPath: "/w", kind: "import" as const, state: "running" as const, startedAtMs: 1, endedAtMs: null, exitCode: null, reason: null, updates: 0, outputTail: "", sourceLabel: "Owner's Mac", entries: [entry("imported"), entry("failed"), entry("importing"), entry("pending")] }
  assert.equal(updatingText(transfer), "Updating from Owner's Mac · 2 of 4")
  assert.equal(updatingText({ ...transfer, entries: [] }), "Updating from Owner's Mac")
  assert.equal(updatingText({ ...transfer, state: "succeeded" }), null)
  assert.equal(updatingText({ ...transfer, kind: "setup" }), null)
  assert.equal(updatingText(null), null)
  assert.equal(updatingText({ ...transfer, sourceLabel: null, entries: [] }, "Owner's Mac"), "Updating from Owner's Mac", "the chosen name stands in until the kernel names its source")
  assert.equal(updatingText({ ...transfer, sourceLabel: null, entries: [] }), "Updating from another machine")
})

test("an Update that could not reach its source says why in the toolbar, and only then", () => {
  const failed = { operationId: "o", projectId: "p", checkoutPath: "/w", kind: "import" as const, state: "failed" as const, startedAtMs: 1, endedAtMs: 2, exitCode: null, reason: "Source offline", updates: 0, outputTail: "", sourceLabel: null, entries: [] }
  assert.equal(importFailureText(failed), "Source offline")
  assert.equal(importFailureText({ ...failed, reason: null }), "Update failed")
  assert.equal(importFailureText({ ...failed, entries: [{ kind: "file", name: "x", state: "failed", reason: "Source offline" }] }), null, "failed rows speak for themselves")
  assert.equal(importFailureText({ ...failed, state: "succeeded" }), null)
  assert.equal(importFailureText(null), null)
})

test("a row says what the last Import did to it, and a row it did not touch says nothing", () => {
  const transfer = { operationId: "o", projectId: "p", checkoutPath: "/w", kind: "import" as const, state: "failed" as const, startedAtMs: 1, endedAtMs: 2, exitCode: null, reason: null, updates: 0, outputTail: "", sourceLabel: "Mac",
    entries: [{ kind: "secret" as const, name: "A", state: "importing" as const, reason: null }, { kind: "secret" as const, name: "B", state: "imported" as const, reason: null }, { kind: "file" as const, name: "B", state: "failed" as const, reason: "Source offline" }] }
  const running = { ...transfer, state: "running" as const, endedAtMs: null }
  assert.deepEqual(importRowText(running, { kind: "secret", name: "A" }), { text: "Importing from Mac", problem: false })
  assert.deepEqual(importRowText({ ...running, sourceLabel: null }, { kind: "secret", name: "A" }, "The Mac"), { text: "Importing from The Mac", problem: false })
  assert.deepEqual(importRowText(transfer, { kind: "secret", name: "B" }), { text: "Imported from Mac", problem: false })
  assert.deepEqual(importRowText(transfer, { kind: "file", name: "B" }), { text: "Source offline", problem: true })
  assert.equal(importRowText(transfer, { kind: "file", name: "C" }), null)
  assert.equal(importRowText(null, { kind: "file", name: "C" }), null)
})

test("rows an ended Import never finished stop claiming progress", () => {
  const ended = { operationId: "o", projectId: "p", checkoutPath: "/w", kind: "import" as const, startedAtMs: 1, endedAtMs: 2, exitCode: null, updates: 0, outputTail: "", sourceLabel: "Mac",
    entries: [{ kind: "secret" as const, name: "A", state: "pending" as const, reason: null }, { kind: "file" as const, name: "B", state: "importing" as const, reason: null }, { kind: "secret" as const, name: "C", state: "imported" as const, reason: null }] }
  const cancelled = { ...ended, state: "cancelled" as const, reason: null }
  assert.equal(importRowText(cancelled, { kind: "secret", name: "A" }), null)
  assert.equal(importRowText(cancelled, { kind: "file", name: "B" }), null)
  assert.deepEqual(importRowText(cancelled, { kind: "secret", name: "C" }), { text: "Imported from Mac", problem: false })
  const failed = { ...ended, state: "failed" as const, reason: "Source went offline" }
  assert.deepEqual(importRowText(failed, { kind: "secret", name: "A" }), { text: "Source went offline", problem: true })
  assert.deepEqual(importRowText({ ...failed, reason: null }, { kind: "file", name: "B" }), { text: "Import failed", problem: true })
})
