// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Row 2423: outside-fullscreen region overlays and retirement holds must never paint above a fullscreen element
// or linger at stale collapsed coordinates after fullscreen exit.
import test from 'node:test'
import assert from 'node:assert/strict'
import { BrowserMirror2Renderer } from './browser-mirror2.js'
import { openMirror2RegionSurface } from './browser-mirror2-region-surface.js'
import type { Mirror2Record } from './browser-mirror2-types.js'

interface FakeStyle {
  cssText: string
  _map: Map<string, { value: string; priority: string }>
  setProperty(name: string, value: string, priority?: string): void
  getPropertyValue(name: string): string
  getPropertyPriority(name: string): string
  removeProperty(name: string): void
  visibility: string
}

function makeStyle(): FakeStyle {
  const map = new Map<string, { value: string; priority: string }>()
  const style: FakeStyle = {
    _map: map,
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
    setProperty(name: string, value: string, priority = '') { map.set(name, { value, priority }) },
    getPropertyValue(name: string) { return map.get(name)?.value ?? '' },
    getPropertyPriority(name: string) { return map.get(name)?.priority ?? '' },
    removeProperty(name: string) { map.delete(name) },
    get visibility() { return map.get('visibility')?.value ?? '' },
    set visibility(v: string) { map.set('visibility', { value: v, priority: '' }) },
  }
  return style
}

function makeHarness() {
  const topLayerOrder: any[] = []
  let activeFullscreen: any = null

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
        if (popOpen) el.hidePopover()
        const p = el.parentElement
        if (p) {
          const idx = p.children.indexOf(el)
          if (idx >= 0) p.children.splice(idx, 1)
        }
        el.parentElement = null
        el.parentNode = null
      },
      contains(target: any) {
        let cur = target
        while (cur) {
          if (cur === el) return true
          cur = cur.parentElement ?? cur.parentNode
        }
        return false
      },
      getRootNode() { return doc },
      getAttribute: (name: string) => attrs.get(name) ?? null,
      hasAttribute: (name: string) => attrs.has(name),
      setAttribute: (name: string, value: string) => {
        attrs.set(name, value)
        if (name === 'chariox-fullscreen') activeFullscreen = el
      },
      removeAttribute: (name: string) => {
        attrs.delete(name)
        if (name === 'chariox-fullscreen' && activeFullscreen === el) activeFullscreen = null
      },
      toggleAttribute: (name: string, force?: boolean) => {
        const next = force ?? !attrs.has(name)
        if (next) el.setAttribute(name, '')
        else el.removeAttribute(name)
        return next
      },
      matches: (sel: string) => {
        if (sel === ':popover-open') return popOpen
        if (sel === ':modal') return false
        if (sel === '[chariox-fullscreen]') return attrs.has('chariox-fullscreen')
        return false
      },
      closest: () => null,
      showPopover: () => {
        popOpen = true
        const idx = topLayerOrder.indexOf(el)
        if (idx >= 0) topLayerOrder.splice(idx, 1)
        topLayerOrder.push(el)
      },
      hidePopover: () => {
        popOpen = false
        const idx = topLayerOrder.indexOf(el)
        if (idx >= 0) topLayerOrder.splice(idx, 1)
      },
      play: () => Promise.resolve(),
      pause: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => true,
      getBoundingClientRect: () => {
        const r = rectFn ? rectFn() : {
          x: parseFloat(style.getPropertyValue('left')) || 0,
          y: parseFloat(style.getPropertyValue('top')) || 0,
          width: parseFloat(style.getPropertyValue('width')) || 200,
          height: parseFloat(style.getPropertyValue('height')) || 100,
        }
        return { ...r, left: r.x, top: r.y, right: r.x + r.width, bottom: r.y + r.height }
      },
      getContext: () => ({
        clearRect() {},
        drawImage() {},
        save() {},
        translate() {},
        restore() {},
      }),
      toDataURL: () => 'data:image/jpeg;base64,AAAA',
      captureStream: () => ({
        getTracks: () => [{ stop() {}, requestFrame() {} }],
        getVideoTracks: () => [{ stop() {}, requestFrame() {} }],
      }),
      querySelector(sel: string): any {
        if (sel === ':scope > style[data-chariox-region-backdrop]') {
          return children.find(c => c.localName === 'style' && c.hasAttribute('data-chariox-region-backdrop')) ?? null
        }
        return null
      },
      querySelectorAll(sel: string): any[] {
        if (sel.includes('data-chariox-region-video') || sel.includes('data-chariox-region-held')) {
          const needPopover = sel.includes('[popover]')
          return children.filter(c => (!needPopover || c.hasAttribute('popover')) && (c.hasAttribute('data-chariox-region-video') || c.hasAttribute('data-chariox-region-held')))
        }
        return []
      },
    }
    return el
  }

  const view: any = {
    innerWidth: 432,
    innerHeight: 784,
    scrollX: 0,
    scrollY: 0,
    devicePixelRatio: 2,
    frameElement: null,
    parent: null as any,
    addEventListener() {},
    removeEventListener() {},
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
    }),
  }
  view.parent = view

  const doc: any = {
    nodeType: 9,
    defaultView: view,
    addEventListener() {},
    removeEventListener() {},
    createElement: (tag: string) => makeEl(tag, doc),
    querySelector: (sel: string) => sel === '[chariox-fullscreen]' ? (activeFullscreen?.isConnected ? activeFullscreen : null) : null,
  }
  const html = makeEl('html', doc, () => ({ x: 0, y: 0, width: 432, height: 784 }))
  const body = makeEl('body', doc, () => ({ x: 0, y: 0, width: 432, height: 784 }))
  doc.documentElement = html
  doc.body = body
  html.append(body)

  const owner: any = {
    nodeType: 9,
    defaultView: {
      addEventListener() {},
      removeEventListener() {},
      devicePixelRatio: 2,
    },
    addEventListener() {},
    removeEventListener() {},
    createElement: (tag: string) => makeEl(tag, owner),
  }

  const iframe = makeEl('iframe', owner)
  const container: any = { ownerDocument: owner, append() {}, children: [], toggleAttribute() {} }
  const renderer = new BrowserMirror2Renderer(container, async () => {}) as unknown as {
    dom: Map<string, unknown>
    ids: WeakMap<Node, string>
    records: Map<string, Mirror2Record>
    uaState(el: Element): void
  }

  return { doc, owner, html, body, makeEl, renderer, topLayerOrder, getActiveFs: () => activeFullscreen }
}

test('Row 2423: outside-fullscreen region overlays and retirement holds stay hidden behind fullscreen and restore cleanly on exit', async () => {
  const { doc, owner, html, body, makeEl, renderer, topLayerOrder } = makeHarness()

  const frame = makeEl('div', doc, () => ({ x: 0, y: 0, width: 432, height: frame.hasAttribute('chariox-fullscreen') ? 784 : 270 }))
  const videoInFrame = makeEl('video', doc, () => ({ x: 0, y: 0, width: 432, height: frame.hasAttribute('chariox-fullscreen') ? 784 : 243 }))
  frame.append(videoInFrame)
  body.append(frame)

  // Three sibling canvases OUTSIDE #frame; when #frame goes fullscreen (position:fixed), siblings shift up from y=530 to y=260.
  const cinRetire = makeEl('canvas', doc, () => ({ x: 12, y: frame.hasAttribute('chariox-fullscreen') ? 260 : 530, width: 200, height: 100 }))
  const cinLive = makeEl('canvas', doc, () => ({ x: 12, y: frame.hasAttribute('chariox-fullscreen') ? 260 : 530, width: 200, height: 100 }))
  const cinPreHeld = makeEl('canvas', doc, () => ({ x: 12, y: frame.hasAttribute('chariox-fullscreen') ? 260 : 530, width: 200, height: 100 }))
  body.append(cinRetire, cinLive, cinPreHeld)

  const frameRec: Mirror2Record = { id: 'nFrame', parent: 'nBody', kind: 'element', tag: 'div', state: { fullscreen: false } }
  renderer.dom.set('nFrame', frame)
  renderer.ids.set(frame, 'nFrame')
  renderer.records.set('nFrame', frameRec)

  const bind = () => () => {}
  const fakeVideoSource: any = { width: 432, height: 243 }
  const fakeCanvasSource: any = { width: 200, height: 100 }
  const surfVideo = await openMirror2RegionSurface(videoInFrame, [432, 243], owner, bind, undefined, true)
  const surfRetire = await openMirror2RegionSurface(cinRetire, [200, 100], owner, bind, undefined, true)
  const surfLive = await openMirror2RegionSurface(cinLive, [200, 100], owner, bind, undefined, true)
  const surfPreHeld = await openMirror2RegionSurface(cinPreHeld, [200, 100], owner, bind, undefined, true)

  try {
    await surfVideo.present(fakeVideoSource, { x: 0, y: 0, width: 432, height: 243, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })
    await surfRetire.present(fakeCanvasSource, { x: 0, y: 0, width: 200, height: 100, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })
    await surfLive.present(fakeCanvasSource, { x: 0, y: 0, width: 200, height: 100, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })
    await surfPreHeld.present(fakeCanvasSource, { x: 0, y: 0, width: 200, height: 100, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })

    // Pre-existing held snapshot on cinPreHeld before fullscreen starts.
    surfPreHeld.close()
    assert.equal(html.children.filter((c: any) => c.hasAttribute('data-chariox-region-held')).length, 1, 'pre-fullscreen held snapshot mounted')

    const livePatches = () => html.children.filter((c: any) => c.hasAttribute('data-chariox-region-video'))
    const heldPatches = () => html.children.filter((c: any) => c.hasAttribute('data-chariox-region-held'))
    assert.equal(livePatches().length, 3, 'video + two sibling canvas overlays mounted')
    const [videoPatch, retirePatch, livePatch] = livePatches()

    // 1. Enter fullscreen on #frame.
    frameRec.state = { fullscreen: true }
    renderer.uaState(frame)

    assert.equal(frame.hasAttribute('chariox-fullscreen'), true)
    assert.equal(frame.matches(':popover-open'), true)
    // Video patch INSIDE #frame must remain visible and stacked ABOVE #frame.
    assert.equal(videoPatch.matches(':popover-open'), true, 'inside-fullscreen video patch stays open')
    assert.ok(topLayerOrder.indexOf(videoPatch) > topLayerOrder.indexOf(frame), 'inside-fullscreen video patch stacks above fullscreen frame')
    // Outside-fullscreen sibling canvas patches must be hidden (never raised above #frame).
    assert.equal(retirePatch.matches(':popover-open'), false, 'outside-fullscreen sibling patch must not remain in top layer above fullscreen')
    assert.equal(retirePatch.style.getPropertyValue('visibility'), 'hidden', 'outside-fullscreen sibling patch hidden')
    assert.equal(livePatch.matches(':popover-open'), false, 'outside-fullscreen live sibling patch must not remain in top layer above fullscreen')
    assert.equal(livePatch.style.getPropertyValue('visibility'), 'hidden', 'outside-fullscreen live sibling patch hidden')
    // Pre-existing held snapshot outside #frame must be released immediately on fullscreen enter.
    assert.equal(heldPatches().length, 0, 'pre-existing outside-fullscreen held snapshot released on fullscreen enter')

    // 2. Retiring an outside-fullscreen canvas while fullscreen is active must NOT mount a held snapshot.
    surfRetire.close()
    assert.equal(heldPatches().length, 0, 'retiring outside-fullscreen canvas during fullscreen must not mount a held snapshot')

    // 3. Exit fullscreen on #frame -> outside-fullscreen live canvas immediately unhides at its restored y=530 (never stale y=260).
    frameRec.state = { fullscreen: false }
    renderer.uaState(frame)
    assert.equal(frame.hasAttribute('chariox-fullscreen'), false)
    assert.equal(livePatch.matches(':popover-open'), true, 'outside-fullscreen live patch reopens on fullscreen exit')
    assert.notEqual(livePatch.style.getPropertyValue('visibility'), 'hidden', 'outside-fullscreen live patch visible on fullscreen exit')
    assert.equal(livePatch.style.getPropertyValue('top'), '530px', 'outside-fullscreen live patch snaps back to restored post-exit coordinate (530px, not collapsed 260px)')
  } finally {
    surfVideo.close()
    surfRetire.close()
    surfLive.close()
    surfPreHeld.close()
  }
})

test('Row 2423: outside-fullscreen overlay first presented during fullscreen mounts on exit, filmHole yields on enter/exit, and detaching fullscreen reconciles overlays', async () => {
  const { doc, html, body, owner, makeEl, renderer } = makeHarness()

  const frame = makeEl('div', doc, () => ({ x: 0, y: 0, width: 432, height: 784 }))
  const outsideVideo = makeEl('video', doc, () => ({ x: 12, y: 400, width: 200, height: 112 }))
  const lateCanvas = makeEl('canvas', doc, () => ({ x: 12, y: frame.isConnected && frame.hasAttribute('chariox-fullscreen') ? 260 : 540, width: 200, height: 100 }))
  body.append(frame, outsideVideo, lateCanvas)

  const frameRec: Mirror2Record = { id: 'nFrame', parent: 'nBody', kind: 'element', tag: 'div', state: { fullscreen: false } }
  const bodyRec: Mirror2Record = { id: 'nBody', parent: 'nHtml', kind: 'element', tag: 'body' }
  renderer.dom.set('nBody', body)
  renderer.ids.set(body, 'nBody')
  renderer.records.set('nBody', bodyRec)
  renderer.dom.set('nFrame', frame)
  renderer.ids.set(frame, 'nFrame')
  renderer.records.set('nFrame', frameRec)

  // Make inWindow() succeed for filmHole.spot() by letting frameElement=null on top window.
  doc.defaultView.parent = doc.defaultView
  doc.defaultView.document = doc
  doc.defaultView.devicePixelRatio = 1
  doc.defaultView.innerWidth = 432
  doc.defaultView.innerHeight = 784

  const bind = () => () => {}
  const fakeCanvasSource: any = { width: 200, height: 100 }
  const fakeVideoSource: any = { width: 200, height: 112 }
  const surfOutsideVideo = await openMirror2RegionSurface(outsideVideo, [200, 112], owner, bind, undefined, true)
  const surfLateCanvas = await openMirror2RegionSurface(lateCanvas, [200, 100], owner, bind, undefined, true)

  try {
    await surfOutsideVideo.present(fakeVideoSource, { x: 0, y: 0, width: 200, height: 112, scale: 1 }, { sequence: 1, stream: 1, snapshot: () => true })
    const hole = surfOutsideVideo.hole
    assert.ok(hole, 'video surface exposes hole')
    let holeMovedCount = 0
    const unwatchHole = hole.watch(() => { holeMovedCount++ }, () => {})
    try {
      assert.ok(hole.spot(), 'filmHole.spot() is available before fullscreen')

      // 1. Enter fullscreen on #frame -> outside video filmHole.spot() must immediately become undefined and notify watch().
      frameRec.state = { fullscreen: true }
      renderer.uaState(frame)
      assert.equal(hole.spot(), undefined, 'covered outside-fullscreen video must not report a filmHole.spot()')
      assert.ok(holeMovedCount >= 1, 'fullscreen enter notifies filmHole watch callback')

      // 2. Outside-fullscreen canvas first presented WHILE fullscreen is active stays disconnected/hidden during fullscreen.
      await surfLateCanvas.present(fakeCanvasSource, { x: 0, y: 0, width: 200, height: 100, scale: 1 }, { sequence: 2, stream: 2, snapshot: () => true })
      const livePatchesDuring = html.children.filter((c: any) => c.hasAttribute('data-chariox-region-video'))
      assert.equal(livePatchesDuring.every((p: any) => p.style.getPropertyValue('visibility') === 'hidden'), true, 'no outside patch visible during fullscreen')
      const countBeforeExit = livePatchesDuring.length

      // 3. Detach #frame via children op (without fullscreen: false op) -> syncFullscreenPatches must connect & show lateCanvas at y=540 and wake filmHole!
      const movedBeforeDetach = holeMovedCount
      body.removeChild = (child: any) => child.remove()
      body.insertBefore = (child: any) => { if (!body.children.includes(child)) body.append(child) }
      ;(renderer as any).doc = doc
      ;(renderer as any).forgetTree = () => {}
      ;(renderer as any).hydrateFrames = () => {}
      renderer.dom.set('nOutVid', outsideVideo); renderer.ids.set(outsideVideo, 'nOutVid'); renderer.records.set('nOutVid', { id: 'nOutVid', parent: 'nBody', kind: 'tile', tag: 'video', size: [200, 112] })
      renderer.dom.set('nLateCan', lateCanvas); renderer.ids.set(lateCanvas, 'nLateCan'); renderer.records.set('nLateCan', { id: 'nLateCan', parent: 'nBody', kind: 'tile', tag: 'canvas', size: [200, 100] })
      ;(BrowserMirror2Renderer.prototype as any).op.call(renderer, { op: 'children', id: 'nBody', children: ['nOutVid', 'nLateCan'], nodes: [] }, [])

      assert.equal(frame.isConnected, false, 'fullscreen frame detached')
      const livePatchesAfter = html.children.filter((c: any) => c.hasAttribute('data-chariox-region-video'))
      assert.ok(livePatchesAfter.length > countBeforeExit, 'late canvas overlay connected and mounted after fullscreen element detached')
      const latePatch = livePatchesAfter[livePatchesAfter.length - 1]
      assert.equal(latePatch.matches(':popover-open'), true, 'late canvas overlay raised on fullscreen exit')
      assert.equal(latePatch.style.getPropertyValue('top'), '540px', 'late canvas overlay positioned at restored y=540px')
      assert.ok(holeMovedCount > movedBeforeDetach, 'detaching fullscreen notifies filmHole watch callback')
    } finally {
      unwatchHole()
    }
  } finally {
    surfOutsideVideo.close()
    surfLateCanvas.close()
  }
})
