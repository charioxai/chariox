// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'

import { hasVisibleMirrorContent, mirrorContentCoverage, Mirror2Navigation } from './browser-mirror2-navigation.js'

type FakeStyle = {
  display: string
  visibility: string
  opacity: string
  backgroundColor: string
  backgroundImage: string
}

const DEFAULT_STYLE: FakeStyle = {
  display: 'block',
  visibility: 'visible',
  opacity: '1',
  backgroundColor: 'rgba(0, 0, 0, 0)',
  backgroundImage: 'none',
}

type FakeNode = {
  nodeType: number
  localName?: string
  textContent?: string
  parentNode: FakeNode | null
  parentElement: FakeNode | null
  assignedSlot?: FakeNode | null
  childNodes: FakeNode[]
  host?: FakeNode
  shadowRoot?: FakeNode | null
  scrollHeight?: number
  clientHeight?: number
  scrollWidth?: number
  clientWidth?: number
  style?: Partial<FakeStyle>
  contains?: (other: FakeNode) => boolean
  getBoundingClientRect?: () => DOMRect
  elementFromPoint?: (x: number, y: number) => FakeNode | null
}

function makeElement(localName: string, style: Partial<FakeStyle> = {}, rect = { left: 0, top: 0, right: 800, bottom: 300, width: 800, height: 300 }): FakeNode {
  const el: FakeNode = {
    nodeType: 1,
    localName,
    parentNode: null,
    parentElement: null,
    assignedSlot: null,
    childNodes: [],
    shadowRoot: null,
    scrollHeight: rect.height,
    clientHeight: rect.height,
    scrollWidth: rect.width,
    clientWidth: rect.width,
    style,
    contains(other) {
      for (let at: FakeNode | null = other; at; at = at.parentNode) if (at === el) return true
      return false
    },
    getBoundingClientRect: () => rect as DOMRect,
  }
  return el
}

function makeText(textContent: string, parent: FakeNode): FakeNode {
  const node: FakeNode = { nodeType: 3, textContent, parentNode: parent, parentElement: parent, childNodes: [] }
  parent.childNodes.push(node)
  return node
}

function makeDoc(hitFn: (x: number, y: number) => FakeNode | null, bodyChildren: FakeNode[]) {
  const html = makeElement('html', {}, { left: 0, top: 0, right: 800, bottom: 600, width: 800, height: 600 })
  const body = makeElement('body', {}, { left: 0, top: 0, right: 800, bottom: 600, width: 800, height: 600 })
  body.parentNode = html
  body.parentElement = html
  html.childNodes.push(body)
  for (const child of bodyChildren) {
    child.parentNode = body
    child.parentElement = body
    body.childNodes.push(child)
  }
  let efpCalls = 0
  const view = {
    innerWidth: 800,
    innerHeight: 600,
    getComputedStyle: (el: FakeNode) => ({ ...DEFAULT_STYLE, ...el.style }),
  }
  const doc = {
    documentElement: html,
    body,
    scrollingElement: html,
    defaultView: view,
    elementFromPoint(x: number, y: number) {
      efpCalls += 1
      return hitFn(x, y)
    },
    createRange() {
      let target: FakeNode | null = null
      return {
        selectNodeContents(n: FakeNode) { target = n },
        getBoundingClientRect() { return target?.parentElement?.getBoundingClientRect?.() ?? ({ left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 } as DOMRect) },
      }
    },
    createTreeWalker(root: FakeNode) {
      const flat: FakeNode[] = []
      const walk = (node: FakeNode) => {
        for (const child of node.childNodes) {
          flat.push(child)
          walk(child)
        }
      }
      walk(root)
      let index = 0
      return { nextNode: () => (index < flat.length ? flat[index++]! : null) }
    },
  }
  return { doc: doc as unknown as Document, getEfpCalls: () => efpCalls }
}

test('mirrorContentCoverage pierces open Shadow DOM and ignores opacity:0 shadow hosts', () => {
  const host = makeElement('app-root')
  const article = makeElement('article')
  makeText('Shadow feed headline', article)
  const shadow: FakeNode = {
    nodeType: 11,
    host,
    parentNode: null,
    parentElement: null,
    childNodes: [article],
    elementFromPoint: (_x, y) => (y < 300 ? article : null),
  }
  article.parentNode = shadow
  host.shadowRoot = shadow

  const { doc } = makeDoc((_x, y) => (y < 300 ? host : null), [host])
  assert.equal(mirrorContentCoverage(doc), 0.5)
  assert.equal(hasVisibleMirrorContent(doc), true)

  // Hidden shadow host (opacity: 0) must neither count as coverage nor release paint.
  host.style = { opacity: '0' }
  assert.equal(mirrorContentCoverage(doc), 0)
  assert.equal(hasVisibleMirrorContent(doc), false)
})

test('Mirror2Navigation.present stops coverage grid early once meaningful hits are reached', () => {
  const block = makeElement('div', { backgroundColor: 'rgb(51, 102, 153)' }, { left: 0, top: 0, right: 800, bottom: 600, width: 800, height: 600 })
  const { doc, getEfpCalls } = makeDoc(() => block, [block])
  const listeners = new Map<string, Array<() => void>>()
  const frame = {
    style: { cssText: '', visibility: 'hidden', opacity: '0', zIndex: '0', display: 'block' } as Record<string, string>,
    inert: false,
    contentDocument: doc,
    setAttribute() {},
    removeAttribute() {},
    addEventListener(type: string, fn: () => void) {
      const list = listeners.get(type) ?? []
      list.push(fn)
      listeners.set(type, list)
    },
    removeEventListener() {},
    remove() {},
  }
  const container = {
    ownerDocument: { createElement: () => frame },
    append() {},
    children: [],
    toggleAttribute() {},
  } as unknown as HTMLElement
  const nav = new Mirror2Navigation(container)
  try {
    nav.present(false)
    assert.equal(nav.painted, true)
    // 1 hit-test in hasVisibleMirrorContent + 8 hits in measureMirrorContentCoverage (not 160).
    assert.equal(getEfpCalls(), 9)
  } finally {
    nav.close()
  }
})

test('hasVisibleMirrorContent sees text and colour of the body itself, where the point hits the body', () => {
  const withText = makeDoc(() => withText.doc.body as unknown as FakeNode, [])
  assert.equal(hasVisibleMirrorContent(withText.doc), false, 'an empty body shows nothing')
  makeText('Not found', withText.doc.body as unknown as FakeNode)
  assert.equal(hasVisibleMirrorContent(withText.doc), true)
  ;(withText.doc.body as unknown as FakeNode).style = { opacity: '0' }
  assert.equal(hasVisibleMirrorContent(withText.doc), false)
})

for (const end of ['close', 'preserve'] as const) {
  test(`Mirror2Navigation shows nothing and adds no frame after ${end}()`, async () => {
    const block = makeElement('div', { backgroundColor: 'rgb(51, 102, 153)' }, { left: 0, top: 0, right: 800, bottom: 600, width: 800, height: 600 })
    const { doc } = makeDoc(() => block, [block])
    ;(doc.scrollingElement as unknown as FakeNode).scrollHeight = 1600
    const frames: Array<{ style: Record<string, string> }> = []
    const container = {
      ownerDocument: {
        createElement: () => {
          const loads = new Set<() => void>()
          const frame = {
            tagName: 'IFRAME', style: { visibility: 'hidden' } as Record<string, string>, inert: false, contentDocument: doc,
            setAttribute() {}, removeAttribute() {}, hasAttribute: () => false,
            addEventListener(_type: string, load: () => void) { loads.add(load); queueMicrotask(() => { if (loads.has(load)) load() }) },
            removeEventListener(_type: string, load: () => void) { loads.delete(load) },
            remove() { const at = frames.indexOf(frame); if (at >= 0) frames.splice(at, 1) },
          }
          return frame
        },
      },
      append(frame: (typeof frames)[number]) { frames.push(frame) },
      get children() { return frames },
      toggleAttribute() {},
    } as unknown as HTMLElement
    const nav = new Mirror2Navigation(container)
    nav.hold()
    nav.present(true)
    assert.equal(nav.readyToPresent, true, 'ready while the page before it stays on screen')
    nav[end]()
    const left = [...frames]
    assert.equal(left.length, end === 'close' ? 0 : 1)
    try {
      assert.equal(nav.viewportFilled(), false)
      nav.release()
      nav.present(true)
      await nav.prepare('no-quirks')
      assert.deepEqual(frames, left, 'no frame came or went')
      assert.equal(nav.frame.style.visibility, 'hidden')
      assert.equal(nav.painted, false)
    } finally { nav.close() }
  })
}
