// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Evaluated by the injected bridge before signed App code. Keep every operation
// used to read, render, mask and encode native pixels in this private closure.
// Binding now also avoids late Function.prototype.call / DOM prototype lookup.
const method = <T extends (...args: any[]) => any>(fn: T) => Function.prototype.call.bind(fn) as (receiver: unknown, ...args: Parameters<T>) => ReturnType<T>
function accessor(prototype: object, name: string, kind: "get" | "set" = "get") {
  let descriptor: PropertyDescriptor | undefined
  for (let current: object | null = prototype; current && !descriptor; current = Object.getPrototypeOf(current)) descriptor = Object.getOwnPropertyDescriptor(current, name)
  return method(descriptor![kind]!)
}
// Snapshot constructors before App code. No private record or descriptor may
// inherit App-controlled accessors, including fields added in future changes.
const createRecordObject=Object.create, assignRecord=Object.assign, freezeRecord=Object.freeze
export function captureRecord<T extends object>(fields:T):T {
  return assignRecord(createRecordObject(null),fields)
}
const nativePromise=Promise, defineProperty=Object.defineProperty
const definePromise=(target:object,key:PropertyKey,descriptor:PropertyDescriptor)=>defineProperty(target,key,captureRecord(descriptor))
const nativeThen=method(Promise.prototype.then)
const promiseSpecies=Object.create(null)
definePromise(promiseSpecies,Symbol.species,{value:nativePromise})
// Promise.then consults constructor/@@species even when its method is saved.
// Keep those lookups private; awaits use the original intrinsic constructor.
function pinPromise<T>(promise: Promise<T>): Promise<T> {
  definePromise(promise,"constructor",{value:nativePromise,configurable:true})
  return promise
}
function safeThen<T>(promise: Promise<T>,resolve?: ((value: T) => unknown)|null,reject?: ((error: unknown) => unknown)|null) {
  definePromise(promise,"constructor",{value:promiseSpecies,configurable:true})
  return nativeThen(promise,resolve,reject)
}
// Full browser DOM primitives exist only in real browsers, not in minimal Node/JSDOM test shims
// (which expose `window` without `Element`, `DOMRectReadOnly`, `FontFace`, or `CanvasRenderingContext2D`).
const hasBrowserDom =
  typeof window !== "undefined" &&
  typeof Element !== "undefined" &&
  typeof DOMRectReadOnly !== "undefined" &&
  typeof FontFace !== "undefined" &&
  typeof CSSFontFaceRule !== "undefined" &&
  typeof CSSContainerRule !== "undefined" &&
  typeof CanvasRenderingContext2D !== "undefined"
const readBounds = !hasBrowserDom ? null : method(Element.prototype.getBoundingClientRect)
const rect = !hasBrowserDom ? null : freezeRecord(captureRecord({x:accessor(DOMRectReadOnly.prototype,"x"),y:accessor(DOMRectReadOnly.prototype,"y"),width:accessor(DOMRectReadOnly.prototype,"width"),height:accessor(DOMRectReadOnly.prototype,"height")}))
const checkVisible = !hasBrowserDom ? null : method(Element.prototype.checkVisibility)
const visibleOptions=freezeRecord(captureRecord({contentVisibilityAuto:true,visibilityProperty:true,opacityProperty:false,checkOpacity:false,checkVisibilityCSS:true}))
const boxOptions=freezeRecord(captureRecord({contentVisibilityAuto:true,visibilityProperty:false,opacityProperty:false,checkOpacity:false,checkVisibilityCSS:false}))
const unitlessLineHeight=(()=>{
  if(!hasBrowserDom||typeof CSSUnitValue==='undefined'||typeof StylePropertyMapReadOnly==='undefined'||typeof Element.prototype.computedStyleMap!=='function')return (_element:Element):number|null=>null
  const map=method(Element.prototype.computedStyleMap),get=method(StylePropertyMapReadOnly.prototype.get),unit=accessor(CSSUnitValue.prototype,'unit'),value=accessor(CSSUnitValue.prototype,'value'),finite=Number.isFinite
  return (element:Element):number|null=>{try{const height=get(map(element),'line-height'),number=value(height);return unit(height)==='number'&&finite(number)&&number>=0?number:null}catch{return null}}
})()
// Same-origin files for the capture's SVG, which cannot fetch. Read through the saved fetch so App code
// cannot swap them; each is bounded before it is encoded.
const nativeFetch = !hasBrowserDom ? null : window.fetch.bind(window)
const responseOk = !hasBrowserDom ? null : accessor(Response.prototype,"ok"), responseBuffer = !hasBrowserDom ? null : method(Response.prototype.arrayBuffer)
const blobBuffer = !hasBrowserDom ? null : method(Blob.prototype.arrayBuffer)
const bufferSize = !hasBrowserDom ? null : accessor(ArrayBuffer.prototype,"byteLength")
const bytesLength = accessor(Object.getPrototypeOf(Uint8Array.prototype),"length"), bytesSubarray = method(Uint8Array.prototype.subarray), toBase64 = !hasBrowserDom ? null : window.btoa.bind(window), charFor = String.fromCharCode, applyChars = Function.prototype.apply.bind(String.fromCharCode)
type FileBytes = {base64: string, size: number}
function encodeBytes(buffer: ArrayBuffer, limit: number): FileBytes | null {
  const size = bufferSize!(buffer) as number
  if (size > limit) return null
  const bytes = new Uint8Array(buffer)
  const n = bytesLength(bytes) as number
  let binary = ""
  for (let i = 0; i < n; i += 8192) {
    const end = i + 8192 < n ? i + 8192 : n
    binary += applyChars(null, bytesSubarray(bytes, i, end))
  }
  return captureRecord({base64: toBase64!(binary), size})
}
async function fetchBytes(url: string, limit: number): Promise<FileBytes | null> {
  const response = await pinPromise(nativeFetch!(url,captureRecord<RequestInit>({credentials:"omit",cache:"force-cache",redirect:"error"})))
  return responseOk!(response) ? encodeBytes(await pinPromise(responseBuffer!(response)) as ArrayBuffer, limit) : null
}
const blobBytes = async (blob: Blob, limit: number): Promise<FileBytes | null> => encodeBytes(await pinPromise(blobBuffer!(blob)) as ArrayBuffer, limit)
// Row 354: Chromium exposes no FontFaceSet global before 131 at least (document.fonts is far older): take the prototype from the
// document's own font set then, at the same load time, instead of failing the whole startup on a ReferenceError.
// Without a window the primitives record is not built (domPrimitives is null), so the null here is never read.
const fontSetPrototype = (!hasBrowserDom ? null : typeof FontFaceSet === "undefined" ? Object.getPrototypeOf(document.fonts) : FontFaceSet.prototype) as FontFaceSet
export const domPrimitives = !hasBrowserDom ? null : freezeRecord(captureRecord({
  clone: method(Node.prototype.cloneNode), append: method(Node.prototype.appendChild),
  removeChild: method(Node.prototype.removeChild), replace: method(Node.prototype.replaceChild), parent: accessor(Node.prototype,"parentElement"),
  nodeType: accessor(Node.prototype,"nodeType"), children: accessor(Node.prototype,"childNodes"),
  textValue: accessor(Node.prototype,"textContent"), text: accessor(Node.prototype,"textContent","set"), nodeCount: accessor(NodeList.prototype,"length"), nodeAt: method(NodeList.prototype.item),
  namespace: accessor(Element.prototype,"namespaceURI"),
  offsetParent: accessor(HTMLElement.prototype,"offsetParent"), offsetLeft: accessor(HTMLElement.prototype,"offsetLeft"), offsetTop: accessor(HTMLElement.prototype,"offsetTop"),
  offsetWidth: accessor(HTMLElement.prototype,"offsetWidth"),
  tag: accessor(Element.prototype,"tagName"), attributes: accessor(Element.prototype,"attributes"),
  attributeCount: accessor(NamedNodeMap.prototype,"length"), attributeAt: method(NamedNodeMap.prototype.item), attributeName: accessor(Attr.prototype,"name"),
  clientWidth: accessor(Element.prototype,"clientWidth"), clientHeight: accessor(Element.prototype,"clientHeight"),
  get: method(Element.prototype.getAttribute), clientLeft: accessor(Element.prototype,"clientLeft"), clientTop: accessor(Element.prototype,"clientTop"),
  set: method(Element.prototype.setAttribute), remove: method(Element.prototype.removeAttribute), has: method(Element.prototype.hasAttribute),
  matches: method(Element.prototype.matches), closest: method(Element.prototype.closest), bounds: (element: Element) => { const b=readBounds!(element);return captureRecord({x:rect!.x(b),y:rect!.y(b),width:rect!.width(b),height:rect!.height(b)}) },
  visible: (element: Element, visibility=true) => checkVisible!(element,visibility ? visibleOptions : boxOptions),
  createRange: method(Document.prototype.createRange), selectContents: method(Range.prototype.selectNodeContents), rangeRects: method(Range.prototype.getClientRects),
  rectCount: accessor(DOMRectList.prototype,"length"), rectAt: method(DOMRectList.prototype.item),
  readRect: (b: DOMRectReadOnly) => captureRecord({x:rect!.x(b),y:rect!.y(b),width:rect!.width(b),height:rect!.height(b)}),
  shadow: accessor(Element.prototype,"shadowRoot"), scrollTop: accessor(Element.prototype,"scrollTop"), scrollLeft: accessor(Element.prototype,"scrollLeft"),
  scrollWidth: accessor(Element.prototype,"scrollWidth"), scrollHeight: accessor(Element.prototype,"scrollHeight"),
  editable: accessor(HTMLElement.prototype,"isContentEditable"), compatMode: accessor(Document.prototype,"compatMode"),
  fonts: accessor(Document.prototype,"fonts"), fontEach: method(fontSetPrototype.forEach), fontAdd: method(fontSetPrototype.add), fontLoad: method(FontFace.prototype.load),
  frameWindow: accessor(HTMLIFrameElement.prototype,"contentWindow"),
  fontFamily: accessor(FontFace.prototype,"family"), fontStyle: accessor(FontFace.prototype,"style"), fontWeight: accessor(FontFace.prototype,"weight"),
  fontStretch: accessor(FontFace.prototype,"stretch"), fontRange: accessor(FontFace.prototype,"unicodeRange"), fontStatus: accessor(FontFace.prototype,"status"),
  fontRuleStyle: accessor(CSSFontFaceRule.prototype,"style"), sheetHref: accessor(CSSStyleSheet.prototype,"href"),
  baseUrl: accessor(Node.prototype,"baseURI"), pageOrigin: window.location.origin,
  fetchBytes, blobBytes,
  selection: method(Document.prototype.getSelection), clearSelection: method(Selection.prototype.removeAllRanges), collapsed: accessor(Selection.prototype,"isCollapsed"),
  // Row 354: a browser without the CSS Custom Highlight API (Firefox before 140) has no registry, so no highlights; reading its
  // prototype at load used to throw and fail the whole startup.
  highlightCount: (()=>{const registry=typeof CSS==='undefined'?undefined:CSS.highlights;if(!registry)return ()=>0;const read=accessor(Object.getPrototypeOf(registry),'size');return ()=>read(registry)})(),
  rules: accessor(CSSStyleSheet.prototype,'cssRules'), ruleCount: accessor(CSSRuleList.prototype,'length'), ruleAt: method(CSSRuleList.prototype.item),
  containerRule: (()=>{const read=accessor(CSSContainerRule.prototype,'containerName');return (rule:CSSRule)=>{try{read(rule);return true}catch{return false}}})(),
  // @property registers a variable and @starting-style names where a transition begins. Neither paints: the clone copies the resolved values.
  inertRule: (()=>{
    const reads:((rule:CSSRule)=>unknown)[]=[]
    if(typeof CSSPropertyRule==='function')reads.push(accessor(CSSPropertyRule.prototype,'syntax'))
    if(typeof CSSStartingStyleRule==='function')reads.push(accessor(CSSStartingStyleRule.prototype,'cssRules'))
    return (rule:CSSRule)=>{for(let i=0;i<reads.length;i++)try{reads[i]!(rule);return true}catch{ /* not this kind of rule */ }return false}
  })(),
  ruleType: accessor(CSSRule.prototype,'type'), selector: accessor(CSSStyleRule.prototype,'selectorText'),
  groupRules: accessor(CSSGroupingRule.prototype,'cssRules'), importSheet: accessor(CSSImportRule.prototype,'styleSheet'),
  computed: window.getComputedStyle.bind(window), property: method(CSSStyleDeclaration.prototype.getPropertyValue),
  unitlessLineHeight,
  styleCount: accessor(CSSStyleDeclaration.prototype,"length"), styleAt: method(CSSStyleDeclaration.prototype.item),
  create: method<(tag: string) => HTMLElement>(Document.prototype.createElement), query: method(Document.prototype.querySelectorAll), queryElements: method(Element.prototype.querySelectorAll), body: accessor(Document.prototype,"body"), root: accessor(Document.prototype,"documentElement"), scrollingElement: accessor(Document.prototype,"scrollingElement"),
  active: accessor(Document.prototype,"activeElement"),
  elementAt: method(Document.prototype.elementFromPoint),
  sheets: accessor(Document.prototype,"styleSheets"), adoptedSheets: accessor(Document.prototype,"adoptedStyleSheets"), sheetCount: accessor(StyleSheetList.prototype,"length"), sheetAt: method(StyleSheetList.prototype.item),
  sheetOwner: accessor(StyleSheet.prototype,"ownerNode"),
  nestedRules: accessor(CSSStyleRule.prototype,'cssRules'),
  frameDocument: accessor(HTMLIFrameElement.prototype,"contentDocument"),
  documentOpen: method(Document.prototype.open as () => Document), documentWrite: method(Document.prototype.write), documentClose: method(Document.prototype.close),
  width: accessor(window,"innerWidth"), height: accessor(window,"innerHeight"), scrollX: accessor(window,"scrollX"), scrollY: accessor(window,"scrollY"),
  dpr: accessor(window,"devicePixelRatio"),
  inputValue: accessor(HTMLInputElement.prototype,"value"), textareaValue: accessor(HTMLTextAreaElement.prototype,"value"),
  selectIndex: accessor(HTMLSelectElement.prototype,"selectedIndex"), setSelectIndex: accessor(HTMLSelectElement.prototype,"selectedIndex","set"),
  imageComplete: accessor(HTMLImageElement.prototype,"complete"), imageWidth: accessor(HTMLImageElement.prototype,"naturalWidth"), imageHeight: accessor(HTMLImageElement.prototype,"naturalHeight"),
  imageSrc: accessor(HTMLImageElement.prototype,"src","set"), decode: method(HTMLImageElement.prototype.decode), Image,
  canvasWidth: accessor(HTMLCanvasElement.prototype,"width","set"), canvasHeight: accessor(HTMLCanvasElement.prototype,"height","set"),
  pixelWidth: accessor(HTMLCanvasElement.prototype,'width'), pixelHeight: accessor(HTMLCanvasElement.prototype,'height'),
  context: method(HTMLCanvasElement.prototype.getContext), draw: method(CanvasRenderingContext2D.prototype.drawImage as (image: CanvasImageSource, x: number, y: number) => void),
  drawSized: method(CanvasRenderingContext2D.prototype.drawImage as (image: CanvasImageSource, x: number, y: number, width: number, height: number) => void), scale: method(CanvasRenderingContext2D.prototype.scale),
  save: method(CanvasRenderingContext2D.prototype.save), restore: method(CanvasRenderingContext2D.prototype.restore), begin: method(CanvasRenderingContext2D.prototype.beginPath), rectPath: method(CanvasRenderingContext2D.prototype.rect), clip: method(CanvasRenderingContext2D.prototype.clip as () => void),
  fillStyle: accessor(CanvasRenderingContext2D.prototype,"fillStyle","set"), fill: method(CanvasRenderingContext2D.prototype.fillRect),
  toDataURL: method(HTMLCanvasElement.prototype.toDataURL), toBlob: method(HTMLCanvasElement.prototype.toBlob),
  createImageBitmap: typeof window.createImageBitmap === "function" ? window.createImageBitmap.bind(window) : null,
  serialize: method(XMLSerializer.prototype.serializeToString), XMLSerializer,
  Error, WeakMap, mapGet: method(WeakMap.prototype.get), mapSet: method(WeakMap.prototype.set),
  Promise: nativePromise, promiseAll: nativePromise.all.bind(nativePromise), pinPromise, then: safeThen, preventExtensions: Object.preventExtensions, setPrototype: Object.setPrototypeOf, define: definePromise, createObject: createRecordObject, record: captureRecord, freeze: freezeRecord,
  lower: method(String.prototype.toLowerCase), includes: method(String.prototype.includes), parse: Number.parseFloat, encode: encodeURIComponent, finite: Number.isFinite, floor: Math.floor, ceil: Math.ceil,
}))
