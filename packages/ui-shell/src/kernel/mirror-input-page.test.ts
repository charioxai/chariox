// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { notePageSite, staysOnSite } from './mirror-input-page.js'
import { MirrorTypingHold, type HeldAction, type Pin } from './mirror-typing-hold.js'

const pages = { form: 'https://a.example/form', next: 'https://a.example/next', other: 'https://b.example/form', port: 'https://a.example:8443/form', blank: 'about:blank' }
for (const [id, url] of Object.entries(pages)) notePageSite(id, url)
notePageSite('unnamed', undefined)

/** The queue with the document that takes input now; every field of the old page is found again on the new one. */
function queue(start: string) {
  let page: string | undefined = start, live = false
  const played: string[] = []
  const hold = new MirrorTypingHold({
    now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5, ready: () => live, page: () => page,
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

test('row 1721: the person is told that letters were dropped, not when only a click or a selection was', async () => {
  const dropped: string[] = [], sent: string[] = []
  let time = 0, live = false, page = 'form'
  const make = (max: number) => new MirrorTypingHold({
    now: () => time, maxAgeMs: 60_000, max, retryMs: 5, ready: () => live, page: () => page,
    prepare: (action: HeldAction) => async () => { sent.push(action.kind) }, dropped: reason => dropped.push(reason),
  })
  const settle = () => new Promise(resolve => setTimeout(resolve, 30))
  const moved = make(64)
  moved.hold(click, 'form', () => click); moved.hold({ kind: 'text', text: 'a' }, 'form')
  page = 'other'; live = true; moved.poke(); await settle(); moved.close()
  assert.deepEqual(dropped, ['other_site'], 'once for the letter, not for the click')
  dropped.length = 0; live = false
  const late = make(64)
  late.hold({ kind: 'text', text: 'a' }, 'other'); time = 60_001; late.poke(); await settle(); late.close()
  assert.deepEqual(dropped, ['expired'])
  dropped.length = 0
  const full = make(1)
  full.hold(click, 'other', () => click); full.hold(click, 'other', () => click)
  assert.deepEqual(dropped, [], 'a click carries no letters')
  full.hold({ kind: 'text', text: 'a' }, 'other'); full.hold({ kind: 'text', text: 'b' }, 'other'); full.close()
  assert.deepEqual(dropped, ['expired'])
  assert.deepEqual(sent, [])
})
