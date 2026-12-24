// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserKernelRequestError } from '@chariox/kernel-transport/browser-kernel-errors'
import { notePageSite } from './mirror-input-page.js'
import { MirrorTypingHold, type HeldAction, type VideoAction } from './mirror-typing-hold.js'

notePageSite('page', 'https://a.example/form'); notePageSite('elsewhere', 'https://b.example/')
const refused = (label: string) => new BrowserKernelRequestError({ code: 'local_transport_error', message: `kernel_browser_failed: MD-2: host browser operation failed; refresh state or check host browser readiness (Error ${label} kernel-browser-mirror2.mjs:2226:221)` })
const settle = () => new Promise(resolve => setTimeout(resolve, 40))
const actions: HeldAction[] = [{ kind: 'click', node_id: 'n7', x: 1, y: 1 }, { kind: 'key', key: 'a' }, { kind: 'text', text: 'ü' }]

/** One copy that ends while the kernel is about to carry out its input, then `after`: the video, a new copy, or a copy of another site. */
async function run(action: HeldAction, how: 'held' | 'sent at once', after: 'video' | 'copy' | 'other site', label = 'input_policy_stale') {
  let copy = true, page = 'page', ended = false
  const asked: string[] = [], onCopy: string[] = [], onVideo: VideoAction[] = [], told: unknown[] = []
  const input = async () => {
    asked.push(action.kind)
    if (ended) { onCopy.push(action.kind); return }
    ended = true; copy = false
    setTimeout(() => { if (after !== 'video') { copy = true; page = after === 'copy' ? 'page' : 'elsewhere' } hold.poke() }, 10)
    throw refused(label)
  }
  const hold = new MirrorTypingHold({
    now: () => performance.now(), maxAgeMs: 60_000, max: 64, retryMs: 5, ready: () => copy, page: () => page,
    pin: value => 'node_id' in value ? () => value as HeldAction : undefined, point: () => ({ x: 0.25, y: 0.5 }), prepare: () => input,
    video: () => ended && after === 'video' ? value => { onVideo.push(value) } : undefined, refused: error => { told.push(error) },
  })
  if (how === 'held') { hold.hold(action, 'page', 'node_id' in action ? () => action : undefined, { x: 0.25, y: 0.5 }); hold.poke() } else await hold.send(action, input, 'kept', 'page').catch(error => { told.push(error) })
  await settle(); const waiting = hold.waiting; hold.close()
  return { asked, onCopy, onVideo, told: told.length, waiting }
}

for (const how of ['held', 'sent at once'] as const) for (const action of actions) {
  test(`row 2099: a ${action.kind} ${how}, refused because its page copy just ended, goes to the video exactly once`, async () => {
    const got = await run(action, how, 'video')
    assert.deepEqual(got.onVideo, [action.kind === 'click' ? { kind: 'click', x: 0.25, y: 0.5 } : action])
    assert.deepEqual([got.asked.length, got.onCopy, got.told, got.waiting], [1, [], 0, 0])
  })
  test(`row 2099: a ${action.kind} ${how}, refused because its page copy just ended, goes to the next copy exactly once`, async () => {
    const got = await run(action, how, 'copy')
    assert.deepEqual([got.asked.length, got.onCopy, got.onVideo, got.told, got.waiting], [2, [action.kind], [], 0, 0])
  })
  test(`row 2099: a ${action.kind} ${how}, refused because its page copy just ended, never goes to another site`, async () => {
    const got = await run(action, how, 'other site')
    assert.deepEqual([got.asked.length, got.onCopy, got.onVideo, got.waiting], [1, [], [], 0])
  })
  test(`a ${action.kind} ${how} that failed in a way that may have reached the page is not sent again`, async () => {
    const got = await run(action, how, 'video', 'browser_action_failed')
    assert.deepEqual([got.asked.length, got.onCopy, got.onVideo, got.told], [1, [], [], 1])
  })
}
