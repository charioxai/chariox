// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { BandKeyOutbox, inputNotice, interruptionNotice, queueableRefusal } from "./band-key-outbox.js"

test("MP-08/MP-10 keys typed while the band display reconnects keep their order", () => {
  let now = 1000
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 4 })
  assert.equal(outbox.push({ kind: "text", text: "a" }), true)
  assert.equal(outbox.push({ kind: "key", key: "Backspace" }), true)
  assert.equal(outbox.push({ kind: "text", text: "b" }), true)
  assert.deepEqual(outbox.drain(), [{ kind: "text", text: "a" }, { kind: "key", key: "Backspace" }, { kind: "text", text: "b" }])
  assert.deepEqual(outbox.drain(), [])
})

test("MP-08/MP-10 keys, clicks and drags wait; a click with no frame to aim at and the wheel do not", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 4 })
  assert.equal(outbox.push({ kind: "click", x: 1, y: 2 }), false, "no frame to aim at yet")
  assert.equal(outbox.push({ kind: "scroll", x: 1, y: 2, delta_x: 0, delta_y: 5 }), false)
  assert.deepEqual(outbox.drain(), [])
})

test("MP-08/MP-10 a key older than the bound, or beyond the count bound, is discarded (oldest first)", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 3 })
  outbox.push({ kind: "text", text: "old" })
  now = 20_000
  for (const text of ["1", "2", "3", "4"]) outbox.push({ kind: "text", text })
  assert.deepEqual(outbox.drain(), [{ kind: "text", text: "2" }, { kind: "text", text: "3" }, { kind: "text", text: "4" }])
})

test("MP-08/MP-10 BROWSER-UX-14 a click taken while the band reconnects replays before the keys typed after it", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 8 })
  assert.equal(outbox.push({ kind: "click", x: 520, y: 63 }, "1280x87"), true)
  assert.equal(outbox.push({ kind: "key", key: "ctrl+a" }), true)
  assert.equal(outbox.push({ kind: "text", text: "u" }), true)
  assert.deepEqual(outbox.drain("1280x87"), [{ kind: "click", x: 520, y: 63 }, { kind: "key", key: "ctrl+a" }, { kind: "text", text: "u" }])
})

test("MP-08/MP-10 BROWSER-UX-14 a click aimed at another band size, or too old, is dropped with the keys typed after it", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  outbox.push({ kind: "text", text: "kept" })
  outbox.push({ kind: "click", x: 520, y: 63 }, "1280x87")
  outbox.push({ kind: "text", text: "for the omnibox" })
  assert.deepEqual(outbox.drain("1100x60"), [{ kind: "text", text: "kept" }], "another band height: the focus the click meant to set never happened")
  outbox.push({ kind: "click", x: 520, y: 63 }, "1280x87")
  outbox.push({ kind: "text", text: "late" })
  now = 2500
  assert.deepEqual(outbox.drain("1280x87"), [], "a click replayed seconds late would surprise the person")
  outbox.push({ kind: "click", x: 520, y: 63 }, "1280x87")
  outbox.push({ kind: "text", text: "again" })
  assert.deepEqual(outbox.drain("1280x87"), [{ kind: "click", x: 520, y: 63 }, { kind: "text", text: "again" }], "a later click that survives re-aims the keys after it")
})

test("MP-08/MP-10 BROWSER-UX-14 held input counts as pending until the age bound passes", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8 })
  assert.equal(outbox.pending, false)
  outbox.push({ kind: "text", text: "a" })
  assert.equal(outbox.pending, true)
  now = 16_000
  assert.equal(outbox.pending, false, "a refusal that never clears does not hold the band for good")
})

test("MP-08/MP-10 keys typed after an evicted click are discarded, never released into the previous focus", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 3 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  for (const text of ["a", "b", "c"]) outbox.push({ kind: "text", text })
  assert.deepEqual(outbox.drain("1280x87"), [], "the click fell off the count bound: its keys go with it")
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  now = 16_000
  outbox.push({ kind: "text", text: "late" })
  assert.deepEqual(outbox.drain("1280x87"), [], "the click aged out: the key typed for its focus goes with it")
  outbox.push({ kind: "click", x: 9, y: 9 }, "1280x87")
  outbox.push({ kind: "text", text: "x" })
  assert.deepEqual(outbox.drain("1280x87"), [{ kind: "click", x: 9, y: 9 }, { kind: "text", text: "x" }], "a later surviving click sets a new aim")
})

test("MP-08/MP-10 only a retired Tab or epoch is worth waiting out; a denied shortcut stays denied", () => {
  assert.equal(queueableRefusal("user_domain_stale_epoch", { kind: "text", text: "a" }), true)
  assert.equal(queueableRefusal("user_domain_not_granted", { kind: "text", text: "a" }), true)
  assert.equal(queueableRefusal("user_domain_not_granted", { kind: "key", key: "o", modifiers: 2 }), false)
  assert.equal(queueableRefusal("user_domain_not_granted", { kind: "key", key: "Enter" }), true)
  assert.equal(queueableRefusal("browser_cdp_timeout", { kind: "text", text: "a" }), false)
  assert.equal(queueableRefusal("user_domain_stale_reference", { kind: "click", x: 520, y: 63 }), true, "a band re-binding after a resize")
})

test("MP-08/MP-10 clear() forgets everything held for a replaced browser epoch", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 4 })
  outbox.push({ kind: "text", text: "a" })
  outbox.clear()
  assert.equal(outbox.pending, false)
  assert.deepEqual(outbox.drain(), [])
})

test("MP-08/MP-10 the barrier of an evicted click holds while nothing is queued, until a new click sets focus", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  now = 16_000
  assert.equal(outbox.pending, true, "ChromeBand.send routes the next key through push(), not straight to the previous focus")
  assert.equal(outbox.push({ kind: "text", text: "x" }), true)
  assert.deepEqual(outbox.drain("1280x87"), [], "the key typed for the gone click is discarded")
  assert.equal(outbox.pending, true, "a frame draining nothing does not lift the barrier")
  outbox.push({ kind: "click", x: 9, y: 9 }, "1280x87")
  assert.deepEqual(outbox.drain("1280x87"), [{ kind: "click", x: 9, y: 9 }])
  assert.equal(outbox.pending, false)
})

test("MP-08/MP-10 a click dropped by the drain (other geometry) keeps the barrier for the keys that follow", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 8 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  assert.deepEqual(outbox.drain("1100x60"), [])
  assert.equal(outbox.pending, true)
})

test("MP-08/MP-10 a refused click that is queued again keeps its original deadline", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  const click = { kind: "click" as const, x: 5, y: 5 }
  outbox.push(click, "1280x87")
  for (now = 500; now <= 1500; now += 500) {
    const [replayed] = outbox.drain("1280x87")
    assert.equal(replayed, click)
    outbox.push(replayed!, "1280x87") // refused again
  }
  now = 2100
  assert.deepEqual(outbox.drain("1280x87"), [], "retries never renew the two-second click limit")
})

test("MP-08/MP-10 a refused key that is queued again keeps its original lifetime", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8 })
  const key = { kind: "text" as const, text: "a" }
  outbox.push(key)
  now = 10_000
  outbox.push(outbox.drain()[0]!)
  now = 16_000
  assert.equal(outbox.pending, false, "ongoing refusals do not keep input alive past 15 s")
})

test("MP-08/MP-10 the interrupted-input notice clears on the next accepted input and not before", () => {
  const messages: string[] = []
  const notice = inputNotice(message => messages.push(message))
  notice.accepted()
  assert.deepEqual(messages, [], "nothing to clear")
  notice.failed("Browser input interrupted: kernel request timed out. Close and reopen Browser to retry.")
  notice.accepted(); notice.accepted()
  assert.deepEqual(messages, ["Browser input interrupted: kernel request timed out. Close and reopen Browser to retry.", ""])
})

test("MP-08/MP-10 the band owns its input notice across a rebind to another Tab", async () => {
  const { readFile } = await import("node:fs/promises")
  const source = await readFile(new URL("../../src/kernel-browser/ChromeBand.tsx", import.meta.url), "utf8")
  assert.match(source, /const notice = useRef\(inputNotice\(/, "a notice created inside the effect forgets what it showed when the Tab id changes")
})

test("MP-08/MP-10 a band display interruption that heals within the grace stays silent; one that lasts is told and cleared on recovery", async () => {
  const shown: string[] = [], notice = interruptionNotice(message => shown.push(message), 40)
  notice.raised("a"); await new Promise(resolve => setTimeout(resolve, 10)); notice.healed()
  await new Promise(resolve => setTimeout(resolve, 60))
  assert.deepEqual(shown, [], "a reconnect that healed in time is never shown")
  notice.raised("b"); notice.raised("c"); await new Promise(resolve => setTimeout(resolve, 70))
  assert.deepEqual(shown, ["c"], "a lasting interruption is told once, with the latest reason")
  notice.raised("d"); await new Promise(resolve => setTimeout(resolve, 70))
  assert.deepEqual(shown, ["c"], "no second message while one is shown")
  notice.healed(); assert.deepEqual(shown, ["c", ""], "recovery clears it")
})

// browserperf r2: a live resize re-binds the band at another width while the person clicks the address bar.
test("MP-08/MP-10 a click held across a resize re-bind lands on the same toolbar control at the new width", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  outbox.push({ kind: "click", x: 520, y: 63 }, "1280x87"); outbox.push({ kind: "key", key: "a", modifiers: 2 }); outbox.push({ kind: "text", text: "en.wikipedia.org" })
  assert.deepEqual(outbox.drain("1142x87"), [{ kind: "click", x: 520, y: 63 }, { kind: "key", key: "a", modifiers: 2 }, { kind: "text", text: "en.wikipedia.org" }], "the omnibox keeps its left part in place")
  outbox.push({ kind: "click", x: 1260, y: 63 }, "1280x87")
  assert.deepEqual(outbox.drain("1142x87"), [{ kind: "click", x: 1122, y: 63 }], "the menu button stays anchored to the right edge")
  outbox.push({ kind: "click", x: 700, y: 63 }, "1280x87"); outbox.push({ kind: "text", text: "lost" })
  assert.deepEqual(outbox.drain("400x87"), [], "a control that no longer fits is not guessed")
})

// c#427 P2: Chrome's tabs shrink and grow with the window, so a Tab (or its close button) is anchored to neither edge.
test("MP-08/MP-10 a tab-strip click held across a width change is dropped with its keys, never replayed on another Tab", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  for (const x of [300, 1000]) {
    outbox.push({ kind: "click", x, y: 20 }, "1280x87"); outbox.push({ kind: "key", key: "w", modifiers: 2 })
    assert.deepEqual(outbox.drain("1142x87"), [], `tab strip at x=${x}`)
  }
  outbox.push({ kind: "click", x: 300, y: 20 }, "1280x87"); outbox.push({ kind: "text", text: "same width" })
  assert.deepEqual(outbox.drain("1280x87"), [{ kind: "click", x: 300, y: 20 }, { kind: "text", text: "same width" }], "the same band replays it unchanged")
  // A toolbar click that sat left of one band's middle and right of the other's is ambiguous too.
  outbox.push({ kind: "click", x: 600, y: 63 }, "1280x87"); outbox.push({ kind: "text", text: "lost" })
  assert.deepEqual(outbox.drain("1000x87"), [], "x=600 is left of 640 but right of 500")
  outbox.push({ kind: "click", x: 400, y: 63 }, "1280x87")
  assert.deepEqual(outbox.drain("1000x87"), [{ kind: "click", x: 400, y: 63 }], "left of both middles stays put")
})

// c#427 P2: a re-aimed click is a new input object; a refusal of it must keep the first click's deadline.
test("MP-08/MP-10 a re-aimed click that is refused again keeps its original deadline", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  outbox.push({ kind: "click", x: 1260, y: 63 }, "1280x87"); outbox.push({ kind: "text", text: "late" })
  now = 1900
  const [click, text] = outbox.drain("1142x87")
  assert.deepEqual(click, { kind: "click", x: 1122, y: 63 })
  // The band re-binds again and refuses both: they are held again, aimed at the band they were re-aimed for.
  assert.equal(outbox.push(click!, "1142x87"), true); assert.equal(outbox.push(text!), true)
  now = 3000
  assert.deepEqual(outbox.drain("1142x87"), [], "past 2000 ms from the first click: dropped with its keys")
  assert.equal(outbox.pending, true, "the keys after it stay fenced until a new click")
})

test("MP-08/MP-10 a click taken before the band's first frame goes out first, at that frame's size, then the keys typed after it", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8 })
  outbox.place(size => ({ kind: "click", x: size.width / 2, y: 63 }))
  assert.equal(outbox.pending, true)
  assert.equal(outbox.push({ kind: "key", key: "ctrl+a" }), true)
  assert.equal(outbox.push({ kind: "text", text: "u" }), true)
  assert.deepEqual(outbox.drain("1280x87"), [{ kind: "click", x: 640, y: 63 }, { kind: "key", key: "ctrl+a" }, { kind: "text", text: "u" }])
  outbox.place(() => null); outbox.push({ kind: "text", text: "v" })
  assert.deepEqual(outbox.drain("1280x87"), [], "a click that lands outside the band is dropped with the keys typed after it")
  outbox.place(size => ({ kind: "click", x: size.width / 2, y: 63 })); outbox.push({ kind: "text", text: "w" }); now = 2500
  assert.deepEqual(outbox.drain("1280x87"), [], "a click whose frame came too late is dropped with its keys")
})

// The person clicked a new field during a reconnect, the click was dropped, and they are still typing the word.
test("MP-08/MP-10 keys still being typed when the reconnect finishes never reach the earlier field", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  for (now = 200; now <= 2600; now += 200) outbox.push({ kind: "text", text: "p" })
  assert.deepEqual(outbox.drain("1280x87"), [], "the click is too old: it goes with the keys typed so far")
  for (; now <= 6000; now += 300) {
    assert.equal(outbox.pending, true, `still typing at ${now} ms`)
    outbox.push({ kind: "text", text: "w" })
    assert.deepEqual(outbox.drain("1280x87"), [], "frames that arrive meanwhile release nothing")
  }
  now += 1000
  assert.equal(outbox.pending, false, "typing paused: the next key goes to the field the person sees focused")
})

test("MP-08/MP-10 a pause while the band is still gone does not release the keys of a dropped click", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 2 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  for (const text of ["a", "b"]) outbox.push({ kind: "text", text }) // the click falls off the count bound
  now = 5000
  outbox.push({ kind: "text", text: "c" })
  assert.deepEqual(outbox.drain("1280x87"), [])
  now = 5900
  assert.equal(outbox.pending, true, "the pause counts from the band's return")
  now = 6000
  assert.equal(outbox.pending, false)
})

test("MP-08/MP-10 a second loss of the band restarts the pause of a dropped click", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  assert.deepEqual(outbox.drain("1100x60"), [], "the click is dropped and the band is back")
  now = 100
  outbox.away()
  now = 1200
  outbox.push({ kind: "text", text: "word" })
  assert.deepEqual(outbox.drain("1100x60"), [], "typed after a pause the person made without seeing the band")
  now = 2100
  assert.equal(outbox.pending, true, "the pause counts from the second return")
  now = 2200
  assert.equal(outbox.pending, false)
  outbox.push({ kind: "click", x: 5, y: 5 }, "1100x60")
  outbox.drain("1280x87")
  for (now = 2700; now < 17_200; now += 500) { outbox.away(); outbox.drain("1280x87"); assert.equal(outbox.pending, true, `at ${now} ms`) }
  now = 17_201
  assert.equal(outbox.pending, false, "a band that keeps failing still blocks no longer than the age bound")
})

test("MP-08/MP-10 typing without a pause is blocked no longer than the age bound", () => {
  let now = 0, blocked = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8 })
  outbox.push({ kind: "click", x: 5, y: 5 }, "1280x87")
  outbox.drain("1100x60")
  while (outbox.pending && now < 60_000) { outbox.push({ kind: "text", text: "k" }); blocked = now; now += 100 }
  assert.equal(blocked, 15_000)
})

// o#2900: every way to lose a click ends, so neither the band's keys nor its wheel are held for good.
test("MP-08/MP-10 Row 1449: the block of a lost click ends after each way to lose it", () => {
  let now = 1000
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 4, pointerMaxAgeMs: 2000 })
  // 1. A tab-strip click cannot be re-aimed at another width: the drain drops it with its keys.
  outbox.push({ kind: "click", x: 200, y: 20 }, "1280x88")
  outbox.push({ kind: "text", text: "a" })
  outbox.push({ kind: "key", key: "Enter" })
  assert.deepEqual(outbox.drain("900x88"), [])
  now += 1000
  assert.equal(outbox.pending, false)
  outbox.push({ kind: "key", key: "l", modifiers: 2 })
  assert.deepEqual(outbox.drain("900x88"), [{ kind: "key", key: "l", modifiers: 2 }], "a key of a later reconnect is not swallowed")
  // 2. The count bound, then the band comes back.
  outbox.push({ kind: "click", x: 100, y: 60 }, "900x88")
  for (const text of ["1", "2", "3", "4", "5"]) outbox.push({ kind: "text", text })
  assert.equal(outbox.pending, true)
  assert.deepEqual(outbox.drain("900x88"), [])
  now += 1000
  assert.equal(outbox.pending, false)
  // 3. The count bound, and the band never comes back.
  outbox.push({ kind: "click", x: 100, y: 60 }, "900x88")
  for (const text of ["x", "y", "z", "w"]) outbox.push({ kind: "text", text })
  assert.equal(outbox.pending, true)
  now += 15_001
  assert.equal(outbox.pending, false)
  // 4. The age bound drops the click and the keys that waited behind it.
  outbox.push({ kind: "click", x: 100, y: 60 }, "900x88")
  now += 5000
  outbox.push({ kind: "text", text: "k" })
  now += 10_001
  assert.deepEqual(outbox.drain("900x88"), [])
  now += 1000
  assert.equal(outbox.pending, false)
})

// Row 1549 (#434): under heavy load, a second display loss can reach outbox.away() more than QUIET_MS after the last key.
test("MP-08/MP-10 Row 1549 (#434): a delayed away() after a second display loss keeps the fence so resumed typing never leaks", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 256, pointerMaxAgeMs: 2000 })
  outbox.push({ kind: "click", x: 420, y: 63 }, "1280x87")
  now = 2128
  assert.deepEqual(outbox.drain("1280x87"), [], "first reconnect drops expired click")
  for (now = 2300; now <= 4605; now += 170) outbox.push({ kind: "text", text: "q" })
  // Second loss occurs at 4605; person pauses 1.5 s; away() arrives late (>1 s after 4605).
  now = 5700
  outbox.away()
  now = 6106
  for (let i = 0; i < 4; i += 1, now += 170) outbox.push({ kind: "text", text: "q" })
  now = 7021
  assert.deepEqual(outbox.drain("1280x87"), [], "keys typed during the second outage must not drain into the earlier field")
  now = 8021
  assert.equal(outbox.pending, false, "a pause after the second reconnect still lifts the fence")
})

const names = (inputs: { kind: string; text?: string; button?: string }[]) => inputs.map(input => input.text ?? input.button ?? input.kind)

test("MP-08/MP-10 Row 1549 (o#3652): refused input returns to its own place, whenever its refusal arrives", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  const click = { kind: "click", x: 520, y: 63 } as const, [a, b, c, d] = [..."abcd"].map(text => ({ kind: "text", text }) as const)
  for (const input of [click, a!, b!]) outbox.take(input) // sent at once
  now = 100
  outbox.push(c!)
  outbox.push(a!)
  outbox.push(d!)
  outbox.push(b!)
  outbox.push(click, "1280x87")
  assert.deepEqual(names(outbox.drain("1280x87")), ["click", "a", "b", "c", "d"])
})

test("MP-08/MP-10 Row 1549 (o#3652): a drain that stops at an input keeps the rest, in order and with its deadline", () => {
  let now = 0
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 8, pointerMaxAgeMs: 2000 })
  const stop = (input: { kind: string }) => input.kind === "click"
  outbox.push({ kind: "text", text: "a" })
  outbox.push({ kind: "click", x: 1260, y: 63 }, "1280x87")
  outbox.push({ kind: "text", text: "b" })
  outbox.push({ kind: "click", x: 1200, y: 63 }, "1280x87")
  outbox.push({ kind: "text", text: "c" })
  assert.deepEqual(names(outbox.drain("1280x87", stop)), ["a", "click"])
  assert.equal(outbox.pending, true)
  assert.deepEqual(outbox.drain("1142x87", stop), [{ kind: "text", text: "b" }, { kind: "click", x: 1062, y: 63 }])
  now = 2100
  assert.deepEqual(names(outbox.drain("1142x87", stop)), ["c"])
})

test("MP-08/MP-10 Row 1549 (o#3652): a click that failed takes the keys up to the next click with it, not those before it", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 8 })
  const before = { kind: "text", text: "a" } as const, first = { kind: "click", x: 520, y: 63 } as const
  outbox.take(before); outbox.take(first)
  outbox.push({ kind: "text", text: "b" })
  outbox.push({ kind: "click", x: 100, y: 63 }, "1280x87")
  outbox.push({ kind: "text", text: "c" })
  outbox.lose(first)
  outbox.push(before)
  assert.deepEqual(names(outbox.drain("1280x87")), ["a", "click", "c"])
  assert.equal(outbox.pending, false)
})

test("MP-08/MP-10 Row 1549 (o#3652): a menu click or a drag that is lost takes its keys with it; a middle click leaves the keyboard alone", () => {
  const outbox = new BandKeyOutbox({ now: () => 0, maxAgeMs: 15_000, max: 8 })
  outbox.push({ kind: "click", x: 200, y: 20, button: "right" }, "1280x87")
  outbox.push({ kind: "key", key: "Enter" })
  assert.deepEqual(outbox.drain("1100x87"), [])
  outbox.push({ kind: "drag", x: 200, y: 20, to_x: 400, to_y: 20 }, "1280x87")
  outbox.push({ kind: "text", text: "a" })
  assert.deepEqual(names(outbox.drain("1280x87")), ["drag", "a"])
  outbox.push({ kind: "click", x: 200, y: 20, button: "middle" }, "1280x87")
  outbox.push({ kind: "text", text: "b" })
  assert.deepEqual(names(outbox.drain("1100x87")), ["b"])
})

test("MP-08/MP-10 Row 1549 (#434): ChromeBand calls outbox.away() immediately on transport loss and serializes drained clicks ahead of keys", async () => {
  const { readFile } = await import("node:fs/promises")
  const source = await readFile(new URL("../../src/kernel-browser/ChromeBand.tsx", import.meta.url), "utf8")
  assert.match(source, /event\.event === "display_transport_lost" \|\| event\.event === "transport_closed"/, "ChromeBand must mark outbox away immediately on transport loss")
  assert.match(source, /displayReady\?\.subscribe\(/, "ChromeBand must mark outbox away immediately when displayReady flips false")
  assert.match(source, /outbox\.drain\(aimOf\(viewport\), needsAnswer\)/, "ChromeBand must wait for the answer to a held click before the keys behind it go out")
})
