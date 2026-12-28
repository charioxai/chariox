// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { LOCAL_DAEMON_PROTOCOL_VERSION } from '@chariox/kernel-client/kernel-types'
import assert from 'node:assert/strict'
import test from 'node:test'
import { attachBrowserMirror2 } from './browser-mirror2.js'

type Command = Record<string, unknown> & { op: string }
const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))
const packet = (sequence: number, reset: boolean) => reset
  ? { wire: 2, subscription_id: 's', tab_id: 't', generation: 1, document_id: 'd', sequence, base_sequence: null, reset, css_width: 1280, css_height: 800, device_scale_factor: 1, scroll: [0, 0], focused: null, selection: null, root: 'n1', nodes: [[1, 0, 1], [1, 1, 'html']], ops: [], resources: [], tiles: [], snapshot_complete: true }
  : { wire: 2, sequence, ops: [] }

/** A page copy of a page that answers its first question (or not even that) and then hangs. `open` holds what the kernel has not answered. */
async function hangingCopy(answersFirst = true, protocolVersion: number = LOCAL_DAEMON_PROTOCOL_VERSION) {
  let shown = true, first = answersFirst
  const open: Array<{ command: Command; end(): void }> = []
  const transport = { protocolVersion, request: async (request: unknown) => {
    const command = (request as { KernelBrowser: { command: Command } }).KernelBrowser.command
    if (command.op !== 'mirror_next') return { KernelBrowser: { result: command.op === 'mirror_subscribe' ? { subscription_id: 's' } : {} } }
    if (first) { first = false; return { KernelBrowser: { result: packet(1, true) } } }
    // Given back, a question is answered with the packet the copy already has.
    return new Promise(resolve => { const entry = { command, end: () => { open.splice(open.indexOf(entry), 1); resolve({ KernelBrowser: { result: { wire: 2, sequence: command.after_sequence } } }) } }; open.push(entry) })
  } }
  const renderer = () => ({ frame: { dataset: {} } as unknown as HTMLIFrameElement, ready: async () => {}, close: () => {}, apply: async () => {} })
  const failures: unknown[] = []
  const mirror = await attachBrowserMirror2(transport as never, {} as HTMLElement, { tab_id: 't', generation: 1, device_scale_factor: 1 } as never, { failure: error => failures.push(error), diagnostic: (stage, error) => failures.push([stage, error]) },
    { waitMs: 200, renderer: renderer as never, liveCredits: () => shown ? Number.POSITIVE_INFINITY : 1 })
  for (let i = 0; i < 100 && open.length < (answersFirst ? 8 : 1); i++) await pause(5)
  return { mirror, open, failures, hide: (left = false) => { shown = false; mirror.rest({ left }) }, show: () => { shown = true; mirror.wake() } }
}

test('row 1905: a hidden copy of a page that hangs asks one last question and opens no more, however long it hangs', async () => {
  const copy = await hangingCopy()
  assert.equal(copy.open.length, 8, 'the shown page has its full window')
  copy.hide(); await pause(20)
  assert.equal(copy.open.length, 9)
  assert.equal(copy.open.at(-1)!.command.flush, true)
  // The kernel ends what queued behind the question the page holds; the copy must not ask again for each.
  for (const entry of copy.open.slice(1, 8)) entry.end()
  await pause(1600) // longer than the wait plus the time after which a shown copy asks for a lost answer again
  assert.equal(copy.open.length, 2, JSON.stringify(copy.open.map(entry => entry.command)))
  assert.deepEqual(copy.failures, [], 'the copy lives on: given up, its Tab would open a video of the page that hangs')
  await copy.mirror.close()
})

test('row 1905: hiding and showing a page that hangs again and again does not pile questions up', async () => {
  const copy = await hangingCopy()
  for (let i = 0; i < 6; i++) { copy.hide(); await pause(5); copy.show(); await pause(5) }
  assert.equal(copy.open.filter(entry => entry.command.flush).length, 1)
  assert.equal(copy.open.length, 9)
  await copy.mirror.close()
})

test('row 1905: a copy shown again asks at full pace again', async () => {
  const copy = await hangingCopy()
  copy.hide(); await pause(20)
  for (const entry of copy.open.slice(1, 8)) entry.end()
  await pause(20)
  copy.show(); await pause(20)
  assert.equal(copy.open.filter(entry => !entry.command.flush).length, 8)
  await copy.mirror.close()
})

const flushes = (copy: Awaited<ReturnType<typeof hangingCopy>>) => copy.open.filter(entry => entry.command.flush)

test('row 1905: the kernel is told of every hide, also when only one question is open or an earlier flush still waits', async () => {
  const copy = await hangingCopy()
  copy.hide(); await pause(20)
  for (const entry of copy.open.slice(1)) entry.end()
  await pause(20)
  assert.equal(copy.open.length, 1)
  copy.hide(); await pause(20)
  assert.equal(flushes(copy).length, 1, 'one question open: told all the same')
  copy.show(); await pause(5); copy.hide(); await pause(20)
  assert.equal(flushes(copy).length, 1, 'the earlier flush still waits')
  flushes(copy)[0]!.end(); await pause(20)
  assert.equal(flushes(copy).length, 1, 'told once that is answered')
  copy.show(); flushes(copy)[0]!.end(); await pause(20)
  assert.equal(flushes(copy).length, 0, 'a page that is seen again tells nothing')
  await copy.mirror.close()
})

test('row 1905: a page that is seen asks on after a flush, however long it was quiet, so the kernel does not take it for a hide', async () => {
  const copy = await hangingCopy()
  await pause(3100) // quiet long enough to keep to one question
  for (const entry of [...copy.open]) entry.end()
  await pause(50)
  assert.equal(copy.open.length, 1)
  const before = copy.open.length
  void copy.mirror.synchronize().catch(() => {}); await pause(20)
  const after = copy.open.slice(before)
  assert.equal(after[0]!.command.flush, true)
  assert.ok(after.filter(entry => !entry.command.flush).length >= 2, `${after.length} questions`)
  await copy.mirror.close()
})

test('row 1905: a page hidden before its first packet is not asked for as a whole a second time', async () => {
  const copy = await hangingCopy(false)
  assert.deepEqual(copy.open.map(entry => entry.command.after_sequence), [0], 'the first question asks for the whole page')
  for (let i = 0; i < 3; i++) { copy.hide(); await pause(10); copy.show(); await pause(10) }
  copy.hide(); await pause(20)
  assert.equal(copy.open.length, 1, JSON.stringify(copy.open.map(entry => entry.command)))
  await copy.mirror.close()
})

test('row 2285 / 1826: rest({ left: true }) sends flush:true + left:true while plain rest() and synchronize() omit left', async () => {
  const copy = await hangingCopy()
  // Dark screen: plain rest() omits left.
  copy.hide(); await pause(20)
  const darkFlush = flushes(copy).at(-1)!
  assert.equal(darkFlush.command.flush, true)
  assert.equal(darkFlush.command.left, undefined, 'plain rest() (dark screen) omits left')
  for (const entry of [...copy.open]) entry.end()
  await pause(20)

  // Wake then leave (Home / lit lock): rest({ left: true }) sends flush:true and left:true.
  copy.show(); await pause(20)
  copy.mirror.rest({ left: true }); await pause(20)
  const leftFlush = flushes(copy).at(-1)!
  assert.equal(leftFlush.command.flush, true)
  assert.equal(leftFlush.command.left, true, 'rest({ left: true }) sends left:true')
  for (const entry of [...copy.open]) entry.end()
  await pause(20)

  // Handover synchronize() omits left.
  copy.show(); await pause(20)
  void copy.mirror.synchronize().catch(() => {}); await pause(20)
  const syncFlush = flushes(copy).at(-1)!
  assert.equal(syncFlush.command.flush, true)
  assert.equal(syncFlush.command.left, undefined, 'synchronize() omits left')
  await copy.mirror.close()
})

for (const protocol of [1103, LOCAL_DAEMON_PROTOCOL_VERSION]) {
  test(`Home marks the flush and warm poll only on a host that accepts left (protocol ${protocol})`, async () => {
    const copy = await hangingCopy(true, protocol)
    const expected = protocol === LOCAL_DAEMON_PROTOCOL_VERSION ? true : undefined
    try {
      copy.hide(true)
      assert.equal(flushes(copy).at(-1)!.command.left, expected)
      for (const pending of [...copy.open]) pending.end()
      await pause(20)
      assert.equal(copy.open.length, 1)
      const warm = copy.open[0]
      assert.equal(warm.command.flush, undefined)
      assert.equal(warm.command.left, expected)
      copy.show()
      await pause(20)
      const visible = copy.open.filter(item => item !== warm && !item.command.flush)
      assert.ok(visible.length > 0)
      assert.ok(visible.every(item => item.command.left === undefined))
    } finally { await copy.mirror.close() }
  })
}

test('a hidden copy marks its resend as hidden, a copy seen again does not', async () => {
  let shown = false, fail = false
  const asked: Command[] = []
  const transport = { protocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION, request: async (request: unknown) => {
    const command = (request as { KernelBrowser: { command: Command } }).KernelBrowser.command
    if (command.op !== 'mirror_next') return { KernelBrowser: { result: command.op === 'mirror_subscribe' ? { subscription_id: 's' } : {} } }
    asked.push(command)
    if (asked.length === 1) return { KernelBrowser: { result: packet(1, true) } }
    if (fail) { fail = false; throw Error('socket lost') }
    return new Promise(() => {})
  } }
  const renderer = () => ({ frame: { dataset: {} } as unknown as HTMLIFrameElement, ready: async () => {}, close: () => {}, apply: async () => {} })
  const attach = async () => { asked.length = 0; fail = true
    const mirror = await attachBrowserMirror2(transport as never, {} as HTMLElement, { tab_id: 't', generation: 1, device_scale_factor: 1 } as never, { failure: () => {}, diagnostic: () => {} } as never,
      { waitMs: 200, renderer: renderer as never, liveCredits: () => shown ? Number.POSITIVE_INFINITY : 1 })
    for (let i = 0; i < 100 && !asked.some(command => command.resend); i++) await pause(10)
    await mirror.close()
    return asked.find(command => command.resend)
  }
  const hidden = await attach()
  assert.equal(hidden?.left, true)
  shown = true
  const seen = await attach()
  assert.equal(seen?.resend, true)
  assert.equal(seen?.left, undefined)
})

test('row 2285: phone kiosk sends left:false on visible polls and dark-screen rest, left:true on Home/lit-lock; computer omits left', async () => {
  const storage = new Map<string, string>()
  const kioskContainer = {
    ownerDocument: {
      defaultView: {
        location: { href: 'http://127.0.0.1:44123/terminal?local_ui=1&kiosk=1' },
        sessionStorage: {
          getItem: (k: string) => storage.get(k) ?? null,
          setItem: (k: string, v: string) => { storage.set(k, String(v)) },
        },
      },
    },
  } as unknown as HTMLElement
  const asked: Command[] = []
  let shown = true
  const transport = {
    protocolVersion: LOCAL_DAEMON_PROTOCOL_VERSION,
    request: async (request: unknown) => {
      const command = (request as { KernelBrowser: { command: Command } }).KernelBrowser.command
      if (command.op !== 'mirror_next') return { KernelBrowser: { result: command.op === 'mirror_subscribe' ? { subscription_id: 's' } : {} } }
      asked.push(command)
      if (asked.length === 1) return { KernelBrowser: { result: packet(1, true) } }
      if (command.flush) return { KernelBrowser: { result: { wire: 2, sequence: command.after_sequence } } }
      return new Promise(() => {})
    },
  }
  const renderer = () => ({ frame: { dataset: {} } as unknown as HTMLIFrameElement, ready: async () => {}, close: () => {}, apply: async () => {} })
  const mirror = await attachBrowserMirror2(transport as never, kioskContainer, { tab_id: 't', generation: 1, device_scale_factor: 2 } as never, { failure: () => {}, diagnostic: () => {} } as never,
    { waitMs: 200, renderer: renderer as never, liveCredits: () => shown ? Number.POSITIVE_INFINITY : 1 })
  try {
    await pause(20)
    const visiblePolls = asked.filter(c => !c.flush)
    assert.ok(visiblePolls.length > 0, 'phone kiosk sent visible mirror_next polls')
    assert.ok(visiblePolls.every(c => c.left === false), 'phone kiosk visible polls send left:false')

    shown = false
    mirror.rest()
    await pause(20)
    const darkFlush = asked.filter(c => c.flush).at(-1)!
    assert.equal(darkFlush.left, false, 'phone kiosk dark-screen rest() sends left:false')

    shown = true
    mirror.wake()
    await pause(20)
    shown = false
    mirror.rest({ left: true })
    await pause(20)
    const homeFlush = asked.filter(c => c.flush).at(-1)!
    assert.equal(homeFlush.left, true, 'phone kiosk Home/lit-lock rest({ left: true }) sends left:true')
  } finally {
    await mirror.close()
  }
})
