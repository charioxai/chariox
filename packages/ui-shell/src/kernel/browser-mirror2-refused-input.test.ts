// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A page input the kernel refuses is answered once, to the code that sent it. Raised a second time it would be an uncaught
// error on the page, and node:test fails on one of those.
import assert from 'node:assert/strict'
import test from 'node:test'
import { attachBrowserMirror2 } from './browser-mirror2.js'
import { Mirror2InputStale } from './browser-mirror2-reaim.js'

for (const [name, message, stale] of [['stale', 'kernel_browser_failed: MP-11: stale mirror input epoch', true], ['refused', 'kernel_browser_failed: MD-2: browser operation failed: Error occluded_node', false]] as const)
  test(`row 1448 a ${name} page input goes back to its sender and raises no uncaught error`, async () => {
    const uncaught: unknown[] = [], refusals: unknown[] = []
    const onUncaught = (error: unknown) => { uncaught.push(error) }
    process.on('unhandledRejection', onUncaught)
    let send: any, inputs = 0
    const renderer: any = { frame: { dataset: {} }, ready: async () => {}, apply: async () => {}, close() {} }
    const mirror = await attachBrowserMirror2({
      protocolVersion: 1051,
      request: async (request: any) => {
        const { op } = request.KernelBrowser.command
        if (op === 'mirror_next') return new Promise<never>(() => {})
        if (op === 'mirror_input') { inputs++; throw Error(message) }
        return { KernelBrowser: { result: op === 'mirror_subscribe' ? { subscription_id: 's' } : { closed: true } } }
      },
    } as any, {} as HTMLElement, { tab_id: 't', generation: 1, device_scale_factor: 1 } as any,
    { failure() {}, inputFailure: error => { refusals.push(error) } }, { renderer: (_container, sender) => { send = sender; return renderer } })
    try {
      await assert.rejects(send({ kind: 'click', node_id: 'n2', x: 1, y: 1 }, { sequence: 1, document_id: 'd' }, undefined, false), (error: Error) => stale ? error instanceof Mirror2InputStale : error.message === message)
      await new Promise(resolve => setTimeout(resolve, 20))
      assert.equal(inputs, 1)
      assert.equal(refusals.length, stale ? 0 : 1)
      assert.deepEqual(uncaught, [])
    } finally { await mirror.close(); process.off('unhandledRejection', onUncaught) }
  })
