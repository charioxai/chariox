// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { LOCAL_DAEMON_PROTOCOL_VERSION } from '@chariox/kernel-client/kernel-types'
import assert from 'node:assert/strict'
import test from 'node:test'
import { attachBrowserMirror2 } from './browser-mirror2.js'
import type { Mirror2Packet } from './browser-mirror2-types.js'

type Command = Record<string, unknown> & { op: string }
const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

const resetPacket = (pageWheel: boolean) => ({
  wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd',
  sequence: 1, base_sequence: null, reset: true,
  css_width: 1280, css_height: 800, device_scale_factor: 1,
  scroll: [0, 0], focused: null, selection: null, page_wheel: pageWheel,
  root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [], snapshot_complete: true,
})

function withManualRaf() {
  const original = globalThis.requestAnimationFrame
  const callbacks: FrameRequestCallback[] = []
  ;(globalThis as { requestAnimationFrame: typeof requestAnimationFrame }).requestAnimationFrame = (cb: FrameRequestCallback) => {
    callbacks.push(cb)
    return callbacks.length
  }
  return {
    pending: () => callbacks.length,
    flushOne: async () => {
      const cb = callbacks.shift()
      assert.ok(cb, 'expected a pending requestAnimationFrame callback')
      cb(performance.now())
      await pause(2)
    },
    restore: () => {
      if (original === undefined) delete (globalThis as { requestAnimationFrame?: typeof requestAnimationFrame }).requestAnimationFrame
      else (globalThis as { requestAnimationFrame: typeof requestAnimationFrame }).requestAnimationFrame = original
    },
  }
}

async function openHarness(pageWheel: boolean) {
  const waiters: Array<(packet: unknown) => void> = []
  const applied: Array<{ seq: number; scroll: [number, number]; focused: string | null }> = []
  let first = true
  const transport = {
    protocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION,
    request: async (request: unknown) => {
      const command = (request as { KernelBrowser: { command: Command } }).KernelBrowser.command
      if (command.op !== 'mirror_next') return { KernelBrowser: { result: command.op === 'mirror_subscribe' ? { subscription_id: 's' } : {} } }
      if (first) { first = false; return { KernelBrowser: { result: resetPacket(pageWheel) } } }
      return new Promise(resolve => { waiters.push(packet => resolve({ KernelBrowser: { result: packet } })) })
    },
  }
  const renderer = () => ({
    frame: { dataset: {} } as unknown as HTMLIFrameElement,
    ready: async () => {},
    close: () => {},
    apply: async (packet: Mirror2Packet) => {
      applied.push({ seq: packet.sequence, scroll: packet.scroll, focused: packet.focused })
    },
  })
  const mirror = await attachBrowserMirror2(
    transport as never,
    {} as HTMLElement,
    { tab_id: 't', generation: 1, device_scale_factor: 1 } as never,
    { failure: error => { throw error } },
    { waitMs: 500, renderer: renderer as never },
  )
  for (let i = 0; i < 40 && waiters.length < 4; i++) await pause(2)
  return {
    mirror,
    applied,
    deliver: (packet: Record<string, unknown>) => {
      const next = waiters.shift()
      assert.ok(next, 'expected an open mirror_next credit')
      next(packet)
    },
  }
}

test('row 3060 part 2: back-to-back page_wheel scroll deltas pace at one per rAF paint', async () => {
  const raf = withManualRaf()
  const h = await openHarness(true)
  try {
    assert.deepEqual(h.applied.map(p => p.seq), [1])

    // Deliver two scroll deltas in a single burst (e.g. < 5 ms apart).
    h.deliver({ wire: 2, sequence: 2, scroll: [0, 120], ops: [] })
    h.deliver({ wire: 2, sequence: 3, scroll: [0, 240], ops: [] })
    await pause(4)
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2], 'second burst packet must wait until rAF paints the first')
    assert.equal(raf.pending(), 1)

    await raf.flushOne()
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3], 'second burst packet applies right after rAF paint')

    // A third scroll delta arriving immediately after must also wait for the next rAF.
    h.deliver({ wire: 2, sequence: 4, scroll: [0, 360], ops: [] })
    await pause(4)
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3])
    await raf.flushOne()
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3, 4])
  } finally {
    await h.mirror.close()
    raf.restore()
  }
})

test('row 3060 part 2: focus changes and non-page_wheel scrolls bypass glide pacing', async () => {
  const raf = withManualRaf()
  try {
    const h = await openHarness(true)
    h.deliver({ wire: 2, sequence: 2, scroll: [0, 100], ops: [] })
    // Interactive focus update right behind a scroll delta must apply immediately without waiting for rAF.
    h.deliver({ wire: 2, sequence: 3, scroll: [0, 150], focused: 'n1', ops: [] })
    await pause(4)
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3])
    await h.mirror.close()

    const native = await openHarness(false)
    native.deliver({ wire: 2, sequence: 2, scroll: [0, 100], ops: [] })
    native.deliver({ wire: 2, sequence: 3, scroll: [0, 200], ops: [] })
    await pause(4)
    assert.deepEqual(native.applied.map(p => p.seq), [1, 2, 3])
    await native.mirror.close()
  } finally {
    raf.restore()
  }
})

test('row 3060 part 2: backlog above 2 buffered packets drains immediately without accumulating lag', async () => {
  const raf = withManualRaf()
  const h = await openHarness(true)
  try {
    // Burst 5 packets at once: seq 2 applies, seq 3 sees 3 remaining buffered (> 2) so drains immediately,
    // seq 4 sees 2 remaining (<= 2) so paces for rAF.
    h.deliver({ wire: 2, sequence: 2, scroll: [0, 100], ops: [] })
    h.deliver({ wire: 2, sequence: 3, scroll: [0, 200], ops: [] })
    h.deliver({ wire: 2, sequence: 4, scroll: [0, 300], ops: [] })
    h.deliver({ wire: 2, sequence: 5, scroll: [0, 400], ops: [] })
    h.deliver({ wire: 2, sequence: 6, scroll: [0, 500], ops: [] })
    await pause(4)
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3])
    await raf.flushOne()
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3, 4])
    await raf.flushOne()
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3, 4, 5])
    await raf.flushOne()
    assert.deepEqual(h.applied.map(p => p.seq), [1, 2, 3, 4, 5, 6])
  } finally {
    await h.mirror.close()
    raf.restore()
  }
})
