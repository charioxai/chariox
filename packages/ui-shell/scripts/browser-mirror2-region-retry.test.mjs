// SPDX-License-Identifier: AGPL-3.0-only
// Row 1742: a video that the browser could not start at once is asked for again; only a refusal that cannot change ends it.
import assert from 'node:assert/strict'
import test from 'node:test'
import { fileURLToPath } from 'node:url'

const { build } = await import(process.env.ESBUILD_MODULE ?? 'esbuild')
const bundle = await build({
  entryPoints: [fileURLToPath(new URL('../src/kernel/browser-mirror2-regions.ts', import.meta.url))],
  bundle: true, format: 'esm', platform: 'node', write: false,
})
const { Mirror2RegionConsumer } = await import(`data:text/javascript;base64,${Buffer.from(bundle.outputFiles[0].text).toString('base64')}`)
const wait = ms => new Promise(resolve => setTimeout(resolve, ms))
const refusal = label => Error(`MD-2: host browser operation failed; refresh state or check host browser readiness (Error ${label} kernel-browser-screencast-region.mjs:45:38)`)

async function attempts(label) {
  let count = 0
  const consumer = new Mirror2RegionConsumer({ tab_id: 't', generation: 1 }, async () => { count++; throw refusal(label) }, () => {})
  const surface = { canvas: {}, present() {}, close() {} }
  const slot = { mirror_subscription_id: 'm', region_id: 'n1', document_id: 'd', sequence: 1, size: [640, 360], device_scale_factor: 1, video: true, open: async () => surface }
  consumer.update([slot])
  await wait(1400)
  consumer.close()
  return count
}

test('Row 1742: "not ready" is asked again after a second, "no display" is not', async () => {
  const [ready, never] = await Promise.all([attempts('region_video_not_ready'), attempts('region_video_no_display')])
  assert.ok(ready >= 2, `the video is asked for again (${ready})`)
  assert.equal(never, 1, 'a final refusal is asked once')
})

test('excluded canvas behind fullscreen video stops 1 Hz stale_reference retry storm under unrelated Mirror2 sequence ticks, and wakes on signature/layout change', async () => {
  let count = 0
  const staleError = () => Object.assign(Error('User-domain request refused'), { code: 'user_domain_stale_reference' })
  const consumer = new Mirror2RegionConsumer({ tab_id: 't', generation: 1 }, async () => { count++; throw staleError() }, () => {})
  const surface = { canvas: {}, present() {}, close() {} }
  const slot = {
    mirror_subscription_id: 'm', region_id: 'cin1', document_id: 'd', sequence: 1,
    size: [432, 243], device_scale_factor: 2, video: false,
    open: async () => surface,
  }
  // Simulate 5 Hz unrelated Mirror2 packets (e.g. YouTube progress bar / clock ticks) bumping slot.sequence for 4.5 s.
  consumer.update([slot])
  for (let i = 2; i <= 24; i++) {
    await wait(200)
    slot.sequence = i
    consumer.update([slot])
  }
  const stormCount = count
  // With exponential backoff after initial fast probes (60 -> 120 -> 250 -> 500 -> 1000 -> 2000 -> 4000 -> ...),
  // 4.5 s of unrelated sequence bumps must NOT retry at 1 Hz (which would be >= 8 attempts, and 100+/min).
  assert.ok(stormCount <= 6, `excluded region retried ${stormCount} times in 4.5 s under unrelated sequence ticks (expected <= 6)`)

  // Once the slot's own signature changes (e.g. exit fullscreen / resize), it must wake promptly without waiting 30 s.
  const beforeResize = count
  slot.size = [200, 90]
  slot.sequence += 1
  consumer.update([slot])
  await wait(150)
  assert.ok(count > beforeResize, `slot signature change must wake backed-off region promptly (before=${beforeResize}, after=${count})`)
  consumer.close()
})

test('sibling live video transition (e.g. exit fullscreen) wakes backed-off excluded canvas in the same document', async () => {
  let cinCount = 0
  let failVideoNext = null
  const staleError = () => Object.assign(Error('User-domain request refused'), { code: 'user_domain_stale_reference' })
  const consumer = new Mirror2RegionConsumer({ tab_id: 't', generation: 1 }, async (binding, _canvas, presented) => {
    if (binding.target?.region_id === 'cin1') {
      cinCount++
      throw staleError()
    }
    const region = {
      source_kind: 'region', binding_id: 'b1', generation: 1, document_id: 'd',
      sequence: binding.target.sequence, device_scale_factor: 2, css_width: 432, css_height: 243,
      region_offset: { x: 0, y: 0 },
    }
    presented(region)
    return {
      region,
      async next() {
        await new Promise((_res, rej) => { failVideoNext = () => rej(staleError()) })
      },
      async input() {},
      async close() {},
    }
  }, () => {})
  const surface = { canvas: {}, present() {}, close() {} }
  const videoSlot = {
    mirror_subscription_id: 'm', region_id: 'vid1', document_id: 'd', sequence: 1,
    size: [432, 243], device_scale_factor: 2, video: true, open: async () => surface,
  }
  const cinSlot = {
    mirror_subscription_id: 'm', region_id: 'cin1', document_id: 'd', sequence: 1,
    size: [200, 90], device_scale_factor: 2, video: false, open: async () => surface,
  }
  consumer.update([videoSlot, cinSlot])
  for (let i = 2; i <= 18; i++) {
    await wait(180)
    videoSlot.sequence = i
    cinSlot.sequence = i
    consumer.update([videoSlot, cinSlot])
  }
  const beforeExitFs = cinCount
  assert.ok(beforeExitFs <= 5, `excluded canvas should back off while video plays (got ${beforeExitFs})`)
  // Simulate fullscreen exit: playing video retires with stale_reference while cinSlot keeps its exact same size.
  failVideoNext?.()
  await wait(180)
  assert.ok(cinCount > beforeExitFs, `sibling video live retirement must wake backed-off canvas (before=${beforeExitFs}, after=${cinCount})`)
  consumer.close()
})
