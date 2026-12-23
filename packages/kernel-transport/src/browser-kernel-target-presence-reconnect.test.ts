// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"
import { KernelTargetPresence } from "./browser-kernel-target-presence.js"

const notOnline = () => new Error("Selected relay kernel target is not online; next: start it")

test("noteConnected while admit() probe is in flight returns null without corrupting lag backoff", async () => {
  let now = 5_000
  let resolveFirst!: () => void
  let probes = 0
  const presence = new KernelTargetPresence({
    nowMs: () => now,
    probe: () => {
      probes += 1
      if (probes === 1) return new Promise<void>(resolve => { resolveFirst = resolve })
      return Promise.resolve()
    },
  })

  presence.note("target daemon disconnected from relay")
  const pending = presence.admit()
  presence.noteConnected()
  resolveFirst()
  assert.equal(await pending, null, "admit() after noteConnected() resolves null instead of lag-elapsed")

  // A subsequent departure must start at the initial 4s lag hold (lagRefusals === 0), not doubled to 8s.
  presence.note("target daemon disconnected from relay")
  now += 4_100
  assert.equal(await presence.admit(), "lag-elapsed", "lag hold was not doubled by the pre-reconnect admit()")
})

test("noteConnected while admit() probe is in flight resets offlineSeen and ignores stale rejection", async () => {
  let now = 1_000
  let rejectProbe!: (error: Error) => void
  let probes = 0
  const presence = new KernelTargetPresence({
    nowMs: () => now,
    probe: () => {
      probes += 1
      if (probes === 1) return new Promise<void>((_, reject) => { rejectProbe = reject })
      return Promise.resolve()
    },
  })

  presence.note("target daemon disconnected from relay")
  const stale = presence.admit()
  presence.noteConnected()
  rejectProbe(notOnline())
  assert.equal(await stale, null, "stale rejection after noteConnected() returns null instead of throwing")

  // A new departure right after reconnect must still enforce the 4s lag clock (offlineSeen was not poisoned true).
  presence.note("target daemon disconnected from relay")
  now += 1_000
  await assert.rejects(presence.admit(), /not connected/, "fresh departure holds for lag window instead of treating stale offlineSeen as current")
})
