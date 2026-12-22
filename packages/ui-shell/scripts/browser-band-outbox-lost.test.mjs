// SPDX-License-Identifier: AGPL-3.0-only
// MP-08/MP-10 Row 1449: BandKeyOutbox must clear its lost-click latch once drain() completes
// or maxAgeMs elapses, so ChromeBand keyboard input and wheel drain are never permanently wedged.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const src = relative => fileURLToPath(new URL(relative, import.meta.url))
const bundle = await build({
  entryPoints: [src('../src/kernel-browser/band-key-outbox.ts')],
  bundle: true, format: 'esm', write: false,
})
const { BandKeyOutbox } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`)

test('MP-08/MP-10 Row 1449: BandKeyOutbox clears lost state on drain and maxAgeMs expiry while dropping click-dependent keys', () => {
  let now = 1000
  const outbox = new BandKeyOutbox({ now: () => now, maxAgeMs: 15_000, max: 4, pointerMaxAgeMs: 2000 })

  // 1. Click on tab strip (y < 41) during resize cannot be re-aimed: drain drops click + queued keys,
  // and MUST leave pending === false so future band keys and wheel drains are not wedged forever.
  outbox.push({ kind: 'click', x: 200, y: 20 }, '1280x88')
  outbox.push({ kind: 'text', text: 'a' })
  outbox.push({ kind: 'key', key: 'Enter' })
  assert.equal(outbox.pending, true)
  const drained1 = outbox.drain('900x88')
  assert.deepEqual(drained1, [], 'unreaimable click and its dependent keys are dropped')
  assert.equal(outbox.pending, false, 'outbox must not remain permanently pending after drain() dropped a click')

  // Future key pushed during a later reconnect must NOT be swallowed by stale lost state.
  outbox.push({ kind: 'key', key: 'l', modifiers: 2 })
  assert.deepEqual(outbox.drain('900x88'), [{ kind: 'key', key: 'l', modifiers: 2 }])

  // 2. Count-evicted click keeps lost active while still disconnected (swallowing dependent keys),
  // then clears on drain() when the band reconnects.
  outbox.push({ kind: 'click', x: 100, y: 60 }, '900x88')
  outbox.push({ kind: 'text', text: '1' })
  outbox.push({ kind: 'text', text: '2' })
  outbox.push({ kind: 'text', text: '3' })
  outbox.push({ kind: 'text', text: '4' }) // evicts click + drops dependent keys
  assert.equal(outbox.pending, true, 'count-evicted click holds lost state while disconnected')
  outbox.push({ kind: 'text', text: '5' }) // still swallowed before drain
  assert.deepEqual(outbox.drain('900x88'), [], 'keys typed after count-evicted click before reconnect are dropped')
  assert.equal(outbox.pending, false, 'lost state clears once drain completes')

  // 3. Age expiry: if a click is evicted (by count or age) and drain never runs, lost expires past maxAgeMs.
  now = 50_000
  outbox.push({ kind: 'click', x: 100, y: 60 }, '900x88')
  now = 50_100
  outbox.push({ kind: 'text', text: 'x' })
  outbox.push({ kind: 'text', text: 'y' })
  outbox.push({ kind: 'text', text: 'z' })
  outbox.push({ kind: 'text', text: 'w' }) // evicts click (at=50_000)
  assert.equal(outbox.pending, true)
  now = 65_001 // > maxAgeMs (15_000) past evicted click at 50_000
  assert.equal(outbox.pending, false, 'lost state must expire after maxAgeMs so a stalled outage cannot wedge the band forever')

  // 4. Aged-out click in prune() drops its dependent keys and does not leave a stale lost latch.
  now = 100_000
  outbox.push({ kind: 'click', x: 100, y: 60 }, '900x88')
  now = 105_000
  outbox.push({ kind: 'text', text: 'k' })
  now = 115_001 // click (100_000) aged out; key (105_000) dropped with it
  assert.equal(outbox.pending, false, 'aged-out click drops dependent keys without leaving lost stuck true')
  assert.deepEqual(outbox.drain('900x88'), [])
})
