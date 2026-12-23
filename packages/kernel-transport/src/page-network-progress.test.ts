// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { notePageFrameBytes, notePageNetworkProgress, pageNetworkProgressAt } from "./page-network-progress.js"

test("a heartbeat is not transfer progress, a chunk or a large answer is", () => {
  notePageNetworkProgress(-Infinity)
  notePageFrameBytes("x".repeat(400))
  assert.equal(pageNetworkProgressAt(), -Infinity, "a kernel heartbeat every few seconds must not keep a stuck boot waiting")
  notePageFrameBytes(new ArrayBuffer(10))
  assert.equal(pageNetworkProgressAt(), -Infinity)
  notePageFrameBytes("x".repeat(16 * 1024))
  assert.ok(pageNetworkProgressAt() > -Infinity)
  notePageNetworkProgress(-Infinity)
  notePageFrameBytes(new ArrayBuffer(8 * 1024))
  assert.ok(pageNetworkProgressAt() > -Infinity)
})

test("typed array views and Blobs count as transfer progress and NaN timestamps are ignored", () => {
  notePageNetworkProgress(-Infinity)
  notePageFrameBytes(new Uint8Array(256))
  assert.equal(pageNetworkProgressAt(), -Infinity)
  notePageFrameBytes(new Uint8Array(2048))
  assert.ok(pageNetworkProgressAt() > -Infinity, "Uint8Array frames record transfer progress")

  notePageNetworkProgress(-Infinity)
  notePageFrameBytes(new Blob([new Uint8Array(2048)]))
  assert.ok(pageNetworkProgressAt() > -Infinity, "Blob frames record transfer progress")

  const before = pageNetworkProgressAt()
  notePageNetworkProgress(Number.NaN)
  assert.equal(pageNetworkProgressAt(), before, "NaN timestamp never overwrites progress")
})
