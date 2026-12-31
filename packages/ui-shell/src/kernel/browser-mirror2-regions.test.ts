// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { Mirror2RegionConsumer, type Mirror2RegionBinding, type Mirror2RegionSlot, type Mirror2RegionSurface } from './browser-mirror2-regions.js'
import type { BrowserBinding } from '../kernel-browser/display.js'

const TAB: BrowserBinding = {
  session_id: 's1',
  tab_id: 't1',
  generation: 1,
  device_scale_factor: 1,
} as unknown as BrowserBinding

function fakeSlot(regionId: string, sequence = 1): Mirror2RegionSlot {
  return {
    mirror_subscription_id: 'sub-1',
    region_id: regionId,
    document_id: 'doc-1',
    sequence,
    size: [640, 360],
    device_scale_factor: 1,
    video: true,
    async open(): Promise<Mirror2RegionSurface> {
      return {
        canvas: {} as HTMLCanvasElement,
        present() {},
        close() {},
      }
    },
  }
}

function bindingFor(slot: Mirror2RegionSlot): Mirror2RegionBinding {
  return {
    source_kind: 'region',
    binding_id: `bind-${slot.region_id}`,
    generation: TAB.generation,
    document_id: slot.document_id,
    sequence: slot.sequence,
    device_scale_factor: slot.device_scale_factor,
    css_width: slot.size[0],
    css_height: slot.size[1],
    region_offset: { x: 0, y: 0 },
  }
}

const flush = async (ticks = 6) => {
  for (let i = 0; i < ticks; i += 1) await Promise.resolve()
}

test('Row 3058 Step 2: new visible video attaches immediately without waiting for an unrelated off-screen display teardown when under the 6-display cap', async () => {
  const attached: string[] = []
  const closeResolvers = new Map<string, () => void>()
  let heldDisplays = 0
  let peakHeldDisplays = 0

  const consumer = new Mirror2RegionConsumer(TAB, async (binding, _canvas, presented) => {
    const regionId = (binding.target as { region_id: string }).region_id
    attached.push(regionId)
    heldDisplays += 1
    peakHeldDisplays = Math.max(peakHeldDisplays, heldDisplays)
    const region = bindingFor(fakeSlot(regionId))
    presented(region)
    return {
      region,
      async input() {},
      async close() {
        await new Promise<void>(resolve => { closeResolvers.set(regionId, resolve) })
        heldDisplays -= 1
      },
    }
  })

  const r1 = fakeSlot('r1')
  const r2 = fakeSlot('r2')

  consumer.update([r1])
  await flush()
  assert.deepEqual(attached, ['r1'])

  // Scroll from r1 to r2: r1 begins retiring with a slow remote display.close().
  // Because 1 retiring + 1 new = 2 <= 6, r2 MUST attach immediately without waiting for r1's close.
  consumer.update([r2])
  await flush()
  assert.ok(closeResolvers.has('r1'), 'r1 close is in flight')
  assert.deepEqual(attached, ['r1', 'r2'], 'r2 must attach immediately while unrelated r1 is still retiring')
  assert.equal(peakHeldDisplays, 2)

  // Clean up
  closeResolvers.get('r1')?.()
  await flush()
  const closeP = consumer.close()
  await flush()
  closeResolvers.get('r2')?.()
  await closeP
  assert.equal(heldDisplays, 0)
})

test('Row 3058 Step 2: strict 6-display cap counts retiring displays until close completes so 7 displays are never held simultaneously', async () => {
  const attached: string[] = []
  const closeResolvers = new Map<string, () => void>()
  let heldDisplays = 0
  let peakHeldDisplays = 0

  const consumer = new Mirror2RegionConsumer(TAB, async (binding, _canvas, presented) => {
    const regionId = (binding.target as { region_id: string }).region_id
    attached.push(regionId)
    heldDisplays += 1
    peakHeldDisplays = Math.max(peakHeldDisplays, heldDisplays)
    const region = bindingFor(fakeSlot(regionId))
    presented(region)
    return {
      region,
      async input() {},
      async close() {
        await new Promise<void>(resolve => { closeResolvers.set(regionId, resolve) })
        heldDisplays -= 1
      },
    }
  })

  const slots = Array.from({ length: 7 }, (_, i) => fakeSlot(`r${i + 1}`))
  consumer.update(slots.slice(0, 6))
  await flush()
  assert.equal(attached.length, 6)
  assert.equal(heldDisplays, 6)

  // Replace r1 with r7 while r1's close is still pending: total live + retiring is already 6,
  // so r7 MUST wait until r1 finishes closing — never holding 7 displays.
  consumer.update([...slots.slice(1, 6), slots[6]!])
  await flush()
  assert.ok(closeResolvers.has('r1'), 'r1 close started')
  assert.equal(attached.includes('r7'), false, 'r7 must wait while 5 active + 1 retiring already hold all 6 display slots')
  assert.equal(peakHeldDisplays, 6, 'consumer must never hold 7 displays')

  // As soon as r1's display.close() completes, r7 attaches immediately.
  closeResolvers.get('r1')!()
  await flush(12)
  assert.equal(attached.includes('r7'), true, 'r7 must attach once r1 finishes closing')
  assert.equal(peakHeldDisplays, 6, 'peak held displays stays strictly <= 6')

  const closeP = consumer.close()
  await flush()
  for (const resolve of closeResolvers.values()) resolve()
  await closeP
  assert.equal(heldDisplays, 0)
})

test('Row 3058 Step 2: reopening the same region still waits for its own prior teardown before re-attaching', async () => {
  const events: string[] = []
  let closeR1!: () => void

  const consumer = new Mirror2RegionConsumer(TAB, async (binding, _canvas, presented) => {
    const regionId = (binding.target as { region_id: string }).region_id
    const seq = (binding.target as { sequence: number }).sequence
    events.push(`attach:${regionId}#${seq}`)
    const region = bindingFor(fakeSlot(regionId, seq))
    presented(region)
    return {
      region,
      async input() {},
      async close() {
        await new Promise<void>(resolve => { closeR1 = resolve })
        events.push(`closed:${regionId}#${seq}`)
      },
    }
  })

  const r1a = fakeSlot('r1', 1)
  const r1b = fakeSlot('r1', 2)
  consumer.update([r1a])
  await flush()
  assert.deepEqual(events, ['attach:r1#1'])

  // Replace r1a with r1b (same region_id): even though total displays << 6, r1b must wait for r1a's close.
  consumer.update([r1b])
  await flush()
  assert.deepEqual(events, ['attach:r1#1'], 'same-region replacement must not race its own teardown')

  closeR1()
  await flush(12)
  assert.deepEqual(events, ['attach:r1#1', 'closed:r1#1', 'attach:r1#2'])

  const closeP = consumer.close()
  await flush()
  closeR1()
  await closeP
})

test('Row 3058 Step 2 review: retiring a slot mid-attach at cap=6 holds its lease token until attach settles and any late display closes', async () => {
  const attached: string[] = []
  const attachResolvers = new Map<string, () => void>()
  const closeResolvers = new Map<string, () => void>()
  let activeOrAttaching = 0
  let peakActiveOrAttaching = 0

  const consumer = new Mirror2RegionConsumer(TAB, async (binding, _canvas, presented) => {
    const regionId = (binding.target as { region_id: string }).region_id
    attached.push(regionId)
    activeOrAttaching += 1
    peakActiveOrAttaching = Math.max(peakActiveOrAttaching, activeOrAttaching)
    if (regionId === 'r1') {
      // r1's display_subscribe RPC is still in flight when r1 is retired.
      await new Promise<void>(resolve => { attachResolvers.set(regionId, resolve) })
    }
    const region = bindingFor(fakeSlot(regionId))
    presented(region)
    return {
      region,
      async input() {},
      async close() {
        await new Promise<void>(resolve => { closeResolvers.set(regionId, resolve) })
        activeOrAttaching -= 1
      },
    }
  })

  const slots = Array.from({ length: 7 }, (_, i) => fakeSlot(`r${i + 1}`))
  consumer.update(slots.slice(0, 6))
  await flush(12)
  assert.equal(attached.length, 6)
  assert.equal(attachResolvers.has('r1'), true, 'r1 attach is still in flight')
  assert.equal(activeOrAttaching, 6)

  // Retire r1 mid-attach and request r7: r7 MUST NOT start attach while r1's attach RPC is still in flight.
  consumer.update([...slots.slice(1, 6), slots[6]!])
  await flush(12)
  assert.equal(attached.includes('r7'), false, 'r7 must wait while r1 attach is still in flight at cap=6')
  assert.equal(peakActiveOrAttaching, 6, 'never more than 6 active/attaching displays')

  // r1's attach resolves with a late display; r7 must STILL wait until that late display finishes close().
  attachResolvers.get('r1')!()
  await flush(12)
  assert.equal(closeResolvers.has('r1'), true, 'late r1 display close must begin')
  assert.equal(attached.includes('r7'), false, 'r7 must wait until late r1 display finishes closing')
  assert.equal(peakActiveOrAttaching, 6)

  // Once late r1 display closes, r7 attaches immediately.
  closeResolvers.get('r1')!()
  await flush(12)
  assert.equal(attached.includes('r7'), true, 'r7 attaches after late r1 display finishes closing')
  assert.equal(peakActiveOrAttaching, 6)

  const closeP = consumer.close()
  await flush(12)
  for (const resolve of closeResolvers.values()) resolve()
  await closeP
  assert.equal(activeOrAttaching, 0)
})

test('PR #4889 P2: repeated release() from run() finally keeps lease token held while first remote display.close() is still pending', async () => {
  const attached: string[] = []
  const closeResolvers = new Map<string, () => void>()
  let activeDisplays = 0
  let peakActiveDisplays = 0
  let r1NextWoken = false

  const consumer = new Mirror2RegionConsumer(TAB, async (binding, _canvas, presented) => {
    const regionId = (binding.target as { region_id: string }).region_id
    attached.push(regionId)
    activeDisplays += 1
    peakActiveDisplays = Math.max(peakActiveDisplays, activeDisplays)
    const region = bindingFor(fakeSlot(regionId))
    presented(region)
    let wakeNext: (() => void) | undefined
    let closed = false
    return {
      region,
      async input() {},
      next() {
        if (closed) return Promise.resolve()
        return new Promise<void>(resolve => { wakeNext = resolve })
      },
      async close() {
        // Real adapter (kernel-browser/display.ts:315-321) wakes pending next() immediately
        // BEFORE awaiting remote display_unsubscribe teardown.
        closed = true
        if (regionId === 'r1') r1NextWoken = true
        wakeNext?.()
        await new Promise<void>(resolve => { closeResolvers.set(regionId, resolve) })
        activeDisplays -= 1
      },
    }
  })

  const slots = Array.from({ length: 7 }, (_, i) => fakeSlot(`r${i + 1}`))
  consumer.update(slots.slice(0, 6))
  await flush(12)
  assert.equal(attached.length, 6)
  assert.equal(activeDisplays, 6)

  // Retire r1 and request r7: r1's close() wakes r1's next(), causing run()'s finally to invoke release(entry)
  // a second time while r1's remote close is still pending. r7 MUST stay blocked until remote close finishes!
  consumer.update([...slots.slice(1, 6), slots[6]!])
  await flush(12)
  assert.equal(r1NextWoken, true, 'r1 close() must have woken pending next()')
  assert.equal(closeResolvers.has('r1'), true, 'r1 remote close must be in flight')
  assert.equal(attached.includes('r7'), false, 'r7 must NOT attach while r1 remote close is still pending')
  assert.equal(peakActiveDisplays, 6, 'active + retiring displays must never exceed cap=6')

  // Once r1's remote close resolves, the lease token frees and r7 attaches immediately.
  closeResolvers.get('r1')!()
  await flush(12)
  assert.equal(attached.includes('r7'), true, 'r7 must attach after r1 remote close completes')
  assert.equal(peakActiveDisplays, 6, 'peak active displays must remain <= 6')

  const closeP = consumer.close()
  await flush(12)
  for (const resolve of closeResolvers.values()) resolve()
  await closeP
  assert.equal(activeDisplays, 0)
})
