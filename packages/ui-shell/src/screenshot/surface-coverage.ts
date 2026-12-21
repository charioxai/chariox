// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {foregroundPaintOverlaps,unscaledOutlineContext} from './foreground-paint.js'
import {hasObservedShadow} from './paint-observation.js'
import {transparentBox,hiddenPaint} from './transparent-box.js'
import {paintsBelowSurface,neutralContext} from './paint-order.js'
import {isCaptureNode} from './capture-exclusions.js'
import {assertCompositedSurface} from './dom-paint-policy.js'
import {intersection,visiblePixelRects,type Rect} from './geometry.js'
import {rectangularCoverage} from './rectangular-coverage.js'
const PSEUDOS = ['::before', '::after'] as const
const PAINT_INITIAL_PROPERTIES: readonly (readonly [string, string])[] = [
  ['box-shadow', 'none'], ['outline-style', 'none'], ['border-image-source', 'none'], ['float', 'none'], ['text-shadow', 'none'],
  ['text-indent', '0px'], ['overflow-clip-margin', '0px'], ['offset-path', 'none'], ['-webkit-box-reflect', 'none'], ['position-area', 'none'], ['zoom', '1'],
]
const TRANSLATE_BLOCKED_PROPERTIES = ['scale', 'rotate', 'perspective', 'offset-path'] as const

// With a region, a generated box that its host's geometry bounds away from the region does not count.
export function visiblePseudo(node:Element,pointerOnly=false,region?:Rect):boolean {
  for (let i = 0; i < PSEUDOS.length; i++) {
    const style = getComputedStyle(node, PSEUDOS[i]!)
    const content = style.content
    if (content && content !== 'none' && content !== 'normal'
      && style.display !== 'none' && style.visibility === 'visible' && (!pointerOnly || style.pointerEvents !== 'none')
      && !(region && pseudoBoundedOutside(node, style, region))) return true
  }
  return false
}
function textOverlaps(node:Element,region:Rect):boolean {
  let hasText = false
  const children = node.childNodes
  for (let i = 0; i < children.length; i++) {
    const child = children[i]!
    if (child.nodeType === Node.TEXT_NODE && child.textContent) { hasText = true; break }
  }
  if (!hasText) return false
  const range = document.createRange(); range.selectNodeContents(node)
  const rects = range.getClientRects()
  for (let i = 0; i < rects.length; i++) if (intersection(region, rects[i]!) !== null) return true
  return false
}
// Host realm only. An isolated App cannot install or exclude host nodes. When
// one trusted surface owns every selected pixel, its provider supplies the
// entire image; rendering the occluded host document would add no pixels.
// Hit testing every pixel of a large view takes seconds. With every outside box bounded and a convex hit area, the pixels that can
// differ from the interior are those at the region's edge and those under an outside pointer target: only those are tested.
function exhaustiveNear(element:Element,region:Rect,exotic:boolean,targets:Rect[],belongs:(x:number,y:number)=>boolean):(x:number,y:number)=>boolean {
  const edge=3
  if(exotic||targets.length>32||!convexHitArea(element))return belongs
  return (x,y)=>{
    let near=x<region.x+edge||x>region.x+region.width-edge||y<region.y+edge||y>region.y+region.height-edge
    if (!near) {
      for (let i = 0; i < targets.length; i++) {
        const box = targets[i]!
        if (x>=box.x-1&&x<=box.x+box.width+1&&y>=box.y-1&&y<=box.y+box.height+1) { near = true; break }
      }
    }
    return !near||belongs(x,y)
  }
}
// Whether a node can take hits outside its border box over the region (the box-based pass cannot bound these).
function hitsBeyondBox(node:Element,style:CSSStyleDeclaration,region:Rect,textOverlap:boolean):boolean {
  if(node.localName==='area'||node.shadowRoot||hasObservedShadow(node)||node.localName.includes('-')||node.hasAttribute('is'))return true
  if(textOverlap&&style.pointerEvents!=='none')return true
  if(style.display==='list-item'&&(style.listStyleType!=='none'||style.listStyleImage!=='none'))return true
  const box=node.getBoundingClientRect()
  if(node.namespaceURI!=='http://www.w3.org/1999/xhtml') {
    // Strokes escape only an svg whose overflow is visible.
    const svg=(node as SVGElement).ownerSVGElement??node,clip=getComputedStyle(svg)
    return !/^(?:hidden|clip)$/.test(clip.overflowX)||!/^(?:hidden|clip)$/.test(clip.overflowY)||intersection(region,svg.getBoundingClientRect())!==null
  }
  return (node.scrollWidth>node.clientWidth||node.scrollHeight>node.clientHeight)
    &&intersection(region,{x:box.x,y:box.y,width:Math.max(node.scrollWidth,box.width),height:Math.max(node.scrollHeight,box.height)})!==null
}
// A block-level host with hidden or clipped overflow paints none of its in-flow generated text outside its padding box.
function clipsInFlowText(host:CSSStyleDeclaration):boolean {
  if (!/^(?:block|flex|grid|flow-root|inline-block|inline-flex|inline-grid)$/.test(host.display)
    || !/^(?:hidden|clip)$/.test(host.overflowX) || !/^(?:hidden|clip)$/.test(host.overflowY)) return false
  const margin = host.getPropertyValue('overflow-clip-margin')
  return margin === '' || margin === '0px'
}
export function convexHitArea(element:Element):boolean {
  for(let node:Element|null=element;node;node=node.parentElement) {
    const style=getComputedStyle(node)
    // A display:contents element generates no box: it cannot clip, scroll or split the hit area, only its children do.
    if(style.display==='contents')continue
    if(style.clipPath!=='none'||style.contentVisibility!=='visible'||node.getClientRects().length!==1)return false
    // A scrollbar overlays the interior of the box it belongs to.
    const scrolls=/(?:auto|scroll|overlay|visible)/.test(style.overflowX+style.overflowY)&&(node.scrollWidth>node.clientWidth||node.scrollHeight>node.clientHeight)
    if(scrolls&&(node===document.documentElement||/(?:auto|scroll|overlay)/.test(style.overflowX+style.overflowY)))return false
  }
  return true
}
// Offsets in the host's own coordinates reach the viewport through the host's box only while every ancestor merely translates it.
function translatedOnly(host:Element):boolean {
  for(let node:Element|null=host;node;node=node.parentElement) {
    const style=getComputedStyle(node),transform=style.transform
    for (let i = 0; i < TRANSLATE_BLOCKED_PROPERTIES.length; i++) {
      if (style.getPropertyValue(TRANSLATE_BLOCKED_PROPERTIES[i]!) !== 'none') return false
    }
    if(style.getPropertyValue('zoom')!=='1')return false
    if(transform!=='none'&&!/^matrix\(1, 0, 0, 1, /.test(transform))return false
  }
  return true
}
// A WHITELIST, deliberately: a generated box counts as painting only inside its own border box when every property that can
// move or enlarge paint is at its initial value, and generated text additionally clips its own overflow. Each review round
// found one more way paint escapes a box, so a property missing from this list must never be assumed harmless: a new effect
// is refused until it is added here with its initial value. Custom properties paint nothing and are not consulted.
function paintStaysInBox(pseudo:CSSStyleDeclaration,hostClipsText=false):boolean {
  // An empty value is a property this browser does not implement, so it cannot paint.
  for (let i = 0; i < PAINT_INITIAL_PROPERTIES.length; i++) {
    const [key, value] = PAINT_INITIAL_PROPERTIES[i]!
    const current = pseudo.getPropertyValue(key)
    if (current !== '' && current !== value) return false
  }
  if(/^(?:""|'')$/.test(pseudo.content))return true
  if(hostClipsText)return true
  return pseudo.display!=='inline'&&/^(?:hidden|clip)$/.test(pseudo.overflowX)&&/^(?:hidden|clip)$/.test(pseudo.overflowY)
}
// A generated box whose rectangle the host's own geometry bounds: an in-flow one stays inside its host's box (the host's
// scroll size proves it overflows nothing); an absolute one against its positioned host sits at its computed offsets and
// margins under translation-only ancestors. Either way it is bounded, and one that cannot touch the region needs no stacking proof.
// Anything unproven refuses.
function pseudoBoundedOutside(host:Element,pseudo:CSSStyleDeclaration,region:Rect):boolean {
  const hostStyle=getComputedStyle(host)
  if(!neutralContext(pseudo)||!paintStaysInBox(pseudo,pseudo.position==='static'&&clipsInFlowText(hostStyle)))return false
  const box=host.getBoundingClientRect()
  if(pseudo.position==='static')
    // The pseudo sits somewhere inside the host's box; only a host that misses the region bounds it away from the region.
    return hostStyle.display!=='contents'&&host.scrollWidth<=host.clientWidth&&host.scrollHeight<=host.clientHeight
      &&parseFloat(pseudo.marginTop)>=0&&parseFloat(pseudo.marginRight)>=0&&parseFloat(pseudo.marginBottom)>=0&&parseFloat(pseudo.marginLeft)>=0
      &&intersection(region,box)===null
  // An absolute pseudo scrolls with its host's content: the offsets below are only the viewport position of an unscrolled host.
  if(pseudo.position!=='absolute'||hostStyle.position==='static'||!translatedOnly(host)||host.scrollLeft!==0||host.scrollTop!==0)return false
  const left=parseFloat(pseudo.left),top=parseFloat(pseudo.top),width=parseFloat(pseudo.width),height=parseFloat(pseudo.height),marginLeft=parseFloat(pseudo.marginLeft),marginTop=parseFloat(pseudo.marginTop)
  if(!Number.isFinite(left)||!Number.isFinite(top)||!Number.isFinite(width)||!Number.isFinite(height)||!Number.isFinite(marginLeft)||!Number.isFinite(marginTop))return false
  const extraX=pseudo.boxSizing==='border-box'?0:parseFloat(pseudo.paddingLeft)+parseFloat(pseudo.paddingRight)+parseFloat(pseudo.borderLeftWidth)+parseFloat(pseudo.borderRightWidth)
  const extraY=pseudo.boxSizing==='border-box'?0:parseFloat(pseudo.paddingTop)+parseFloat(pseudo.paddingBottom)+parseFloat(pseudo.borderTopWidth)+parseFloat(pseudo.borderBottomWidth)
  return intersection(region,{x:box.x+host.clientLeft+left+marginLeft,y:box.y+host.clientTop+top+marginTop,width:width+extraX,height:height+extraY})===null
}
export function coversCapture(element:Element,region:Rect,bounds:Rect):boolean {
  const overlap=intersection(region,bounds)
  if(!overlap || overlap.x!==region.x || overlap.y!==region.y || overlap.width!==region.width || overlap.height!==region.height)return false
  if(document.getSelection()?.isCollapsed===false)return false
  const popovers = document.querySelectorAll(':popover-open')
  for (let i = 0; i < popovers.length; i++) if (!isCaptureNode(popovers[i]!)) return false
  const belongs=(x:number,y:number)=>{const top=document.elementFromPoint(x,y);return !!top && (top===element || element.contains(top))}
  let rectangular=rectangularCoverage(element,region)
  // Geometry the boxes below cannot bound, and the pointer targets that overlap the region: they decide how much hit testing is exhaustive.
  let exotic=false
  const targets: Rect[]=[]
  // Pointer-inert foreground paint also occludes pixels. Audit the active
  // top-layer subtree, not just hit testing. Uncertain overlap falls back to
  // the checked DOM renderer (which may refuse), never to a guessed image.
  const owner=element.closest('dialog:modal')??document.documentElement
  for(const node of [owner,...owner.querySelectorAll('*')]) {
    const style=getComputedStyle(node)
    if(style.display==='none')continue
    const outside=node!==element&&!node.contains(element)&&!element.contains(node)
    const below=outside&&paintsBelowSurface(node,element)
    if(style.visibility==='hidden') {
      if(!below&&visiblePseudo(node)) {
        if(!isCaptureNode(node))return false
        if(!element.contains(node)&&visiblePseudo(node,true,region)){rectangular=false;exotic=true}
      }
      continue
    }
    const textOverlap=outside&&!below&&textOverlaps(node,region)
    // Pseudos can escape hidden/excluded hosts; SVG strokes and overflowing
    // text can hit outside the host's border box. Keep exhaustive ownership
    // checks for these cases unless the complete branch is proved below.
    if(!element.contains(node)&&!below&&visiblePseudo(node,true,region)){rectangular=false;exotic=true}
    if(outside&&!below&&(node.getAnimations().length||node.localName==='area'
      ||node.namespaceURI!=='http://www.w3.org/1999/xhtml'
      ||node.shadowRoot||hasObservedShadow(node)||node.localName.includes('-')||node.hasAttribute('is')
      ||style.display==='list-item'||textOverlap&&style.pointerEvents!=='none'
      ||node.scrollWidth>node.clientWidth||node.scrollHeight>node.clientHeight)) {
      rectangular=false
      if(!exotic&&hitsBeyondBox(node,style,region,textOverlap))exotic=true
    }
    // Even excluded UI and opacity:0 boxes participate in hit testing. Their
    // paint exclusion cannot grant pointer ownership to the source beneath.
    if(!exotic&&outside&&style.pointerEvents!=='none'&&!below) {
      const box=node.getBoundingClientRect()
      if(intersection(region,box)){rectangular=false;targets.push(box)}
    }
    if(isCaptureNode(node))continue
    if(node.shadowRoot||hasObservedShadow(node)||node.localName.includes('-'))return false
    if(hiddenPaint(node))continue
    for(let p = 0; p < PSEUDOS.length; p++) {
      const pseudo = PSEUDOS[p]!
      const generated=getComputedStyle(node,pseudo),content=generated.content
      if(content && content!=='none' && content!=='normal' && !paintsBelowSurface(node,element,pseudo) && !pseudoBoundedOutside(node,generated,region))return false
    }
    if(node===element || node.contains(element) || element.contains(node) || below)continue
    // Text indentation, first-letter layout and markers can paint outside the
    // element's border box. Range rectangles include displaced text runs;
    // uncertain marker paint has no complete border-box bound here.
    if(style.display==='list-item'&&(style.listStyleType!=='none'||style.listStyleImage!=='none'))return false
    if(textOverlap)return false
    // effects can paint beyond a pointer-inert sibling's border box.
    // Bound ordinary outlines; unknown effects still require checked DOM paint.
    const b=node.getBoundingClientRect()
    if(foregroundPaintOverlaps(b,region,style,unscaledOutlineContext(node,(e,key)=>getComputedStyle(e).getPropertyValue(key),e=>e.parentElement)))return false
    if(intersection(region,b)&&!transparentBox(node,style))return false
  }
  if(rectangular) {
    // Membership checks supplement the complete geometry/foreground proof.
    // They are never a substitute for auditing small interior occluders.
    for(const x of [region.x+region.width/4,region.x+3*region.width/4])
      for(const y of [region.y+region.height/4,region.y+3*region.height/4])if(!belongs(x,y))return false
  } else {
    const clips=visiblePixelRects(region,exhaustiveNear(element,region,exotic,targets,belongs))
    const clip = clips[0]
    if(clips.length!==1 || !clip || clip.x!==region.x || clip.y!==region.y || clip.width!==region.width || clip.height!==region.height)return false
  }
  assertCompositedSurface(element)
  return true
}
