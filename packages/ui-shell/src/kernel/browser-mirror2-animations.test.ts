import test from 'node:test'
import assert from 'node:assert/strict'
import { mirror2AnimationClock, syncMirror2Animations } from './browser-mirror2-animations.js'

const first = { has: () => true }, later = new Set<Element>() // whose records list every animation: all of a first build, none of an update

// The Web Animations surface the clock reads, without a browser; the PR's Chrome proof covers the real engine.
function page() {
  const documentTimeline = {}
  const element = (value?: string) => {
    const attributes = new Map<string, string>(value === undefined ? [] : [[mirror2AnimationClock, value]])
    return {
      ownerDocument: doc, getAttribute: (name: string) => attributes.get(name) ?? null, hasAttribute: (name: string) => attributes.has(name),
      setAttribute: (name: string, text: string) => void attributes.set(name, text), removeAttribute: (name: string) => void attributes.delete(name),
    }
  }
  const doc = { timeline: documentTimeline, documentElement: undefined as unknown }
  const root = element('[]'); doc.documentElement = root
  const animation = (target: unknown, animationName: string, more: { endTime?: number; pseudo?: string; playState?: string; timeline?: unknown } = {}) => ({
    animationName, currentTime: 0, playState: more.playState ?? 'running', timeline: more.timeline ?? documentTimeline,
    effect: { target, pseudoElement: more.pseudo ?? null, getComputedTiming: () => ({ endTime: more.endTime ?? 1100 }) },
  })
  const roots = (...animations: unknown[]) => [{ getAnimations: () => animations } as unknown as DocumentOrShadowRoot]
  return { root, element, animation, roots }
}

test('a copied CSS animation continues at the page\'s own time, matched by name and pseudo-element', () => {
  const { element, animation, roots } = page(), hero = element('[["rise",1100],["spin",70300,"::before"],["grow",250]]')
  const rise = animation(hero, 'rise'), grow = animation(hero, 'grow'), before = animation(hero, 'spin', { pseudo: '::before', endTime: Infinity })
  assert.equal(syncMirror2Animations(roots(rise, grow, before), first, 0), 1)
  assert.deepEqual([rise.currentTime, grow.currentTime, before.currentTime], [1100, 250, 70300])
  assert.equal(hero.hasAttribute(mirror2AnimationClock), false, 'an applied clock is not applied again')
})

test('on a reset an animation the page no longer lists is over; an endless or scroll-driven one is left alone', () => {
  const { element, animation, roots } = page(), target = element()
  const over = animation(target, 'fade', { endTime: 800 }), endless = animation(target, 'spin', { endTime: Infinity }), scrolled = animation(target, 'reveal', { timeline: {} })
  syncMirror2Animations(roots(over, endless, scrolled), first, 0)
  assert.deepEqual([over.currentTime, endless.currentTime, scrolled.currentTime], [800, 0, 0])
})

test('a continued first build ends the unlisted animations of its own elements only', () => {
  const { element, animation, roots } = page(), arrived = element(), present = element()
  const over = animation(arrived, 'fade', { endTime: 800 }), started = animation(present, 'fade', { endTime: 800 })
  syncMirror2Animations(roots(over, started), new Set([arrived as unknown as Element]), 0)
  assert.deepEqual([over.currentTime, started.currentTime], [800, 0])
})

test('an animation that starts in a later update plays from its beginning', () => {
  const { element, animation, roots } = page(), started = animation(element(), 'rise')
  assert.equal(syncMirror2Animations(roots(started), later, 0), 0)
  assert.equal(started.currentTime, 0)
})

test('a clock waits for the sheet that names its animation and then counts the time in between, unless paused', () => {
  const { element, animation, roots } = page(), hero = element('[["rise",300],["hold",400]]')
  assert.equal(syncMirror2Animations(roots(), first, 0), 0)
  const rise = animation(hero, 'rise')
  assert.equal(syncMirror2Animations(roots(rise), later, 200), 0, 'its other animation is still to come')
  assert.equal(rise.currentTime, 500)
  const hold = animation(hero, 'hold', { playState: 'paused' })
  assert.equal(syncMirror2Animations(roots(rise, hold), later, 900), 1)
  assert.deepEqual([rise.currentTime, hold.currentTime], [500, 400])
})

test('without the kernel\'s list, or with a malformed one, animations play as the sheet says', () => {
  const { root, element, animation, roots } = page(); root.removeAttribute(mirror2AnimationClock)
  const plain = animation(element(), 'rise'), malformed = animation(element('{"rise":1}'), 'rise')
  syncMirror2Animations(roots(plain, malformed), first, 0)
  assert.deepEqual([plain.currentTime, malformed.currentTime], [0, 0])
})
