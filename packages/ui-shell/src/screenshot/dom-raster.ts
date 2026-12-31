// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Native DOM capture only. Kernel screens use CaptureVisibleRegion instead.
import { neutralPagePalette } from "@chariox/terminal-os-model"
import {intersection,type Rect} from "./geometry.js"
import { captureRecord, domPrimitives } from "./dom-primitives.js"
import { freezePositions, openMeasurementFrame, type PositionCopy } from "./dom-scroll-geometry.js"
import {captureVerification} from "./dom-capture-verification.js"
import {inside, textScrollers, scrollContentClip} from "./dom-text-scroll.js"
import { modalTree } from "./dom-modal-layer.js"
import {isCaptureNode} from './capture-exclusions.js'
import {createPaintPolicy,protectedSelector} from './dom-paint-policy.js'
import {embedDocumentFonts,loadDeclaredFonts} from './dom-font-capture.js'
import {fontFaceCss} from './dom-font-faces.js'
import {isScreenshotSurface} from './registry.js'
import {modalCaptureRoot} from './dom-region-root.js'
import {prepareProviderMasks} from './dom-provider-mask.js'
import {resolvedBoxDimension,resolvedGridTracks} from './resolved-box-dimension.js'
import {textControlContent} from './dom-text-control.js'
import {prepareWallpaper} from './dom-wallpaper.js'
const protectedPaintSelector = protectedSelector.split(",").flatMap(selector => [selector, `${selector} *`]).join(",")
export type CaptureOmission={reason:string;rect:Rect}
/** A surface's own pixels, placed in its box in CSS pixels. */
export type SurfacePicture=Rect&{url:string}
async function renderVisibleDomCanvas(region: Rect, options: {surfacePicture?(element:Element):SurfacePicture|undefined;onOmission?(omission:CaptureOmission):void} = captureRecord({})): Promise<{canvas: HTMLCanvasElement; verify: () => void}> {
  const p = domPrimitives
  if (!p) throw new Error("DOM capture needs a browser document")
  if (!p.finite(region.x) || !p.finite(region.y) || !p.finite(region.width) || !p.finite(region.height) || region.width <= 0 || region.height <= 0
    || region.width * region.height > 16 * 1024 * 1024) throw new p.Error("Capture region exceeds limit")
  const width = p.width(window), height = p.height(window), scrollX = p.scrollX(window), scrollY = p.scrollY(window)
  const scale=p.dpr(window),pixelWidth=p.ceil(region.width*scale),pixelHeight=p.ceil(region.height*scale)
  if(pixelWidth*pixelHeight>16*1024*1024)throw new p.Error("Capture region exceeds limit")
  const bounded=modalCaptureRoot(region)
  const sourceRoot=bounded?.root??p.root(document)
  const [maskPaint,wallpaper]=await p.pinPromise(p.promiseAll([
    prepareProviderMasks(sourceRoot,region,scale),
    prepareWallpaper(),
    loadDeclaredFonts(),
  ]))
  const policy=createPaintPolicy(e=>!!options.surfacePicture && isScreenshotSurface(e),sourceRoot,region,maskPaint,wallpaper)
  policy.verifyDocument()
  const fonts=await embedDocumentFonts(policy.fonts()),imageCss=wallpaper.style+fontFaceCss(fonts)
  const verification=captureVerification(region,policy,sourceRoot,()=>{if(bounded&&bounded.check()!==bounded.background)verification.fail()})
  const textScroll=textScrollers(region)
  let paintTarget: Element|null=null,paintClip: Rect|null=null
  const hiddenContent=(e: Element)=>{
    if(paintTarget && !inside(e,paintTarget))return true
    if(e===paintTarget)return false
    for(let parent=p.parent(e);parent && parent!==paintTarget;parent=p.parent(parent))if(textScroll.has(parent))return true
    return false
  }
  const positions = p.createObject(null) as Record<number, PositionCopy>
  let positionCount = 0, modalCount=0
  const omitted=new p.WeakMap<Element,boolean>()
  let pseudoRules='',pseudoIndex=0
  const addPseudoStyle=(tree:Element)=>{
    if(!pseudoRules)return null
    const element=p.create(document,'style'),text=pseudoRules
    p.text(element,text);p.append(tree,element);pseudoRules=''
    return p.record({element,text})
  }
  const modals=p.createObject(null) as Record<number, Element>
  const active=p.active(document),activeModal=active ? p.closest(active,"dialog:modal") : null
  const create = (tag: string) => p.create(document,tag)
  const cssValue = (style: CSSStyleDeclaration, key: string) => p.property(style,key)
  const rootNode=p.root(document),bodyNode=p.body(document),scrollRoot=p.scrollingElement(document)
  const rootStyle=p.computed(rootNode),bodyStyle=p.computed(bodyNode)
  const bodyPropagation=cssValue(rootStyle,"contain")==="none" && cssValue(bodyStyle,"contain")==="none"
    && cssValue(rootStyle,"content-visibility")==="visible" && cssValue(bodyStyle,"content-visibility")==="visible"
    && cssValue(bodyStyle,"display")!=="none"
  const bodyViewportOverflow=bodyPropagation && cssValue(rootStyle,"overflow-x")==="visible" && cssValue(rootStyle,"overflow-y")==="visible"
  const rootColor=cssValue(rootStyle,"background-color")
  const canvasColor=bounded?.background??(bodyPropagation && rootColor==="rgba(0, 0, 0, 0)" && cssValue(rootStyle,"background-image")==="none" ? cssValue(bodyStyle,"background-color") : rootColor)
  type Context = {original: Element, copy: Element, parent: Context | null, layer: boolean}
  const copyChildren = (node: Node, copy: Element, left: number, top: number, context: Context) => {
    const children = p.children(node)
    for (let i=0; i<p.nodeCount(children); i++) { const next=clone(p.nodeAt(children,i)!,left,top,context,context.layer); if(next)p.append(copy,next) }
  }
  const clone = (node: Node, scrollLeft=0, scrollTop=0, ancestors: Context | null=null, layer=false): Node | null => {
    if (p.nodeType(node) === 3) {
      const copy=p.clone(node,false),parent=p.parent(node) as Element|null
      if(parent && !hiddenContent(parent) && (paintTarget || !textScroll.has(parent)))verification.add(node,copy,paintClip)
      return copy
    }
    if (p.nodeType(node) !== 1) return null
    const element = node as Element, tag = p.tag(element) as string
    const ghost=policy.ghost(element)
    if (isCaptureNode(element) || policy.invisible(element) && !ghost) return null
    const style = p.computed(element)
    if (cssValue(style,"display") === "none" || cssValue(style,"visibility") === "hidden") return null
    const kind=policy.record(element)
    if(tag==="DIALOG" && p.matches(element,":modal") && !layer) {
      modals[modalCount++]=element
      const hidden=create("dialog")
      p.set(hidden,"style","display:none!important;")
      return hidden
    }
    const opaque=kind==='redacted',surface=kind==='surface',bitmap=kind==='bitmap',clipped=kind==='clipped',missing=kind==='omitted',control=policy.control(element)
    const copy = opaque || surface || clipped || missing || control || tag==='CANVAS' ? create("div") : p.clone(element,false) as Element
    if(missing&&!p.mapGet(omitted,element)) {
      const rect=intersection(region,p.bounds(element))
      if(rect)options.onOmission?.(p.record({reason:policy.omission(element),rect}))
      p.mapSet(omitted,element,true)
    }
    const attributes = p.attributes(copy)
    for(let i=p.attributeCount(attributes)-1;i>=0;i--) {
      const name = p.attributeName(p.attributeAt(attributes,i)) as string
      if ((name[0]==="o" && name[1]==="n") || name==="src" || name==="srcset" || name==="href" || name==="value") p.remove(copy,name)
    }
    const hidden=hiddenContent(element),paint=hidden ? policy.without : policy.embed
    let css = ""
    for(let i=0;i<p.styleCount(style);i++) {
      const key=p.styleAt(style,i),value=cssValue(style,key)
      css+=key+":"+(key==="background-image" && value!=="none" ? paint(value) : value)+";"
    }
    // The hidden measurement document must lay out auto-visible content.
    // Retain its implicit containing block and paint containment explicitly.
    if(cssValue(style,"content-visibility")==="auto") {
      let contain=cssValue(style,"contain")
      if(contain==="none")contain=""
      if(contain!=="strict" && contain!=="content") {
        if(!p.includes(contain,"layout"))contain+=" layout"
        if(!p.includes(contain,"style"))contain+=" style"
        if(!p.includes(contain,"paint"))contain+=" paint"
      }
      css+=`content-visibility:visible!important;contain:${contain}!important;`
    }
    css+="animation:none!important;transition:none!important;caret-color:transparent!important;"
    if(p.namespace(element)==='http://www.w3.org/1999/xhtml') {
      css+=`width:${resolvedBoxDimension(cssValue(style,'width'))}!important;height:${resolvedBoxDimension(cssValue(style,'height'))}!important;`
      css+=`grid-template-rows:${resolvedGridTracks(cssValue(style,'grid-template-rows'))}!important;grid-template-columns:${resolvedGridTracks(cssValue(style,'grid-template-columns'))}!important;`
    }
    // Resolving 1.45 to rounded CSS pixels changes Blink's line-box rounding.
    // Preserve the numeric form so long transcripts and their clips stay aligned.
    const lineHeight=p.unitlessLineHeight(element)
    if(lineHeight!==null)css+=`line-height:${lineHeight}!important;`
    const mask=kind==='box'?maskPaint(element):null
    if(mask)css+=`mask-image:url("${mask}")!important;`
    if(tag==='TEXTAREA'&&cssValue(style,'field-sizing')==='content') {
      const b=p.bounds(element)
      css+=`field-sizing:fixed!important;box-sizing:border-box!important;width:${b.width}px!important;height:${b.height}px!important;`
    }
    if((opaque || surface || missing || ghost || tag==="CANVAS") && cssValue(style,"display")==="inline")css+="display:inline-block!important;"
    const position=cssValue(style,"position")
    const html=p.namespace(element)==="http://www.w3.org/1999/xhtml"
    const parent=html ? p.offsetParent(element) as HTMLElement | null : null
    let scope: Element | null=null
    for(let context=ancestors;context;context=context.parent)if(context.original===parent){scope=context.copy;break}
    const modal=layer && tag==="DIALOG" && p.matches(element,":modal")
    // Relative displacement affects paint, preserving every flex/grid/table
    // item and the original fixed containing blocks (unlike a transform).
    if(bounded&&element===sourceRoot) {
      const b=p.bounds(element)
      css+=`position:fixed!important;left:${b.x}px!important;top:${b.y}px!important;right:auto!important;bottom:auto!important;margin:0!important;box-sizing:border-box!important;width:${b.width}px!important;height:${b.height}px!important;`
    } else if(modal) {
      css+=`position:fixed!important;left:${p.offsetLeft(element)}px!important;top:${p.offsetTop(element)}px!important;right:auto!important;bottom:auto!important;margin:0!important;`
    } else if(element===rootNode) {
      const left=cssValue(style,"left"),top=cssValue(style,"top")
      const x=position==="static" || left==="auto" ? "0px" : left,y=position==="static" || top==="auto" ? "0px" : top
      css+=`position:relative!important;left:calc(${x} - ${scrollX}px)!important;top:calc(${y} - ${scrollY}px)!important;overflow:visible!important;`
    } else if(position==="fixed" || position==="absolute") {
      const left=position==="fixed" ? (parent && parent!==scrollRoot && parent!==paintTarget ? p.scrollLeft(parent) : 0) : parent===p.parent(element) ? scrollLeft : 0
      const top=position==="fixed" ? (parent && parent!==scrollRoot && parent!==paintTarget ? p.scrollTop(parent) : 0) : parent===p.parent(element) ? scrollTop : 0
      if(left || top)css+=`left:${p.offsetLeft(element)-left}px!important;top:${p.offsetTop(element)-top}px!important;right:auto!important;bottom:auto!important;margin:0!important;`
    } else if(position==="sticky" && html) {
      css+=`position:relative!important;left:${-scrollLeft}px!important;top:${-scrollTop}px!important;right:auto!important;bottom:auto!important;`
      let left=p.offsetLeft(element),top=p.offsetTop(element)
      for(let ancestor=p.parent(element);ancestor;ancestor=p.parent(ancestor)) {
        if(ancestor!==scrollRoot) {left-=p.scrollLeft(ancestor);top-=p.scrollTop(ancestor)}
        if(ancestor===parent)break
      }
      positions[positionCount++]=p.record({copy,parent:scope,relative:true,left,top,shiftX:-scrollLeft,shiftY:-scrollTop})
    } else if(scrollLeft || scrollTop) {
      const left=cssValue(style,"left"),right=cssValue(style,"right"),top=cssValue(style,"top"),bottom=cssValue(style,"bottom")
      const x=position==="static" || (left==="auto" && right==="auto") ? "0px" : left!=="auto" ? left : `(-1 * ${right})`
      const y=position==="static" || (top==="auto" && bottom==="auto") ? "0px" : top!=="auto" ? top : `(-1 * ${bottom})`
      css+=`position:relative!important;left:calc(${x} - ${scrollLeft}px)!important;top:calc(${y} - ${scrollTop}px)!important;right:auto!important;bottom:auto!important;`
    }
    if(position==="absolute" && html && !modal) {
      positions[positionCount++]=p.record({copy,parent:scope,relative:false,
        left:p.offsetLeft(element)-(parent && parent!==scrollRoot && parent!==paintTarget ? p.scrollLeft(parent) : 0),
        top:p.offsetTop(element)-(parent && parent!==scrollRoot && parent!==paintTarget ? p.scrollTop(parent) : 0),shiftX:0,shiftY:0})
    }
    // A zero-offset clipping box paints the already-displaced descendants.
    // Suppress synthetic SVG-image scrollbars; the viewport camera owns root
    // scrolling and propagated body overflow.
    if(element===bodyNode && bodyViewportOverflow)css+="overflow:visible!important;"
    else if(element!==rootNode) {
      if(cssValue(style,"overflow-x")==="auto" || cssValue(style,"overflow-x")==="scroll")css+="overflow-x:hidden!important;"
      if(cssValue(style,"overflow-y")==="auto" || cssValue(style,"overflow-y")==="scroll")css+="overflow-y:hidden!important;"
    }
    // Hiding the scrollbar must retain its layout gutter. Otherwise a headed
    // browser's transcript gains width, wraps differently and fails verification.
    if(html&&element!==rootNode&&cssValue(style,'scrollbar-gutter')==='auto'
      &&p.offsetWidth(element)-p.clientWidth(element)-p.parse(cssValue(style,'border-left-width'))-p.parse(cssValue(style,'border-right-width'))>.5)
      css+='scrollbar-gutter:stable!important;'
    // Scroll text and inline content together in a separate paint pass. Both
    // copies keep every node in its original parent and original layout slot.
    const textScroller=textScroll.has(element)
    if(hidden)css+="visibility:hidden!important;"
    if(textScroller && element!==paintTarget)css+="color:transparent!important;-webkit-text-fill-color:transparent!important;text-shadow:none!important;text-decoration:none!important;-webkit-text-stroke-color:transparent!important;"
    if(element===paintTarget) {
      const contentWidth=p.clientWidth(element)-p.parse(cssValue(style,"padding-left"))-p.parse(cssValue(style,"padding-right"))
      css+=`box-sizing:content-box!important;width:${contentWidth}px!important;min-width:0!important;max-width:none!important;transform:${cssValue(style,"transform")==="none" ? "" : cssValue(style,"transform")} translate(${-p.scrollLeft(element)}px,${-p.scrollTop(element)}px)!important;overflow:visible!important;background:none!important;border-color:transparent!important;border-image:none!important;box-shadow:none!important;outline:none!important;`
    }
    if(!hidden && element!==paintTarget)verification.add(element,copy,paintClip,opaque || surface || bitmap || clipped || missing,textScroller || !!control)
    p.set(copy,"style",css)
    const marker=policy.pseudo(element,2)
    if(marker) {
      const id=`${pseudoIndex++}`
      p.set(copy,'data-chariox-capture-marker',id)
      pseudoRules+=`[data-chariox-capture-marker="${id}"]::marker{${marker}}`
    }
    if(missing) {
      p.set(copy,'style',css+`overflow:hidden!important;background:${neutralPagePalette.dark.line}!important;background-image:none!important;color:${neutralPagePalette.dark.text}!important;`)
      p.text(copy,`Omitted: ${policy.omission(element)}`)
    } else if(control) {
      const content=textControlContent(element,copy,css,control.value,control.placeholder,`${pseudoIndex++}`,verification.fail)
      pseudoRules+=content.placeholderRule
      verification.addControl(content)
    } else if(clipped) {const b=p.bounds(element);p.set(copy,'style',css+`box-sizing:border-box!important;width:${b.width}px!important;height:${b.height}px!important;${ghost?'opacity:0':'visibility:hidden'}!important;background:none!important;mask-image:none!important;border-image:none!important;list-style-image:none!important;`)}
    else if(opaque) p.set(copy,"style",css+"background:black!important;color:transparent!important;border-color:black!important;")
    else if(surface) {
      const picture=hidden ? undefined : options.surfacePicture!(element)
      if(picture)p.set(copy,"style",css+`background-image:url("${picture.url}")!important;background-position:${picture.x}px ${picture.y}px!important;background-size:${picture.width}px ${picture.height}px!important;background-repeat:no-repeat!important;background-origin:padding-box!important;`)
    }
    else if(tag === "CANVAS") {
      const image=create("img");p.set(image,"style","display:block;width:100%;height:100%;");p.set(image,"src",policy.bitmap(element));p.append(copy,image)
    } else if(tag === "IMG")p.set(copy,"src",policy.bitmap(element))
    else {
      const pseudo=(index:number)=>{
        const css=policy.pseudo(element,index)
        if(!css)return
        const box=create('span')
        p.set(box,'style',paint(css)+`content:normal!important;animation:none!important;transition:none!important;${hidden?'visibility:hidden!important;':''}`)
        p.text(box,policy.pseudoText(element,index))
        p.append(copy,box)
      }
      const top=element===scrollRoot || textScroller ? 0 : p.scrollTop(element),left=element===scrollRoot || textScroller ? 0 : p.scrollLeft(element)
      pseudo(0)
      copyChildren(node,copy,left,top,p.record({original:element,copy,parent:ancestors,layer}))
      pseudo(1)
    }
    return copy
  }
  const layers=p.createObject(null) as Record<number,{svg:string,clip:Rect|null,backdrop:string|null}>
  let layerCount=0
  const frame=await openMeasurementFrame(width,height,fonts)
  try {
    let recordStart=verification.count()
    const root=clone(sourceRoot,0,0,null,!!bounded) as Element | null
    if(!root)throw new p.Error("Native capture root unavailable")
    // The image keeps the page's own viewport, which a fixed background is placed against, and the canvas crops it to the region.
    const serialize=(element: Element)=>`<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}">${imageCss ? `<style>${imageCss}</style>` : ""}<foreignObject width="${width}" height="${height}">${p.serialize(new p.XMLSerializer(),element)}</foreignObject></svg>`
    const rootPseudoStyle=addPseudoStyle(root)
    freezePositions(frame,root,positions,positionCount,()=>{verification.measure(recordStart);layers[layerCount++]=p.freeze(p.record({svg:serialize(root),clip:null,backdrop:null}))},rootPseudoStyle)
    const addModal=(element: Element)=>{
      positionCount=0;recordStart=verification.count()
      const tree=modalTree(element,node=>clone(node,0,0,null,true) as Element,width,height)
      const pseudoStyle=addPseudoStyle(tree)
      freezePositions(frame,tree,positions,positionCount,()=>{verification.measure(recordStart);layers[layerCount++]=p.freeze(p.record({svg:serialize(tree),clip:null,backdrop:policy.backdrop(element)}))},pseudoStyle)
    }
    for(let i=0;i<textScroll.targets.length;i++) {
      paintTarget=textScroll.targets[i]!
      paintClip=scrollContentClip(paintTarget,verification.fail)
      recordStart=verification.count();positionCount=0
      const tree=clone(rootNode) as Element
      const pseudoStyle=addPseudoStyle(tree)
      freezePositions(frame,tree,positions,positionCount,()=>{verification.measure(recordStart);layers[layerCount++]=p.freeze(p.record({svg:serialize(tree),clip:paintClip,backdrop:null}))},pseudoStyle)
    }
    paintTarget=null;paintClip=null
    // Ordinary text content is below the top layer, including its backdrop.
    for(let i=0;i<modalCount;i++)if(modals[i]!==activeModal)addModal(modals[i]!)
    for(let i=0;i<modalCount;i++)if(modals[i]===activeModal)addModal(modals[i]!)
  } finally {frame.release()}
  verification.verify()
  const canvas=create("canvas");p.canvasWidth(canvas,pixelWidth);p.canvasHeight(canvas,pixelHeight)
  const context=p.context(canvas,"2d")
  p.scale(context,scale,scale)
  p.fillStyle(context,canvasColor);p.fill(context,0,0,region.width,region.height)
  for(let i=0;i<layerCount;i++) {
    const layer=layers[i]!
    if(layer.backdrop) {p.fillStyle(context,layer.backdrop);p.fill(context,0,0,region.width,region.height)}
    const image=new p.Image();p.imageSrc(image,"data:image/svg+xml;charset=utf-8,"+p.encode(layer.svg));await p.pinPromise(p.decode(image))
    const clip=layer.clip
    p.save(context)
    if(clip) {p.begin(context);p.rectPath(context,clip.x-region.x,clip.y-region.y,clip.width>0 ? clip.width : 0,clip.height>0 ? clip.height : 0);p.clip(context)}
    p.drawSized(context,image,-region.x,-region.y,width,height);p.restore(context)
  }
  verification.verify()
  p.fillStyle(context,"black")
  const elements=p.query(document,protectedPaintSelector)
  for(let i=0;i<p.nodeCount(elements);i++) {
    const element=p.nodeAt(elements,i)! as Element,style=p.computed(element)
    if(cssValue(style,"display")==="none"||cssValue(style,"visibility")==="hidden")continue
    const b=p.bounds(element)
    p.fill(context,p.floor(b.x-region.x),p.floor(b.y-region.y),p.ceil(b.width)+1,p.ceil(b.height)+1)
  }
  return p.record({canvas: canvas as HTMLCanvasElement, verify: verification.verify})
}

export async function renderVisibleDomBitmap(region: Rect, options: {surfacePicture?(element:Element):SurfacePicture|undefined;onOmission?(omission:CaptureOmission):void} = captureRecord({})): Promise<ImageBitmap> {
  const p = domPrimitives
  if (!p) throw new Error("DOM capture needs a browser document")
  const {canvas, verify} = await renderVisibleDomCanvas(region, options)
  if (!p.createImageBitmap) {
    const blob = await new p.Promise<Blob>((resolve,reject)=>p.toBlob(canvas,blob=>{
      if(blob){try{verify();resolve(blob)}catch(error){reject(error)}}
      else reject(new p.Error("DOM capture failed"))
    },"image/png"))
    return createImageBitmap(blob)
  }
  const bitmap = await p.pinPromise(p.createImageBitmap(canvas))
  verify()
  return bitmap
}

export async function renderVisibleDom(region: Rect, options: {surfacePicture?(element:Element):SurfacePicture|undefined;onOmission?(omission:CaptureOmission):void} = captureRecord({})): Promise<Blob> {
  const p = domPrimitives
  if (!p) throw new Error("DOM capture needs a browser document")
  const {canvas, verify} = await renderVisibleDomCanvas(region, options)
  const encoded = new p.Promise<Blob>((resolve,reject)=>p.toBlob(canvas,blob=>{
    // A mutable Blob.prototype.then must not replace pixels when an async
    // return resolves. Structured cloning still preserves the native Blob.
    if(blob) { try {verify();p.setPrototype(blob,null);p.preventExtensions(blob);resolve(blob)}catch(error){reject(error)} }
    else reject(new p.Error("DOM capture failed"))
  },"image/png"))
  // Async return must not resolve through an App-provided Promise.then either.
  p.pinPromise(encoded)
  p.define(encoded,"then",{value:(resolve: (blob: Blob) => void,reject: (error: unknown) => void)=>p.then(encoded,resolve,reject)})
  return await encoded
}
