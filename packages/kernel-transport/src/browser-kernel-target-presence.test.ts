// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import assert from "node:assert/strict"
import test from "node:test"

import { isKernelTargetAway } from "./kernel-target-away.js"
import { KernelTargetPresence } from "./browser-kernel-target-presence.js"
import { PacedQuestion } from "./browser-kernel-target-pacing.js"

const notOnline = () => new Error("Selected relay kernel target is not online; next: start it")

test("nothing is held while the target has not been seen away", async () => {
  let probes = 0
  const presence = new KernelTargetPresence({ probe: async () => { probes += 1 } })
  await presence.admit()
  presence.note("kernel websocket closed (1006)")
  await presence.admit()
  assert.equal(probes, 0)
})

test("connects wait for the Cloud to report the target online again", async () => {
  let now = 0
  let online = false
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { if (!online) throw notOnline() } })
  presence.note("target daemon disconnected from relay")
  for (now = 500; now < 20_000; now += 3_000) await assert.rejects(presence.admit(), /not online/)
  online = true
  await presence.admit()
  presence.noteConnected()
  online = false
  await presence.admit()
})

test("an online answer straight after the kernel left is stale until it was seen offline", async () => {
  let now = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => {} })
  presence.note("target daemon is not connected to relay (code=target_not_connected retryable=true)")
  for (now = 700; now < 4_000; now += 1_200) await assert.rejects(presence.admit(), /not connected/)
  now = 4_100
  await presence.admit()
})

test("a Cloud failure does not hold the relay", async () => {
  const presence = new KernelTargetPresence({ probe: async () => { throw new Error("Cloud request failed") } })
  presence.note("target daemon disconnected from relay")
  assert.equal(await presence.admit(), "probe-failed", "the connect that proceeds while away says why")
})

test("a connect let through on the lag clock and refused again holds a full lag window", async () => {
  let now = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => {} })
  presence.note("target daemon disconnected from relay")
  now = 4_100
  assert.equal(await presence.admit(), "lag-elapsed")
  presence.note("target daemon is not connected to relay (code=target_not_connected retryable=true)")
  let sockets = 0
  for (now = 4_200; now < 45_000; now += 1_300) {
    try { await presence.admit(); sockets += 1; presence.note("target daemon is not connected to relay") } catch { /* held */ }
  }
  assert.ok(sockets <= 10, `${sockets} refused sockets in 41 s of a kernel that stays away`)
})

test("a kernel that stays offline costs the Cloud a handful of probes, however often the connect loops ask", async () => {
  let now = 0
  let probes = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { probes += 1; throw notOnline() } })
  presence.note("target daemon disconnected from relay")
  // Four loops (the event reconnect, the link reconnect, ...) ask a few times a second for 100 s.
  for (now = 250; now < 100_000; now += 250) await assert.rejects(presence.admit(), /not online/)
  assert.ok(probes <= 12, `${probes} Cloud probes in 100 s for one offline kernel`)
  assert.ok(probes >= 6, "the probe still repeats, slowly, so the kernel is found again")
})

test("the probe pace restarts when the kernel is back, and again when it leaves", async () => {
  let now = 0
  let online = false
  let probes = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { probes += 1; if (!online) throw notOnline() } })
  presence.note("target daemon disconnected from relay")
  for (now = 250; now < 40_000; now += 250) await assert.rejects(presence.admit(), /not online/)
  online = true
  for (now = 55_000; ; now += 250) { try { await presence.admit(); break } catch { /* still held */ } }
  assert.ok(now <= 55_000 + 15_000, "the first probe after the backoff finds the kernel online again")
  presence.noteConnected()
  online = false
  presence.note("target daemon disconnected from relay")
  const before = probes
  now += 250
  await assert.rejects(presence.admit(), /not online/)
  assert.equal(probes, before + 1, "a new departure is probed at once")
})

test("a kernel that left for a hot reload is asked through the relay at once, for ten seconds", async () => {
  let now = 0
  let probes = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { probes += 1 } })
  presence.note("target daemon disconnected from relay", true)
  for (now = 250; now < 10_000; now += 250) {
    assert.equal(await presence.admit(), "kernel-reload")
    // The relay refuses the connect until the new program is back; that keeps the fast pace.
    presence.note("target daemon is not connected to relay")
  }
  assert.equal(probes, 0)
  // Then as for any kernel that is away: the Cloud is asked again.
  now = 10_000
  assert.equal(await presence.admit(), "lag-elapsed")
  assert.equal(probes, 1)
})

test("a connect let through on the lag clock and refused again is held for longer each time, up to a cap", async () => {
  let now = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => {} })
  presence.note("target daemon is not connected to relay")
  now = 4_100
  await presence.admit()
  presence.note("target daemon is not connected to relay")
  now = 8_000
  await assert.rejects(presence.admit(), /not connected/)
  now = 12_300
  await presence.admit()
  presence.note("target daemon is not connected to relay")
  now = 12_300 + 12_000
  await assert.rejects(presence.admit(), /not connected/)
  now = 12_300 + 16_500
  await presence.admit()
  for (let round = 0; round < 6; round += 1) {
    presence.note("target daemon is not connected to relay")
    now += 32_100
    await presence.admit()
  }
  presence.note("target daemon is not connected to relay")
  now += 31_000
  await assert.rejects(presence.admit(), /not connected/)
  now += 1_100
  await presence.admit()
})

test("the cloud grant path is told which target is away until a connection is made", () => {
  const presence = new KernelTargetPresence({ probe: async () => {}, targetRef: () => "kernel-away-1" })
  presence.note("kernel websocket closed (1006)")
  assert.equal(isKernelTargetAway("kernel-away-1"), false)
  presence.note("target daemon is not connected to relay")
  assert.equal(isKernelTargetAway("kernel-away-1"), true)
  presence.noteConnected()
  assert.equal(isKernelTargetAway("kernel-away-1"), false)
})

// The owner's killed kernel: the Cloud went on reporting it online for about 30 s, so every probe succeeded, and every command
// queued behind the dead link asked again. The page posted 127 bootstraps in 33 s.
test("a Cloud that still reports the dead kernel online is asked once per pause, however many commands ask", async () => {
  let now = 0
  let probes = 0
  const presence = new KernelTargetPresence({ nowMs: () => now, probe: async () => { probes += 1 } })
  presence.note("target daemon disconnected from relay")
  // Five queued commands ask every 250 ms for 33 s; a connect the lag clock lets through is refused by the relay again.
  for (now = 250; now < 33_000; now += 250) {
    for (let command = 0; command < 5; command += 1) {
      try { await presence.admit(); presence.note("target daemon is not connected to relay") } catch { /* held */ }
    }
  }
  assert.ok(probes <= 4, `${probes} Cloud probes in 33 s for one dead kernel the Cloud still reports online`)
  assert.ok(probes >= 3, "the probe still repeats, so the kernel is noticed when the Cloud drops it")
})

test("the clients of a page share one answer from the Cloud about their kernel", async () => {
  let now = 0
  const asked = { first: 0, second: 0 }
  const answers = new PacedQuestion(() => now)
  const first = new KernelTargetPresence({ nowMs: () => now, answers, probe: async () => { asked.first += 1 } })
  const second = new KernelTargetPresence({ nowMs: () => now, answers, probe: async () => { asked.second += 1 } })
  first.note("target daemon disconnected from relay")
  second.note("target daemon disconnected from relay")
  for (now = 250; now < 33_000; now += 250) {
    for (const presence of [first, second]) { try { await presence.admit(); presence.note("target daemon is not connected to relay") } catch { /* held */ } }
  }
  assert.ok(asked.first + asked.second <= 4, `${asked.first + asked.second} probes from two clients in 33 s`)
})

test("an answer the Cloud gave one client is every client's answer while it stands, and a kernel back after it still gets through", async () => {
  let now = 0
  let online = false
  let probes = 0
  const answers = new PacedQuestion(() => now)
  const probe = async () => { probes += 1; if (!online) throw notOnline() }
  const first = new KernelTargetPresence({ nowMs: () => now, answers, probe })
  const second = new KernelTargetPresence({ nowMs: () => now, answers, probe })
  first.note("target daemon disconnected from relay")
  second.note("target daemon disconnected from relay")
  await assert.rejects(first.admit(), /not online/)
  now = 100
  await assert.rejects(second.admit(), /not online/, "the second client hears the refusal the first one got")
  assert.equal(probes, 1)
  online = true
  for (now = 200; ; now += 250) { try { await second.admit(); break } catch { /* the refusal's pause is still running */ } }
  assert.ok(now <= 1_200, `the kernel was found again ${now} ms after it returned`)
  first.noteConnected()
  online = false
  first.note("target daemon disconnected from relay")
  const before = probes
  await assert.rejects(first.admit(), /not online/)
  assert.equal(probes, before + 1, "a new departure after a connect is asked about at once")
})

test("a stale in-flight probe settling after forget() cannot poison cached answers or join a post-forget caller", async () => {
  let now = 0
  let probes = 0
  let rejectStale!: (error: Error) => void
  const answers = new PacedQuestion(() => now)

  const staleAsk = answers.ask(() => {
    probes += 1
    return new Promise<void>((_, reject) => { rejectStale = reject })
  })
  assert.equal(probes, 1)

  // Kernel reconnects while the old Cloud probe is still in flight.
  answers.forget()

  // A new departure right after forget() must NOT join the stale pre-forget promise.
  const freshAsk = answers.ask(async () => { probes += 1 })
  assert.equal(probes, 2, "post-forget caller starts a fresh probe instead of joining the stale in-flight one")
  await freshAsk

  // Now the stale pre-forget probe rejects: it must not overwrite the fresh answer or bump refusals.
  rejectStale(notOnline())
  await assert.rejects(staleAsk, /not online/)

  // Within the fresh answer's window, the cached positive answer stands (not overwritten by stale refusal).
  now = 1_000
  await answers.ask(async () => { probes += 1; throw new Error("should use cached fresh answer") })
  assert.equal(probes, 2)

  // After forget() + stale refusal settled earlier, a new failure starts at refusal #1 (no stale backoff).
  answers.forget()
  await assert.rejects(answers.ask(async () => { probes += 1; throw notOnline() }), /not online/)
  assert.equal(probes, 3)
})
