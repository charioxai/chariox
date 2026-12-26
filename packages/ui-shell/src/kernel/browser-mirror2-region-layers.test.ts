// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import { dropMutedLayers, pageOpacity, putMutedLayers } from './browser-mirror2-region-composite.js'
import { withoutLayersFilter, withoutLayersPlan } from './browser-mirror2-region-layers.js'

type Rect = { left: number; top: number; right: number; bottom: number; x: number; y: number; width: number; height: number }

function rectOf(x: number, y: number, width: number, height: number): Rect {
  return { x, y, left: x, top: y, width, height, right: x + width, bottom: y + height }
}

const baseStyle: Record<string, string> = {
  display: 'block',
  visibility: 'visible',
  opacity: '1',
  position: 'static',
  zIndex: 'auto',
  pointerEvents: 'auto',
  overflow: 'visible',
  overflowX: 'visible',
  overflowY: 'visible',
  transform: 'none',
  rotate: 'none',
  scale: 'none',
  filter: 'none',
  backdropFilter: 'none',
  mixBlendMode: 'normal',
  clipPath: 'none',
  maskImage: 'none',
  isolation: 'auto',
  backgroundColor: 'rgba(0, 0, 0, 0)',
  backgroundImage: 'none',
  backgroundClip: 'border-box',
  borderTopWidth: '0px',
  borderRightWidth: '0px',
  borderBottomWidth: '0px',
  borderLeftWidth: '0px',
  borderTopLeftRadius: '0px',
  borderTopRightRadius: '0px',
  borderBottomRightRadius: '0px',
  borderBottomLeftRadius: '0px',
  boxShadow: 'none',
  outlineStyle: 'none',
  content: 'none',
}

function makeScene() {
  const doc = {
    documentElement: null as unknown,
    defaultView: null as unknown,
    elementsFromPoint: () => [] as unknown[],
  }
  const view = {
    innerWidth: 768,
    innerHeight: 842,
    frameElement: null,
    getComputedStyle(el: { _style: Record<string, string>; _mutedAnim?: { effect: object | null }; _pseudo?: Record<string, string> }, pseudo?: string) {
      if (pseudo) return { content: el._pseudo?.[pseudo] ?? 'none' }
      return new Proxy(el._style, {
        get(target, prop: string) {
          if (prop === 'opacity' && el._mutedAnim?.effect) return '0'
          return target[prop] ?? baseStyle[prop] ?? ''
        },
      })
    },
  }
  doc.defaultView = view

  const makeEl = (tag: string, parent: any, rect: Rect, style: Record<string, string> = {}, opts: { children?: number; pseudo?: Record<string, string> } = {}) => {
    const el: any = {
      localName: tag,
      tagName: tag.toUpperCase(),
      nodeType: 1,
      parentElement: parent,
      ownerDocument: doc,
      nextElementSibling: null,
      childNodes: Array.from({ length: opts.children ?? 0 }),
      children: [] as any[],
      offsetWidth: rect.width,
      offsetHeight: rect.height,
      clientLeft: 0,
      clientTop: 0,
      clientWidth: rect.width,
      clientHeight: rect.height,
      _style: { ...baseStyle, ...style },
      _pseudo: opts.pseudo ?? {},
      _mutedAnim: null as null | { effect: object | null; cancelled: boolean; paused: boolean; pause(): void; cancel(): void },
      getBoundingClientRect: () => rect,
      getRootNode: () => doc,
      contains(other: any) {
        for (let at = other; at; at = at.parentElement) if (at === el) return true
        return false
      },
      animate(keyframes: Array<{ opacity?: number }>) {
        const anim = {
          effect: { keyframes } as object | null,
          cancelled: false,
          paused: false,
          pause() { anim.paused = true },
          cancel() { anim.cancelled = true; anim.effect = null; if (el._mutedAnim === anim) el._mutedAnim = null },
        }
        el._mutedAnim = anim
        return anim
      },
    }
    if (parent) {
      if (parent.children.length) parent.children[parent.children.length - 1].nextElementSibling = el
      parent.children.push(el)
    }
    return el
  }

  const html = makeEl('html', null, rectOf(0, 0, 768, 842))
  doc.documentElement = html
  const body = makeEl('body', html, rectOf(0, 0, 768, 842))
  return { doc, view, body, makeEl }
}

test('Row 1106: withoutLayersPlan mutes contained linear-gradient scrims and stays stable across re-evaluation', () => {
  const { doc, view, body, makeEl } = makeScene()
  // Mirrors ubuntu.com stop3 scrolled hero: desktop overflow:hidden clips both video and tint at y=407.5, viewport clips top at y=0.
  const desktop = makeEl('div', body, rectOf(24, -42.5, 720, 450), { position: 'relative', overflowX: 'hidden', overflowY: 'hidden' })
  const wallpaper = makeEl('div', desktop, rectOf(24, -23.8, 720, 448.8), { position: 'absolute' })
  const video = makeEl('video', wallpaper, rectOf(24, -23.8, 720, 448.8))
  const tint = makeEl('div', desktop, rectOf(24, -23.8, 720, 431.3), {
    position: 'absolute',
    pointerEvents: 'none',
    backgroundImage: 'linear-gradient(340deg, rgba(233, 84, 32, 0.64) 27%, rgba(233, 84, 32, 0) 74%)',
  })
  doc.elementsFromPoint = () => [video, wallpaper, desktop, body]

  const first = withoutLayersPlan(video)
  assert.equal(first.filter, null)
  assert.deepEqual(first.muted, [tint])

  const owner = {}
  putMutedLayers(video, owner, first.muted)
  assert.ok(tint._mutedAnim && tint._mutedAnim.paused && !tint._mutedAnim.cancelled)
  assert.equal(pageOpacity(tint, view.getComputedStyle(tint) as unknown as CSSStyleDeclaration), 1)

  // Re-evaluating while already muted must still select `tint` instead of oscillating off.
  const second = withoutLayersPlan(video)
  assert.deepEqual(second.muted, [tint])

  // Closing the owning surface cancels the mute animation; an unrelated owner does not.
  dropMutedLayers(video, {})
  assert.equal(tint._mutedAnim.cancelled, false)
  dropMutedLayers(video, owner)
  assert.equal(tint._mutedAnim, null)
})

test('Row 1106: withoutLayersPlan does not mute wider backdrops, non-empty overlays, or pseudo-element overlays', () => {
  const { doc, view, body, makeEl } = makeScene()
  const video = makeEl('video', body, rectOf(40, 100, 320, 180))
  // Full-viewport translucent grey backdrop extends outside the video: must stay on brightness/contrast filter, never muted.
  const backdrop = makeEl('div', body, rectOf(0, 0, 768, 842), {
    position: 'fixed',
    backgroundColor: 'rgba(20, 20, 20, 0.5)',
  })
  // Gradient overlay with child text over video: must not be muted (would hide its child content).
  const labeled = makeEl('div', body, rectOf(40, 100, 320, 180), {
    position: 'absolute',
    pointerEvents: 'none',
    backgroundImage: 'linear-gradient(180deg, rgba(0, 0, 0, 0), rgba(0, 0, 0, 0.5))',
  }, { children: 1 })
  // Gradient overlay with ::after content: must not be muted.
  const pseudo = makeEl('div', body, rectOf(40, 100, 320, 180), {
    position: 'absolute',
    pointerEvents: 'none',
    backgroundImage: 'linear-gradient(180deg, rgba(0, 0, 0, 0), rgba(0, 0, 0, 0.5))',
  }, { pseudo: { '::after': '"badge"' } })
  doc.elementsFromPoint = () => [backdrop, video, body]

  const plan = withoutLayersPlan(video)
  assert.deepEqual(plan.muted, [])
  assert.ok(plan.filter && plan.filter.includes('brightness('), `expected grey backdrop filter, got ${plan.filter}`)
  assert.equal(withoutLayersFilter(video), plan.filter)
  assert.ok(labeled && pseudo)
})
