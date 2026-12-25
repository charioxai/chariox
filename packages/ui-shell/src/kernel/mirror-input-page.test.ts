// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserKernelRequestError } from '@chariox/kernel-transport/browser-kernel-errors'
import { notePageSite, staysOnSite, handOverWaiting, type ShownPage } from './mirror-input-page.js'
import { MirrorTypingHold, typingRequest, type HeldAction, type Pin, type TypingClient } from './mirror-typing-hold.js'

const pages = { form: 'https://a.example/form', next: 'https://a.example/next', other: 'https://b.example/form', port: 'https://a.example:8443/form', blank: 'about:blank' }
for (const [id, url] of Object.entries(pages)) notePageSite(id, url)
notePageSite('unnamed', undefined)

/** The queue with the document that takes input now; every field of the old page is found again on the new one. */
function queue(start: string) {
  let page: string | undefined = start, live = false
  const played: string[] = []
  const hold = new MirrorTypingHold({
    now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5, ready: () => live, page: () => page,
    isTextEditable: () => true,
    prepare: (action: HeldAction) => async () => { played.push(action.kind === 'text' ? action.text : `${action.kind}${'node_id' in action ? ' ' + action.node_id : ''}`) },
  })
  const at = (action: HeldAction): Pin => () => action
  return { hold, played, at, async open(next: string | undefined) { page = next; live = true; hold.poke(); await new Promise(resolve => setTimeout(resolve, 30)); hold.close() } }
}
const click: HeldAction = { kind: 'click', node_id: 'n7', x: 1, y: 1 }
function made(start: string) {
  const q = queue(start)
  q.hold.hold(click, start, q.at(click))
  for (const text of ['m', 'a', 'd', 'e']) q.hold.hold({ kind: 'text', text }, start)
  return q
}

test('a page of the same site is known by its origin; an unknown page is no page of the site', () => {
  assert.equal(staysOnSite('form', 'form'), true)
  assert.equal(staysOnSite('form', 'next'), true)
  for (const to of ['other', 'port', 'blank', 'unnamed', 'never seen', undefined]) assert.equal(staysOnSite('form', to), false, String(to))
  for (const from of ['blank', 'unnamed', 'never seen', undefined]) assert.equal(staysOnSite(from, 'form'), false, String(from))
})

test('typing and clicks that waited do not go to a page of another site', async () => {
  for (const to of ['other', 'port', 'blank', 'unnamed', undefined]) {
    const q = made('form')
    await q.open(to)
    assert.deepEqual(q.played, [], String(to))
    assert.equal(q.hold.waiting, 0)
  }
})

test('typing sent while something waits is compared when it goes out, not when it is typed', async () => {
  const q = made('form')
  await q.hold.send({ kind: 'text', text: '!' }, async () => 'sent', 'held', 'form')
  await q.hold.send({ kind: 'text', text: 'new' }, async () => 'sent', 'held', 'other')
  await q.open('other')
  assert.deepEqual(q.played, ['new'])
})

test('after a break of the connection the same page gets its clicks and typing once and in order', async () => {
  const q = made('form')
  await q.open('form')
  assert.deepEqual(q.played, ['click n7', 'm', 'a', 'd', 'e'])
})

test('on another page of the same site a waiting click presses nothing and the typing finds its field', async () => {
  const q = made('form')
  await q.open('next')
  assert.deepEqual(q.played, ['focus n7', 'm', 'a', 'd', 'e'])
})

test('row 1692: input no view of the tab takes is dropped after a minute, and a view that is there takes it at once', t => {
  t.mock.timers.enable({ apis: ['setTimeout'] })
  const input = [{ action: { kind: 'text', text: 'a' }, at: 0, ticket: 1 }] as never, alone: ShownPage = {}
  handOverWaiting(alone, input); assert.equal(alone.waiting?.length, 1)
  t.mock.timers.tick(59_000); assert.equal(alone.waiting?.length, 1); t.mock.timers.tick(1_000); assert.equal(alone.waiting, undefined)
  let taken = 0; const next: ShownPage = { adopting() { taken = next.waiting!.length; next.waiting = undefined } }
  handOverWaiting(next, input); assert.equal(taken, 1)
})

test('row 1692: a key whose answer is unknown goes on through the new view with its own request, and what waits behind it follows', async () => {
  const sent: string[] = [], shown: ShownPage = {}
  const view = (client: TypingClient) => new MirrorTypingHold({ now: () => performance.now(), maxAgeMs: 60_000, max: 9, retryMs: 5, ready: () => true, page: () => 'form', client: () => client,
    prepare: action => typingRequest(client, action, { commandIdentity: { commandId: `new ${(action as { text: string }).text}` }, timeoutMs: 1, retryOnTimeout: false }) })
  let ended = false
  const first: TypingClient = { async send(_request, options) { if (ended) throw Error('Reconnecting or retired tab; try again.'); options.onWritten?.(); throw Error('Kernel client closed') } }
  const old = view(first), a = { kind: 'text', text: 'a' } as const
  await old.send(a, typingRequest(first, a, { commandIdentity: { commandId: 'first a' }, timeoutMs: 1, retryOnTimeout: false }), undefined, 'form')
  await old.send({ kind: 'text', text: 'b' }, async () => undefined, undefined, 'form')
  ended = true; handOverWaiting(shown, old.release()); old.close()
  const next = view({ async send(request, options) { sent.push(`${options.commandIdentity.commandId}: ${(request as { text: string }).text}`) } })
  try { next.adopt(shown.waiting!); await new Promise(resolve => setTimeout(resolve, 60)); assert.deepEqual(sent, ['first a: a', 'new b: b']); assert.equal(next.waiting, 0) } finally { next.close() }
})

for (const [what, action] of [['key', { kind: 'text', text: 'a' }], ['click', { kind: 'click', node_id: 'old', x: 1, y: 1 }]] as const) test(`row 1692: a ${what} without an answer is made anew when the browser started again, and the typing behind it follows`, async () => {
  const taken: string[] = [], shown: ShownPage = {}, node = (a: HeldAction): Pin | undefined => 'node_id' in a ? () => ({ ...a, node_id: 'new' }) : undefined
  // The kernel refuses a request that names an earlier start of the browser, before any input runs.
  const view = (generation: number, client: TypingClient, page: string) => new MirrorTypingHold({ now: () => performance.now(), maxAgeMs: 60_000, max: 9, retryMs: 5, ready: () => true, page: () => page, client: () => client, generation: () => generation, pin: node, resolve: () => 'new',
    prepare: a => typingRequest(client, { generation, a }, { commandIdentity: { commandId: 'x' }, timeoutMs: 1, retryOnTimeout: false }, generation) })
  const gone: TypingClient = { async send(_request, options) { options.onWritten?.(); throw Error('Kernel client closed') } }
  const old = view(1, gone, 'form')
  await old.send(action, typingRequest(gone, { generation: 1, a: action }, { commandIdentity: { commandId: 'first' }, timeoutMs: 1, retryOnTimeout: false }, 1), undefined, 'form')
  await old.send({ kind: 'text', text: 'b' }, async () => undefined, undefined, 'form')
  handOverWaiting(shown, old.release()); old.close()
  const next = view(2, { async send(request) { const { generation, a } = request as { generation: number; a: { kind: string; text?: string; node_id?: string } }
    if (generation !== 2) throw new BrowserKernelRequestError({ code: 'user_domain_stale_epoch', message: 'Refresh Browser state' })
    taken.push([a.kind, a.text ?? a.node_id].join(' ')) } }, 'form')
  try { next.adopt(shown.waiting!); await new Promise(resolve => setTimeout(resolve, 60)); assert.deepEqual(taken, [what === 'key' ? 'text a' : 'click new', 'text b']); assert.equal(next.waiting, 0) } finally { next.close() }
})

test('row 1721: the person is told that letters were dropped, not when only a click or a selection was', async () => {
  const dropped: number[] = [], sent: string[] = []
  let time = 0, live = false, page = 'form'
  const make = (max: number) => new MirrorTypingHold({
    now: () => time, maxAgeMs: 60_000, max, retryMs: 5, ready: () => live, page: () => page,
    prepare: (action: HeldAction) => async () => { sent.push(action.kind) }, lost: count => dropped.push(count),
  })
  const settle = () => new Promise(resolve => setTimeout(resolve, 30))
  const moved = make(64)
  moved.hold(click, 'form', () => click); moved.hold({ kind: 'text', text: 'a' }, 'form')
  page = 'other'; live = true; moved.poke(); await settle(); moved.close()
  assert.deepEqual(dropped, [1], 'once for the letter, not for the click')
  dropped.length = 0; live = false
  const late = make(64)
  late.hold({ kind: 'text', text: 'a' }, 'other'); time = 60_001; late.poke(); await settle(); late.close()
  assert.deepEqual(dropped, [1])
  dropped.length = 0
  const full = make(1)
  full.hold(click, 'other', () => click); full.hold(click, 'other', () => click)
  assert.deepEqual(dropped, [], 'a click carries no letters')
  full.hold({ kind: 'text', text: 'a' }, 'other'); full.hold({ kind: 'text', text: 'b' }, 'other'); full.close()
  assert.deepEqual(dropped, [1])
  assert.deepEqual(sent, [])
})
