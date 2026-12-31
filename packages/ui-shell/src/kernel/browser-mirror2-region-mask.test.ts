// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'
import vm from 'node:vm'
import { compositedSize } from './browser-mirror2-region-composite.js'

const { mirror2ObserverExpression } = await import(
  new URL('../../../../apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-observer.mjs', import.meta.url).href
)

type MaskStyle = Partial<Record<string, string>>

interface MaskCase {
  name: string
  style: MaskStyle
  masked: boolean
}

// Initial computed mask properties recorded verbatim from Chrome 155.0.0.0 getComputedStyle().
const DEFAULT_STYLE: Record<string, string> = {
  display: 'block',
  visibility: 'visible',
  opacity: '1',
  position: 'static',
  overflowX: 'visible',
  overflowY: 'visible',
  transform: 'none',
  perspective: 'none',
  filter: 'none',
  backdropFilter: 'none',
  rotate: 'none',
  scale: 'none',
  translate: 'none',
  contain: 'none',
  willChange: 'auto',
  contentVisibility: 'visible',
  mixBlendMode: 'normal',
  fontFamily: 'sans-serif',
  objectFit: 'cover',
  paddingLeft: '0px',
  paddingTop: '0px',
  paddingRight: '0px',
  paddingBottom: '0px',
  borderLeftWidth: '0px',
  borderTopWidth: '0px',
  borderRightWidth: '0px',
  borderBottomWidth: '0px',
  maskImage: 'none',
  webkitMaskImage: 'none',
  maskMode: 'match-source',
  maskComposite: 'add',
  webkitMaskComposite: 'add',
  maskSize: 'auto',
  webkitMaskSize: 'auto',
  maskRepeat: 'repeat',
  webkitMaskRepeat: 'repeat',
  maskPosition: '0% 0%',
  webkitMaskPosition: '0% 0%',
  maskClip: 'border-box',
  webkitMaskClip: 'border-box',
  maskOrigin: 'border-box',
  webkitMaskOrigin: 'border-box',
}

// Single shared case table verified identically against BOTH:
// 1. Page side: `compositedSize()` in packages/ui-shell/src/kernel/browser-mirror2-region-composite.ts
// 2. Kernel side: `distorted()` in apps/kernel/slice-linux-docker/docker/kernel-browser-mirror2-observer.mjs
//
// Computed strings for Apple's rule and the -webkit- forms are copied verbatim from Chrome 155.0.0.0.
const MASK_CASES: MaskCase[] = [
  // --- No-op masks (MUST NOT be flagged as composited / distorted='mask') ---
  {
    name: 'none on both maskImage and webkitMaskImage (fast path)',
    style: { maskImage: 'none', webkitMaskImage: 'none' },
    masked: false,
  },
  {
    name: 'multi-layer none, none',
    style: { maskImage: 'none, none', webkitMaskImage: 'none, none' },
    masked: false,
  },
  {
    name: 'Apple homepage rule verbatim from Chrome 155 (-webkit-mask-image + mask-image)',
    style: {
      maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
      webkitMaskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
      maskMode: 'match-source',
      maskComposite: 'add',
      webkitMaskComposite: 'add',
      maskSize: 'auto',
      webkitMaskSize: 'auto',
      maskRepeat: 'repeat',
      webkitMaskRepeat: 'repeat',
      maskPosition: '0% 0%',
      webkitMaskPosition: '0% 0%',
      maskClip: 'border-box',
      webkitMaskClip: 'border-box',
      maskOrigin: 'border-box',
      webkitMaskOrigin: 'border-box',
    },
    masked: false,
  },
  {
    name: '-webkit-radial-gradient(white, black) verbatim from Chrome 155',
    style: {
      maskImage: '-webkit-radial-gradient(center, rgb(255, 255, 255), rgb(0, 0, 0))',
      webkitMaskImage: '-webkit-radial-gradient(center, rgb(255, 255, 255), rgb(0, 0, 0))',
    },
    masked: false,
  },
  {
    name: '-webkit-linear-gradient(top, white, black) verbatim from Chrome 155',
    style: {
      maskImage: '-webkit-linear-gradient(top, rgb(255, 255, 255), rgb(0, 0, 0))',
      webkitMaskImage: '-webkit-linear-gradient(top, rgb(255, 255, 255), rgb(0, 0, 0))',
    },
    masked: false,
  },
  {
    name: 'linear-gradient(to bottom, #fff 0%, rgba(0,0,0,1) 100%) verbatim from Chrome 155',
    style: {
      maskImage: 'linear-gradient(rgb(255, 255, 255) 0%, rgb(0, 0, 0) 100%)',
      webkitMaskImage: 'linear-gradient(rgb(255, 255, 255) 0%, rgb(0, 0, 0) 100%)',
      maskMode: 'alpha',
    },
    masked: false,
  },
  {
    name: 'multi-layer opaque gradients verbatim from Chrome 155',
    style: {
      maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0)), linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))',
      webkitMaskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0)), linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))',
      maskMode: 'match-source, match-source',
      maskComposite: 'add, add',
      webkitMaskComposite: 'add, add',
      maskSize: 'auto, auto',
      webkitMaskSize: 'auto, auto',
      maskRepeat: 'repeat, repeat',
      webkitMaskRepeat: 'repeat, repeat',
      maskPosition: '0% 0%, 0% 0%',
      webkitMaskPosition: '0% 0%, 0% 0%',
      maskClip: 'border-box, border-box',
      webkitMaskClip: 'border-box, border-box',
      maskOrigin: 'border-box, border-box',
      webkitMaskOrigin: 'border-box, border-box',
    },
    masked: false,
  },
  {
    name: 'opaque conic-gradient and repeating-radial-gradient with rgb() stops and legacy source-over composite',
    style: {
      maskImage: 'conic-gradient(from 45deg at 50% 50%, rgb(255, 0, 0), rgb(0, 255, 0))',
      webkitMaskImage: 'repeating-radial-gradient(circle at 50% 50%, rgb(255, 255, 255) 0px, rgb(0, 0, 0) 10px)',
      webkitMaskComposite: 'source-over',
    },
    masked: false,
  },

  // --- Real masks (MUST stay composited / distorted='mask') ---
  {
    name: 'luminance mask-mode hides black stops even on Apple radial-gradient (Chrome 155 verbatim)',
    style: {
      maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
      webkitMaskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
      maskMode: 'luminance',
    },
    masked: true,
  },
  {
    name: 'multi-layer mask-mode with second layer luminance',
    style: {
      maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0)), linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))',
      maskMode: 'alpha, luminance',
    },
    masked: true,
  },
  {
    name: 'semi-transparent rgba stop verbatim from Chrome 155 (alpha=0.5)',
    style: {
      maskImage: 'linear-gradient(rgb(255, 255, 255), rgba(0, 0, 0, 0.5))',
      webkitMaskImage: 'linear-gradient(rgb(255, 255, 255), rgba(0, 0, 0, 0.5))',
    },
    masked: true,
  },
  {
    name: 'transparent stop serialized by Chrome 155 as rgba(0, 0, 0, 0)',
    style: {
      maskImage: 'radial-gradient(rgb(255, 255, 255), rgba(0, 0, 0, 0))',
      webkitMaskImage: 'radial-gradient(rgb(255, 255, 255), rgba(0, 0, 0, 0))',
    },
    masked: true,
  },
  {
    name: 'rgba(..., 0.999) stop stays real mask',
    style: {
      maskImage: 'linear-gradient(rgb(255, 255, 255), rgba(0, 0, 0, 0.999))',
    },
    masked: true,
  },
  {
    name: 'url() SVG mask reference',
    style: { maskImage: 'url("#fade-mask")' },
    masked: true,
  },
  {
    name: 'url() raster image mask',
    style: { maskImage: 'url("https://example.test/mask.png")' },
    masked: true,
  },
  {
    name: 'unresolved var() maskImage',
    style: { maskImage: 'var(--hero-mask)' },
    masked: true,
  },
  {
    name: 'unresolved var() inside gradient stop',
    style: { maskImage: 'linear-gradient(var(--c1), rgb(0, 0, 0))' },
    masked: true,
  },
  {
    name: 'currentcolor inside gradient stop',
    style: { maskImage: 'linear-gradient(currentcolor, rgb(0, 0, 0))' },
    masked: true,
  },
  {
    name: 'maskImage none but webkitMaskImage url()',
    style: { maskImage: 'none', webkitMaskImage: 'url("#legacy-mask")' },
    masked: true,
  },
  {
    name: 'multi-layer opaque gradient + url() layer',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0)), url("#cut")' },
    masked: true,
  },
  {
    name: 'multi-layer opaque gradient + none layer',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0)), none' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-composite: subtract',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskComposite: 'subtract' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-composite: intersect',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskComposite: 'intersect' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-composite: exclude',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskComposite: 'exclude' },
    masked: true,
  },
  {
    name: 'opaque gradient with webkitMaskComposite: destination-out',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', webkitMaskComposite: 'destination-out' },
    masked: true,
  },
  {
    name: 'opaque gradient with small mask-size and no-repeat cuts box',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskSize: '50% 50%', maskRepeat: 'no-repeat' },
    masked: true,
  },
  {
    name: 'opaque gradient with pixel mask-size and no-repeat cuts box',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskSize: '100px 100px', maskRepeat: 'no-repeat' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-repeat: space leaves gaps',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskRepeat: 'space' },
    masked: true,
  },
  {
    name: 'opaque gradient with offset mask-position and no-repeat cuts box',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskRepeat: 'no-repeat', maskPosition: '20px 0px' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-clip: content-box cuts padding/border',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskClip: 'content-box' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-clip: padding-box cuts border',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskClip: 'padding-box' },
    masked: true,
  },
  {
    name: 'opaque gradient with mask-origin: content-box',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskOrigin: 'content-box' },
    masked: true,
  },
  {
    name: 'malformed gradient with trailing garbage or split parens',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0)) extra' },
    masked: true,
  },
  {
    name: 'invalid single-stop gradient',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255))' },
    masked: true,
  },

  // --- Intentionally conservative: hide nothing in CSS, but fall under real mask to keep the check tiny ---
  {
    name: 'conservative real mask: non-initial mask-size 100% 100% + no-repeat',
    style: { maskImage: 'linear-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskSize: '100% 100%', maskRepeat: 'no-repeat' },
    masked: true,
  },
  {
    name: 'conservative real mask: non-initial mask-position with repeat',
    style: { maskImage: 'linear-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskPosition: '20px 10px' },
    masked: true,
  },
  {
    name: 'conservative real mask: non-initial mask-clip no-clip',
    style: { maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))', maskClip: 'no-clip' },
    masked: true,
  },
  {
    name: 'conservative real mask: wide-gamut color(srgb ...) or non-rgb() color format',
    style: { maskImage: 'linear-gradient(color(srgb 1 1 1), color(srgb 0 0 0))' },
    masked: true,
  },
  {
    name: 'conservative real mask: un-normalized authored hex/named stops (getComputedStyle turns them into rgb())',
    style: { maskImage: 'radial-gradient(#fff, #000)' },
    masked: true,
  },
]

class FakeMutationObserver { observe() {} disconnect() {} takeRecords() { return [] } }
class FakePerformanceObserver { observe() {} disconnect() {} }
class FakeDOMMatrixReadOnly {
  is2D = true
  a = 1
  b = 0
  c = 0
  d = 1
  constructor(value?: string) {
    const m = /^matrix\(([^)]*)\)$/.exec(String(value ?? ''))
    if (m) {
      const [a, b, c, d] = m[1].split(',').map(Number)
      this.a = a; this.b = b; this.c = c; this.d = d
    }
  }
}

function buildRig(videoStyle: MaskStyle, wrapperStyle: MaskStyle = {}) {
  const rect = { x: 0, y: 0, left: 0, top: 0, width: 640, height: 360, right: 640, bottom: 360 }
  const doc: any = {
    nodeType: 9,
    compatMode: 'CSS1Compat',
    readyState: 'complete',
    title: 'mask-parity-lab',
    baseURI: 'https://example.test/',
    location: { href: 'https://example.test/', hash: '' },
    styleSheets: [],
    adoptedStyleSheets: [],
    fonts: { addEventListener() {}, removeEventListener() {}, [Symbol.iterator]: function* () {} },
    activeElement: null,
    addEventListener() {},
    removeEventListener() {},
    getSelection: () => null,
    visibilityState: 'visible',
  }
  const allNodes: any[] = []
  const makeNode = (tag: string, parent: any, style: MaskStyle = {}, id?: string) => {
    const node: any = {
      nodeType: 1,
      tagName: tag.toUpperCase(),
      localName: tag,
      namespaceURI: 'http://www.w3.org/1999/xhtml',
      attributes: id ? [{ name: 'id', value: id }] : [],
      childNodes: [],
      children: [],
      validity: { customError: false },
      validationMessage: '',
      parentNode: parent,
      parentElement: parent?.nodeType === 1 ? parent : null,
      ownerDocument: doc,
      isConnected: true,
      assignedSlot: null,
      shadowRoot: null,
      scrollLeft: 0,
      scrollTop: 0,
      scrollWidth: rect.width,
      scrollHeight: rect.height,
      clientLeft: 0,
      clientTop: 0,
      clientWidth: rect.width,
      clientHeight: rect.height,
      offsetWidth: rect.width,
      offsetHeight: rect.height,
      getAttribute: (name: string) => name === 'id' ? (id ?? null) : null,
      hasAttribute: (name: string) => name === 'id' && Boolean(id),
      getRootNode: () => doc,
      getBoundingClientRect: () => ({ ...rect }),
      matches: () => false,
      querySelectorAll: () => [],
      _style: { ...DEFAULT_STYLE, ...style },
    }
    if (parent) { parent.childNodes.push(node); parent.children?.push(node) }
    allNodes.push(node)
    return node
  }
  const html = makeNode('html', null)
  const body = makeNode('body', html)
  const wrap = makeNode('div', body, wrapperStyle, 'wrap')
  const video = makeNode('video', wrap, videoStyle, 'vid')
  doc.documentElement = html
  doc.body = body
  doc.childNodes = [html]
  html.parentNode = doc
  doc.getElementsByTagName = () => allNodes

  const win: any = {
    document: doc,
    MutationObserver: FakeMutationObserver,
    PerformanceObserver: FakePerformanceObserver,
    DOMMatrixReadOnly: FakeDOMMatrixReadOnly,
    AbortController,
    Node: { ELEMENT_NODE: 1, TEXT_NODE: 3 },
    ShadowRoot: function ShadowRoot() {},
    devicePixelRatio: 1,
    innerWidth: 1280,
    innerHeight: 800,
    scrollX: 0,
    scrollY: 0,
    getComputedStyle: (el: any) => el._style ?? DEFAULT_STYLE,
    addEventListener() {},
    removeEventListener() {},
    setTimeout,
    clearTimeout,
    requestAnimationFrame: (fn: () => void) => setTimeout(fn, 0),
    cancelAnimationFrame: clearTimeout,
    performance: { now: () => 0 },
  }
  win.window = win; win.top = win; win.parent = win
  doc.defaultView = win

  return { doc, win, video, wrap }
}

function evalBothSides(videoStyle: MaskStyle, wrapperStyle: MaskStyle = {}) {
  const { doc, win, video } = buildRig(videoStyle, wrapperStyle)
  const prevMatrix = (globalThis as any).DOMMatrixReadOnly
  ;(globalThis as any).DOMMatrixReadOnly = FakeDOMMatrixReadOnly
  let pageComposited: boolean
  try {
    pageComposited = compositedSize(video as unknown as HTMLElement, [640, 360], doc as unknown as Document) !== undefined
  } finally {
    if (prevMatrix === undefined) delete (globalThis as any).DOMMatrixReadOnly
    else (globalThis as any).DOMMatrixReadOnly = prevMatrix
  }

  vm.runInNewContext(mirror2ObserverExpression(), { ...win, globalThis: win, window: win, document: doc })
  const obs = win.__charioxMirror2.get('s-mask-parity')
  try {
    const snap = obs.snapshot([])
    const vidId = snap.nodes.find((n: any) => n.attrs?.id === 'vid')?.id
    assert.ok(vidId, 'video node present in snapshot')
    const box = obs.opaqueBoxes().find((r: any) => r.id === vidId)
    const shape = obs.regionShape(vidId)
    assert.ok(box && shape, 'video present in opaqueBoxes and regionShape')
    assert.equal(box.distorted ?? false, shape.distorted, 'observer opaqueBoxes and regionShape must agree on distorted')
    return { pageComposited, kernelDistorted: shape.distorted as string | false }
  } finally {
    obs.dispose()
  }
}

test('page side (browser-mirror2-region-composite) and kernel side (observer) decide identically on all mask cases', () => {
  for (const tc of MASK_CASES) {
    const { pageComposited, kernelDistorted } = evalBothSides(tc.style)
    assert.equal(
      pageComposited,
      tc.masked,
      `page side mismatch for "${tc.name}": expected composited=${tc.masked}, got ${pageComposited}`,
    )
    assert.equal(
      kernelDistorted,
      tc.masked ? 'mask' : false,
      `kernel side mismatch for "${tc.name}": expected distorted=${tc.masked ? 'mask' : false}, got ${String(kernelDistorted)}`,
    )
    assert.equal(
      pageComposited,
      Boolean(kernelDistorted),
      `page/kernel drift for "${tc.name}": page=${pageComposited}, kernel=${String(kernelDistorted)}`,
    )
  }
})

test('ancestor mask parity: opaque radial-gradient on ancestor is no mask; real mask on ancestor is mask_ancestor', () => {
  const opaque = evalBothSides({}, {
    maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
    webkitMaskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
  })
  assert.equal(opaque.pageComposited, false, 'page side: opaque radial-gradient on ancestor must not composite video')
  assert.equal(opaque.kernelDistorted, false, 'kernel side: opaque radial-gradient on ancestor must not distort video')

  const real = evalBothSides({}, {
    maskImage: 'radial-gradient(rgb(255, 255, 255), rgb(0, 0, 0))',
    maskMode: 'luminance',
  })
  assert.equal(real.pageComposited, true, 'page side: luminance mask on ancestor must composite video')
  assert.equal(real.kernelDistorted, 'mask_ancestor', 'kernel side: luminance mask on ancestor must report mask_ancestor')
})
