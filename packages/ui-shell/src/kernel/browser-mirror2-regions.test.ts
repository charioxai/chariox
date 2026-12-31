// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from 'node:test'
import assert from 'node:assert/strict'
import {
  Mirror2RegionConsumer,
  type Mirror2RegionBinding,
  type Mirror2RegionGeometry,
  type Mirror2RegionPresentation,
  type Mirror2RegionSlot,
} from './browser-mirror2-regions.js'

test('Row 1106: Mirror2RegionConsumer asks for DPR2 on a DPR1 page slot and upgrades exact still geometry to scale 2', async () => {
  const attached: Array<{ scale: 1 | 2; targetKind?: string }> = []
  const presentedGeometries: Mirror2RegionGeometry[] = []
  let triggerPresent: ((binding?: Mirror2RegionBinding, presentation?: Mirror2RegionPresentation) => void) | undefined

  const binding: Mirror2RegionBinding = {
    source_kind: 'region',
    binding_id: 'b1',
    generation: 7,
    document_id: 'doc-1',
    sequence: 4,
    device_scale_factor: 1,
    viewer_scale: 2,
    css_width: 312,
    css_height: 234,
    region_offset: { x: 0, y: 0 },
    layers_included: true,
  }

  const consumer = new Mirror2RegionConsumer(
    { tab_id: 'tab-1', generation: 7, device_scale_factor: 2 },
    async (req, _canvas, presented) => {
      attached.push({ scale: req.device_scale_factor, targetKind: req.target?.kind })
      triggerPresent = presented
      return {
        region: binding,
        input: async () => ({}),
        close: async () => {},
      }
    },
  )

  const canvas = { width: 312, height: 234 } as HTMLCanvasElement
  const slot: Mirror2RegionSlot = {
    mirror_subscription_id: 'm1',
    region_id: 'r1',
    document_id: 'doc-1',
    sequence: 4,
    size: [312, 234],
    device_scale_factor: 1,
    video: true,
    open: async () => ({
      canvas,
      present(_source, g) { presentedGeometries.push(g) },
      close() {},
    }),
  }

  consumer.update([slot])
  for (let i = 0; i < 20 && !triggerPresent; i++) await new Promise(resolve => setTimeout(resolve, 5))
  assert.deepEqual(attached, [{ scale: 2, targetKind: 'region' }])
  assert.ok(triggerPresent, 'attach callback registered')

  // 1x live video frame keeps page density
  triggerPresent(binding, { sequence: 1, stream: 1, exact: false, deviceScaleFactor: 1 })
  // 2x viewer-density exact PNG still upgrades geometry scale to 2
  triggerPresent(binding, { sequence: 2, stream: 1, exact: true, deviceScaleFactor: 2 })
  // Without viewer_scale negotiation, scale stays at page density (1)
  triggerPresent({ ...binding, viewer_scale: undefined }, { sequence: 3, stream: 1, exact: true, deviceScaleFactor: 2 })
  // Returning to 1x motion drops geometry scale cleanly back to 1
  triggerPresent(binding, { sequence: 4, stream: 1, exact: false, deviceScaleFactor: 1 })

  assert.deepEqual(
    presentedGeometries.map(g => g.scale),
    [1, 2, 1, 1],
  )
  await consumer.close()
})
