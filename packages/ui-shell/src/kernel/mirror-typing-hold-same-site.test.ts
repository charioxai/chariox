// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { BrowserKernelRequestError } from '@chariox/kernel-transport/browser-kernel-errors'
import { BrowserNetworkError } from '@chariox/kernel-transport/errors'
import { notePageSite } from './mirror-input-page.js'
import { MirrorTypingHold, type HeldAction, type Pin } from './mirror-typing-hold.js'

notePageSite('r1667-a', 'https://same.example/a')
notePageSite('r1667-b', 'https://same.example/b')
notePageSite('r1667-other', 'https://other.example/b')

const click: HeldAction = { kind: 'click', node_id: 'n7', x: 10, y: 10 }
const pinClick: Pin = () => ({ ...click })

test('reconciled in-flight click refused with user_domain_stale_reference re-binds to focus on same-site page and keeps typing', async () => {
  let page = 'r1667-a'
  let live = false
  const played: string[] = []
  const refusals: string[] = []
  const hold = new MirrorTypingHold({
    now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5,
    ready: () => live,
    page: () => page,
    isTextEditable: nodeId => nodeId === 'n7',
    prepare: (action: HeldAction) => async () => {
      played.push(action.kind === 'text' ? action.text : `${action.kind}${'node_id' in action ? ' ' + action.node_id : ''}`)
    },
    refused: error => refusals.push(error.code ?? ''),
  })

  // Ticket 1: written in-flight click times out on r1667-a, then its receipt reconciliation on r1667-b returns user_domain_stale_reference.
  let calls = 0
  const send = Object.assign(async () => {
    calls++
    if (calls === 1) throw new BrowserNetworkError('kernel', 'kernel request timed out')
    throw new BrowserKernelRequestError({ code: 'user_domain_stale_reference', message: 'User-domain request refused' })
  }, { written: () => true })

  await hold.send(click, send, 'held', 'r1667-a', pinClick)
  for (const text of ['m', 'a', 'd', 'e']) hold.hold({ kind: 'text', text }, 'r1667-a')

  page = 'r1667-b'
  live = true
  hold.poke()
  await new Promise(resolve => setTimeout(resolve, 40))
  hold.close()

  assert.deepEqual(played, ['focus n7', 'm', 'a', 'd', 'e'])
  assert.deepEqual(refusals, [])
})

test('reconciled in-flight click refused with user_domain_stale_reference still drops on another site (o#3644 guard)', async () => {
  let page = 'r1667-a'
  let live = false
  const played: string[] = []
  const hold = new MirrorTypingHold({
    now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5,
    ready: () => live,
    page: () => page,
    isTextEditable: nodeId => nodeId === 'n7',
    prepare: (action: HeldAction) => async () => {
      played.push(action.kind === 'text' ? action.text : action.kind)
    },
  })

  let calls = 0
  const send = Object.assign(async () => {
    calls++
    if (calls === 1) throw new BrowserNetworkError('kernel', 'kernel request timed out')
    throw new BrowserKernelRequestError({ code: 'user_domain_stale_reference', message: 'User-domain request refused' })
  }, { written: () => true })

  await hold.send(click, send, 'held', 'r1667-a', pinClick)
  for (const text of ['m', 'a', 'd', 'e']) hold.hold({ kind: 'text', text }, 'r1667-a')

  page = 'r1667-other'
  live = true
  hold.poke()
  await new Promise(resolve => setTimeout(resolve, 40))
  hold.close()

  assert.deepEqual(played, [])
})

test('in-flight click returning user_domain_stale_reference while typing is already held behind it keeps typing on same site and drops on another site', async () => {
  for (const [nextPage, expected] of [['r1667-b', ['focus n7', 'm', 'a', 'd', 'e']], ['r1667-other', []]] as const) {
    let page = 'r1667-a'
    let live = false
    const played: string[] = []
    const hold = new MirrorTypingHold({
      now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5,
      ready: () => live,
      page: () => page,
      isTextEditable: nodeId => nodeId === 'n7',
      prepare: (action: HeldAction) => async () => {
        played.push(action.kind === 'text' ? action.text : `${action.kind}${'node_id' in action ? ' ' + action.node_id : ''}`)
      },
    })

    let rejectClick!: (err: unknown) => void
    const send = Object.assign(() => new Promise<void>((_, reject) => { rejectClick = reject }), { written: () => true })
    const inFlight: Promise<unknown> = hold.send(click, send, 'held', 'r1667-a', pinClick)
    for (const text of ['m', 'a', 'd', 'e']) hold.hold({ kind: 'text', text }, 'r1667-a')

    rejectClick(new BrowserKernelRequestError({ code: 'user_domain_stale_reference', message: 'User-domain request refused' }))
    assert.equal(await inFlight, 'held')

    page = nextPage
    live = true
    hold.poke()
    await new Promise(resolve => setTimeout(resolve, 40))
    hold.close()

    assert.deepEqual(played, [...expected])
  }
})

test('repeated user_domain_stale_reference on the same page eventually drops dependents instead of looping forever', async () => {
  const refusals: string[] = []
  let attempts = 0
  const hold = new MirrorTypingHold({
    now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5,
    ready: () => true,
    page: () => 'r1667-b',
    isTextEditable: nodeId => nodeId === 'n7',
    prepare: () => async () => {
      attempts++
      throw new BrowserKernelRequestError({ code: 'user_domain_stale_reference', message: 'User-domain request refused' })
    },
    refused: error => refusals.push(error.code ?? ''),
  })

  hold.hold(click, 'r1667-a', pinClick)
  hold.hold({ kind: 'text', text: 'x' }, 'r1667-a')
  hold.poke()
  await new Promise(resolve => setTimeout(resolve, 120))
  hold.close()

  assert.ok(attempts >= 6 && attempts <= 8, `expected bounded stale retries, got ${attempts}`)
  assert.deepEqual(refusals, ['user_domain_stale_reference'])
  assert.equal(hold.waiting, 0)
})

test('reconciled cross-document stale click onto a non-editable button drops click and dependent typing', async () => {
  let page = 'r1667-a'
  let live = false
  const played: string[] = []
  const refusals: string[] = []
  const buttonClick: HeldAction = { kind: 'click', node_id: 'n-btn', x: 10, y: 10 }
  const hold = new MirrorTypingHold({
    now: () => 0, maxAgeMs: 60_000, max: 64, retryMs: 5,
    ready: () => live,
    page: () => page,
    isTextEditable: nodeId => nodeId === 'n7',
    prepare: (action: HeldAction) => async () => {
      played.push(action.kind === 'text' ? action.text : `${action.kind}${'node_id' in action ? ' ' + action.node_id : ''}`)
    },
    refused: error => refusals.push(error.code ?? ''),
  })

  let calls = 0
  const send = Object.assign(async () => {
    calls++
    if (calls === 1) throw new BrowserNetworkError('kernel', 'kernel request timed out')
    throw new BrowserKernelRequestError({ code: 'user_domain_stale_reference', message: 'User-domain request refused' })
  }, { written: () => true })

  await hold.send(buttonClick, send, 'held', 'r1667-a', () => ({ ...buttonClick }))
  for (const text of ['m', 'a', 'd', 'e']) hold.hold({ kind: 'text', text }, 'r1667-a')

  page = 'r1667-b'
  live = true
  hold.poke()
  await new Promise(resolve => setTimeout(resolve, 40))
  hold.close()

  assert.deepEqual(played, [])
  assert.deepEqual(refusals, ['mirror_focus_refused'])
})
