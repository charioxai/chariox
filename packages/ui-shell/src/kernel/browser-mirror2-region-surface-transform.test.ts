// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2687: root region overlays and held retirement stills keep left/top pinned at 0px and
// position via transform translate(...) so moving/scrolling held pictures never emit synthetic CLS.
import test from 'node:test'
import assert from 'node:assert/strict'
import { openMirror2RegionSurface, releasePatch } from './browser-mirror2-region-surface.js'

interface FakeStyle {
  cssText: string
  writes: Array<[string, string]>
  setProperty(name: string, value: string, priority?: string): void
  getPropertyValue(name: string): string
  getPropertyPriority(name: string): string
  removeProperty(name: string): void
}

function makeStyle(): FakeStyle {
  const map = new Map<string, { value: string; priority: string }>()
  const writes: Array<[string, string]> = []
  return {
    writes,
    get cssText() {
      return [...map.entries()].map(([k, v]) => `${k}:${v.value}${v.priority ? `!${v.priority}` : ''}`).join(';')
    },
    set cssText(text: string) {
      map.clear()
      for (const part of text.split(';')) {
        const i = part.indexOf(':')
        if (i <= 0) continue
        const k = part.slice(0, i).trim()
        const raw = part.slice(i + 1).trim()
        const imp = raw.endsWith('!important')
        map.set(k, { value: imp ? raw.slice(0, -10).trim() : raw, priority: imp ? 'important' : '' })
      }
    },
    setProperty(name: string, value: string, priority = '') {
      writes.push([name, value])
      map.set(name, { value, priority })
    },
    getPropertyValue(name: string) { return map.get(name)?.value ?? '' },
    getPropertyPriority(name: string) { return map.get(name)?.priority ?? '' },
    removeProperty(name: string) { map.delete(name) },
  }
}

function parseTranslate(raw: string): [number, number] {
  const m = /^translate\((-?[\d.]+)px,\s*(-?[\d.]+)px\)$/.exec(raw.trim())
  return m ? [parseFloat(m[1]!), parseFloat(m[2]!)] : [0, 0]
}

function makeHarness(opts: { popover?: boolean; cbOffset?: [number, number]; zoom?: number } = {}) {
  const listeners = new Map<string, Set<() => void>>()
  const rafQueue: Array<() => void> = []
  const usePopover = opts.popover ?? true
  const [cbX, cbY] = opts.cbOffset ?? [0, 0]
  const zoom = opts.zoom ?? 1

  const makeEl = (localName: string, doc: any, rectFn?: () => { x: number; y: number; width: number; height: number }) => {
    const attrs = new Map<string, string>()
    const children: any[] = []
    let popOpen = false
    const style = makeStyle()
    const el: any = {
      nodeType: 1,
      localName,
      tagName: localName.toUpperCase(),
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      ownerDocument: doc,
      parentElement: null as any,
      parentNode: null as any,
      children,
      childNodes: children,
      dataset: {} as Record<string, string>,
      style,
      muted: true,
      autoplay: true,
      controls: false,
      readyState: 4,
      width: 200,
      height: 100,
      srcObject: null as any,
      currentCSSZoom: localName === 'html' ? zoom : undefined,
      get isConnected() {
        let cur: any = this
        while (cur) {
          if (cur === doc.documentElement) return true
          cur = cur.parentElement ?? cur.parentNode
        }
        return false
      },
      append(...nodes: any[]) {
        for (const n of nodes) {
          if (n.parentElement) n.remove()
          n.parentElement = el
          n.parentNode = el
          children.push(n)
        }
      },
      remove() {
        popOpen = false
        const p = el.parentElement
        if (p) {
          const idx = p.children.indexOf(el)
          if (idx >= 0) p.children.splice(idx, 1)
        }
        el.parentElement = null
        el.parentNode = null
      },
      getRootNode() { return doc },
      getAttribute: (name: string) => attrs.get(name) ?? null,
      hasAttribute: (name: string) => attrs.has(name),
      setAttribute: (name: string, value: string) => { attrs.set(name, value) },
      removeAttribute: (name: string) => { attrs.delete(name) },
      matches: (sel: string) => sel === ':popover-open' ? popOpen : false,
      ...(usePopover ? {
        showPopover: () => { popOpen = true },
        hidePopover: () => { popOpen = false },
      } : {}),
      play: () => Promise.resolve(),
      pause: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => true,
      getBoundingClientRect: () => {
        if (rectFn) {
          const r = rectFn()
          return { ...r, left: r.x, top: r.y, right: r.x + r.width, bottom: r.y + r.height }
        }
        const left = (parseFloat(style.getPropertyValue('left')) || 0) * zoom
        const top = (parseFloat(style.getPropertyValue('top')) || 0) * zoom
        const [tx, ty] = parseTranslate(style.getPropertyValue('transform'))
        const x = (popOpen ? 0 : cbX) + left + tx * zoom - view.scrollX
        const y = (popOpen ? 0 : cbY) + top + ty * zoom - view.scrollY
        const w = (parseFloat(style.getPropertyValue('width')) || 200) * zoom
        const h = (parseFloat(style.getPropertyValue('height')) || 100) * zoom
        return { x, y, left: x, top: y, width: w, height: h, right: x + w, bottom: y + h }
      },
      getContext: () => ({ clearRect() {}, drawImage() {}, save() {}, translate() {}, restore() {} }),
      toDataURL: () => 'data:image/jpeg;base64,AAAA',
      captureStream: () => ({
        getTracks: () => [{ stop() {}, requestFrame() {} }],
        getVideoTracks: () => [{ stop() {}, requestFrame() {} }],
      }),
      querySelector: (sel: string) => sel === ':scope > style[data-chariox-region-backdrop]'
        ? children.find(c => c.localName === 'style' && c.hasAttribute('data-chariox-region-backdrop')) ?? null
        : null,
    }
    return el
  }

  const view: any = {
    innerWidth: 1280,
    innerHeight: 800,
    scrollX: 0,
    scrollY: 0,
    devicePixelRatio: 1,
    frameElement: null,
    parent: null as any,
    addEventListener: () => {},
    removeEventListener: () => {},
    requestAnimationFrame: (fn: () => void) => { rafQueue.push(fn); return rafQueue.length },
    cancelAnimationFrame: () => {},
    getComputedStyle: () => ({
      position: 'static',
      overflow: 'visible',
      overflowX: 'visible',
      overflowY: 'visible',
      paddingLeft: '0px',
      paddingTop: '0px',
      borderLeftWidth: '0px',
      borderTopWidth: '0px',
      display: 'block',
      zoom: String(zoom),
    }),
  }
  view.parent = view

  const doc: any = {
    nodeType: 9,
    defaultView: view,
    addEventListener(type: string, fn: () => void) {
      let set = listeners.get(type)
      if (!set) { set = new Set(); listeners.set(type, set) }
      set.add(fn)
    },
    removeEventListener(type: string, fn: () => void) { listeners.get(type)?.delete(fn) },
    createElement: (tag: string) => makeEl(tag, doc),
    querySelector: () => null,
  }
  const html = makeEl('html', doc, () => ({ x: 0, y: 0, width: 1280, height: 800 }))
  const body = makeEl('body', doc, () => ({ x: 0, y: 0, width: 1280, height: 800 }))
  doc.documentElement = html
  doc.body = body
  html.append(body)

  const owner: any = {
    nodeType: 9,
    defaultView: { addEventListener() {}, removeEventListener() {}, devicePixelRatio: 1 },
    addEventListener() {},
    removeEventListener() {},
    createElement: (tag: string) => makeEl(tag, owner),
  }

  const triggerScroll = () => {
    for (const fn of [...(listeners.get('scroll') ?? [])]) fn()
    while (rafQueue.length) rafQueue.shift()!()
  }

  return { doc, owner, html, body, view, makeEl, triggerScroll }
}

test('Row 2687: held retirement still and live overlay pin left/top at 0px and track scroll/movement via transform', async () => {
  const { doc, owner, html, body, view, makeEl, triggerScroll } = makeHarness({ zoom: 1.25 })
  let box = { x: 100, y: 200, width: 300, height: 150 }
  const canvas = makeEl('canvas', doc, () => ({ ...box }))
  body.append(canvas)

  const surface = await openMirror2RegionSurface(canvas, [300, 150], owner, () => () => {}, undefined, true)
  const src: any = { width: 300, height: 150 }
  surface.present(src, { x: 0, y: 0, width: 300, height: 150, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })

  const live = html.children.find((c: any) => c.hasAttribute('data-chariox-region-video'))
  assert.ok(live, 'live overlay mounted')
  assert.equal(live.style.getPropertyValue('left'), '0px')
  assert.equal(live.style.getPropertyValue('top'), '0px')
  assert.equal(live.style.getPropertyValue('transform'), 'translate(80px, 160px)')

  // Close -> held <img> retirement still takes over at the same position.
  surface.close()
  const held = html.children.find((c: any) => c.hasAttribute('data-chariox-region-held'))
  assert.ok(held, 'held retirement still mounted')
  assert.equal(held.style.getPropertyValue('left'), '0px')
  assert.equal(held.style.getPropertyValue('top'), '0px')
  assert.equal(held.style.getPropertyValue('transform'), 'translate(80px, 160px)')

  // Simulate scrolling while a sticky/animated hero picture moves and grows (like docker.com):
  // held still must update only transform/size and never write non-zero left/top.
  held.style.writes.length = 0
  view.scrollY = 120
  box = { x: 100, y: 180, width: 320, height: 170 }
  triggerScroll()

  assert.equal(held.style.getPropertyValue('left'), '0px')
  assert.equal(held.style.getPropertyValue('top'), '0px')
  assert.equal(held.style.getPropertyValue('transform'), 'translate(80px, 240px)')
  const layoutOriginWrites = held.style.writes.filter(([k]: [string, string]) => k === 'left' || k === 'top')
  assert.equal(layoutOriginWrites.length, 0, `follow() must not rewrite left/top on scroll: ${JSON.stringify(layoutOriginWrites)}`)

  releasePatch(canvas)
})

test('Row 2687: non-top-layer containing block correction adjusts transform without moving left/top', async () => {
  const { doc, owner, html, body, makeEl } = makeHarness({ popover: false, cbOffset: [20, 35] })
  const canvas = makeEl('canvas', doc, () => ({ x: 100, y: 200, width: 240, height: 120 }))
  body.append(canvas)

  const surface = await openMirror2RegionSurface(canvas, [240, 120], owner, () => () => {}, undefined, true)
  const src: any = { width: 240, height: 120 }
  surface.present(src, { x: 0, y: 0, width: 240, height: 120, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })

  const live = html.children.find((c: any) => c.hasAttribute('data-chariox-region-video'))
  assert.ok(live)
  assert.equal(live.style.getPropertyValue('left'), '0px')
  assert.equal(live.style.getPropertyValue('top'), '0px')
  assert.equal(live.style.getPropertyValue('transform'), 'translate(80px, 165px)')
  const rect = live.getBoundingClientRect()
  assert.equal(rect.x, 100)
  assert.equal(rect.y, 200)

  surface.close()
  const held = html.children.find((c: any) => c.hasAttribute('data-chariox-region-held'))
  assert.ok(held)
  assert.equal(held.style.getPropertyValue('left'), '0px')
  assert.equal(held.style.getPropertyValue('top'), '0px')
  assert.equal(held.style.getPropertyValue('transform'), 'translate(80px, 165px)')
  const heldRect = held.getBoundingClientRect()
  assert.equal(heldRect.x, 100)
  assert.equal(heldRect.y, 200)

  releasePatch(canvas)
})
