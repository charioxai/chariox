// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test, { type TestContext } from 'node:test'
import { Mirror2FilmBelow, type FilmAnswer, type FilmSpot } from './browser-mirror2-film-below.js'

const PLACE: FilmSpot = { place: [0, 100, 360, 200], view: [360, 760] }

/** A page with one video of 50 pictures a second, which rest while its film shows. `log` holds the hole's changes and the requests, in order. */
function rig(t: TestContext, answers: (spot?: FilmSpot) => FilmAnswer | Promise<FilmAnswer> = spot => ({ film: Boolean(spot), pictures: 180 })) {
  t.mock.timers.enable({ apis: ['setInterval', 'setTimeout'] })
  const log: string[] = []
  let now = 0, spot: FilmSpot | undefined = PLACE, moved = () => {}, scrolls = () => {}, moves = 0, unwatched = false
  let painted: () => Promise<void> = async () => {}, cleared: () => Promise<void> = async () => {}
  const film = new Mirror2FilmBelow({
    spot: () => spot,
    open: () => { log.push('open') }, close: () => { log.push('close'); return cleared() },
    painted: () => { log.push('painted?'); return painted() },
    watch: (a, b) => { moved = a; scrolls = b; return () => { unwatched = true } },
  }, async at => { log.push(at ? 'ask' : 'end'); return answers(at) }, () => { moves += 1 }, () => now)
  const settle = async () => { for (let i = 0; i < 8; i += 1) await Promise.resolve() }
  const pass = async (ms: number) => { for (let at = 0; at < ms; at += 10) { now += 10; t.mock.timers.tick(10); await settle() } }
  t.after(() => { void film.close() })
  return {
    film, log, pass, settle,
    play: async (pictures: number, gap = 20) => { for (let i = 0; i < pictures; i += 1) { await pass(gap); if (!film.below) film.presented(); await settle() } },
    place: (next?: FilmSpot) => { spot = next }, moved: () => moved(), scrolls: () => scrolls(),
    paintedBy: (next: () => Promise<void>) => { painted = next }, clearedBy: (next: () => Promise<void>) => { cleared = next },
    get moves() { return moves }, get unwatched() { return unwatched },
  }
}

test('row 1363: a running video gets its hole only once its film is on the screen', async t => {
  let shown: (answer: FilmAnswer) => void = () => {}
  const r = rig(t, spot => spot ? new Promise(resolve => { shown = resolve }) : {})
  await r.play(11)
  assert.deepEqual(r.log, [], 'eleven pictures are not yet a running video')
  await r.play(3)
  assert.deepEqual(r.log, ['ask'], 'asked once, and no hole over nothing')
  shown({ film: true }); await r.settle()
  assert.deepEqual(r.log, ['ask', 'open'])
  assert.equal(r.film.below, true)
})

test('row 1363: a slow video, a small one, one off the screen and one a person just moved keep their own pictures', async t => {
  const r = rig(t)
  await r.play(30, 120)
  r.place({ place: [0, 0, 300, 100], view: PLACE.view }); await r.play(30)
  r.place(undefined); await r.play(30)
  r.place(PLACE); r.scrolls(); await r.play(30)
  assert.deepEqual(r.log, [])
  await r.play(10)
  assert.deepEqual(r.log, ['ask', 'open'])
})

test('row 1363: a scroll asks for own pictures, closes the hole only over a painted one and only then lets the film go', async t => {
  const r = rig(t)
  await r.play(12); await r.pass(1000)
  let paint = () => {}
  r.paintedBy(() => new Promise<void>(resolve => { paint = resolve }))
  r.log.length = 0
  r.scrolls(); r.scrolls(); await r.pass(50)
  assert.deepEqual(r.log, ['end'], 'one request for pictures; the hole stays open over the film')
  r.film.presented(); await r.pass(20)
  assert.deepEqual(r.log, ['end', 'painted?'])
  let clear = () => {}
  r.clearedBy(() => new Promise<void>(resolve => { clear = resolve }))
  paint(); await r.pass(30)
  assert.deepEqual(r.log, ['end', 'painted?', 'close'], 'the film stays until the page without its hole is on the screen')
  clear(); await r.settle()
  assert.deepEqual(r.log, ['end', 'painted?', 'close', 'end'])
  r.paintedBy(async () => {}); r.clearedBy(async () => {}); r.log.length = 0
  await r.play(28)
  assert.deepEqual(r.log, [], 'quiet for a while first')
  await r.play(10)
  assert.deepEqual(r.log, ['ask', 'open'], 'and then the film comes back without a penalty')
})

test('row 1363: a video that pauses while its film leaves shows the last picture, never an empty hole', async t => {
  const r = rig(t)
  await r.play(12); await r.pass(500); r.log.length = 0
  r.scrolls(); await r.pass(1300)
  assert.deepEqual(r.log, ['end', 'painted?', 'close', 'end'])
})

test('row 1363: when Chariox ends the film, the first own picture closes the hole', async t => {
  const r = rig(t)
  await r.play(12); await r.pass(1000); r.log.length = 0
  r.film.presented(); await r.settle()
  assert.deepEqual(r.log, ['painted?', 'close', 'end'])
  await r.play(100)
  assert.deepEqual(r.log, ['painted?', 'close', 'end'], 'not asked again at once')
  await r.play(200)
  assert.deepEqual(r.log.slice(3), ['ask', 'open'])
})

test('row 1363: a late picture from before the film is checked, not taken for the end', async t => {
  let gone = false
  const r = rig(t, spot => ({ film: Boolean(spot) && !gone }))
  await r.play(12); r.log.length = 0
  await r.pass(20); r.film.presented(); await r.settle()
  assert.deepEqual(r.log, ['ask']); assert.equal(r.film.below, true)
  gone = true; await r.pass(20); r.film.presented(); await r.settle()
  assert.deepEqual(r.log, ['ask', 'ask', 'painted?', 'close', 'end']); assert.equal(r.film.below, false)
})

test('row 1363: a film whose hole moved without any event is noticed within half a second', async t => {
  const r = rig(t)
  await r.play(12); await r.pass(600); r.log.length = 0
  r.place({ place: [0, 90, 360, 200], view: PLACE.view }); await r.pass(500)
  assert.deepEqual(r.log, ['end'])
})

test('row 1363: a page whose styles change around a still video keeps its film', async t => {
  const r = rig(t)
  r.moved(); await r.play(45); assert.deepEqual(r.log, ['ask', 'open'])
  for (let i = 0; i < 40; i += 1) { r.moved(); await r.pass(50) }
  assert.equal(r.film.below, true)
})

test('row 1363: the place moved while Chariox was asked, so no hole opens', async t => {
  let shown: (answer: FilmAnswer) => void = () => {}
  const r = rig(t, spot => spot ? new Promise(resolve => { shown = resolve }) : {})
  await r.play(12)
  r.scrolls(); shown({ film: true }); await r.settle()
  assert.deepEqual(r.log, ['ask', 'end']); assert.equal(r.film.below, false)
})

test('row 1363: a screen program that cannot is never asked again; other refusals wait longer each time', async t => {
  let refused = 'busy'
  const r = rig(t, () => ({ film: false, refused }))
  await r.play(12); assert.equal(r.log.length, 1)
  await r.play(240); assert.equal(r.log.length, 1)
  await r.play(20); assert.equal(r.log.length, 2)
  await r.play(480); assert.equal(r.log.length, 2)
  refused = 'unsupported'
  await r.play(60); assert.equal(r.log.length, 3)
  await r.play(8000); assert.equal(r.log.length, 3)
  assert.equal(r.log.includes('open'), false)
})

test('row 1363: a request that fails leaves the page as it was', async t => {
  const r = rig(t, async () => { throw Error('gone') })
  await r.play(20)
  assert.deepEqual(r.log, ['ask'])
})

test('row 1363: the phone stays awake for a running film and may sleep under a paused one', async t => {
  let pictures = 180
  const r = rig(t, spot => ({ film: Boolean(spot), pictures }))
  await r.play(12); await r.pass(3000)
  assert.equal(r.moves, 10)
  pictures = 0; await r.pass(9000)
  assert.equal(r.moves, 10); assert.equal(r.film.below, true)
})

test('row 1363: closing the region closes the hole, and the next video may have a film', async t => {
  const first = rig(t)
  await first.play(12)
  const log: string[] = []
  let now = 0
  const second = new Mirror2FilmBelow({ spot: () => PLACE, open: () => { log.push('open') }, close: async () => {}, painted: async () => {}, watch: () => () => {} }, async () => { log.push('ask'); return { film: true } }, undefined, () => now)
  const play = async () => { for (let i = 0; i < 12 && !second.below; i += 1) { now += 20; second.presented(); await first.settle() } }
  await play(); assert.deepEqual(log, [], 'one film at a time')
  first.log.length = 0; void first.film.close()
  assert.deepEqual(first.log, ['close']); assert.equal(first.unwatched, true)
  await play(); assert.deepEqual(log, ['ask', 'open'])
  void second.close()
})

test('row 1363: a region that closes waits with its film until the hole has left the screen', async t => {
  const r = rig(t)
  await r.play(12)
  let clear = () => {}, may = false
  r.clearedBy(() => new Promise<void>(resolve => { clear = resolve }))
  void r.film.close().then(() => { may = true })
  await r.settle(); assert.equal(may, false)
  clear(); await r.settle(); assert.equal(may, true)
})

test('row 1363: a menu over the video ends its film within half a second, and it comes back once the menu is gone', async t => {
  const r = rig(t)
  await r.play(12); await r.pass(1000)
  r.log.length = 0
  r.place(undefined); await r.pass(500)
  assert.deepEqual(r.log, ['end'], 'own pictures are asked for')
  await r.play(80)
  assert.deepEqual(r.log, ['end', 'painted?', 'close', 'end'], 'no film while it is covered')
  r.place(PLACE); await r.play(70)
  assert.deepEqual(r.log.slice(4), ['ask', 'open'])
})

test('row 1363: a covered video is not looked for again with every picture', async t => {
  let looks = 0
  t.mock.timers.enable({ apis: ['setInterval', 'setTimeout'] })
  let now = 0
  const film = new Mirror2FilmBelow({ spot: () => { looks += 1; return undefined }, open() {}, close: async () => {}, painted: async () => {}, watch: () => () => {} }, async () => ({}), () => {}, () => now)
  for (let i = 0; i < 300; i += 1) { now += 16; film.presented() }
  assert.ok(looks > 2 && looks < 10, `${looks} looks in 5 s`)
  await film.close()
})
