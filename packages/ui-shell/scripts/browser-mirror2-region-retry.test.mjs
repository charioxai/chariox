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
