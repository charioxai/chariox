// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { protectedSelector } from "./protection.js"
import type {Rect} from "./geometry.js"
import {domPrimitives} from "./dom-primitives.js"
import {textRects} from "./dom-capture-verification.js"
import {intersects} from "./dom-geometry-guard.js"
import {foregroundPaintOverlaps,unscaledOutlineContext} from './foreground-paint.js'
import {isCaptureNode} from './capture-exclusions.js'
const p=domPrimitives!
export function inside(element: Element, ancestor: Element): boolean {
  for(let next: Element|null=element;next;next=p.parent(next))if(next===ancestor)return true
  return false
}
export function textScrollers(region: Rect) {
  const targets: Element[]=p.setPrototype([] as Element[],null),known=new p.WeakMap<Element,boolean>()
  const discover=(node: Node)=>{
    if(p.nodeType(node)!==1)return
    const e=node as Element
    if(isCaptureNode(e) || p.closest(e,protectedSelector) || !p.visible(e))return
    const children=p.children(e)
    if(e!==p.scrollingElement(document) && intersects(p.bounds(e),region) && (p.scrollLeft(e)||p.scrollTop(e))) {
      for(let i=0;i<p.nodeCount(children);i++)if(p.nodeType(p.nodeAt(children,i)!)===3 && textRects(p.nodeAt(children,i)!).length) {
        targets[targets.length]=e;p.mapSet(known,e,true);break
      }
    }
    for(let i=0;i<p.nodeCount(children);i++)discover(p.nodeAt(children,i)!)
  }
  discover(p.root(document))
  return p.record({targets,has:(element: Element)=>!!p.mapGet(known,element)})
}
// A whole-content paint pass retains anonymous text and inline layout. Its
// original box is painted in the base tree; the pass uses the actual scrollport.
// Reject clips/compositing we cannot reproduce and unrelated overlapping boxes
// rather than changing their paint order when adding this pass.
export function scrollContentClip(target: Element, fail: () => never): Rect {
  const b=p.bounds(target),root=p.scrollingElement(document)
  const clip=p.record({x:b.x+p.clientLeft(target),y:b.y+p.clientTop(target),width:p.clientWidth(target),height:p.clientHeight(target)})
  for(let ancestor: Element|null=target;ancestor;ancestor=p.parent(ancestor)) {
    const style=p.computed(ancestor),contain=p.property(style,"contain")
    if(p.includes(contain,"paint") || contain==="strict" || contain==="content" || p.property(style,"content-visibility")!=="visible")fail()
    if(p.property(style,"transform")!=="none" || p.property(style,"translate")!=="none" || p.property(style,"scale")!=="none" || p.property(style,"rotate")!=="none"
      || p.property(style,"clip")!=="auto" || p.property(style,"zoom")!=="1" || p.property(style,"offset-path")!=="none"
      || p.property(style,"clip-path")!=="none" || p.property(style,"border-radius")!=="0px" || p.property(style,"perspective")!=="none"
      || p.property(style,"filter")!=="none" || p.property(style,"backdrop-filter")!=="none" || p.property(style,"opacity")!=="1"
      || p.property(style,"mix-blend-mode")!=="normal" || p.property(style,"mask-image")!=="none" || p.matches(ancestor,"dialog:modal"))fail()
    if(ancestor!==target && ancestor!==root && (p.property(style,"overflow-x")!=="visible" || p.property(style,"overflow-y")!=="visible")) {
      const a=p.bounds(ancestor),x=a.x+p.clientLeft(ancestor),y=a.y+p.clientTop(ancestor)
      const right=clip.x+clip.width<x+p.clientWidth(ancestor) ? clip.x+clip.width : x+p.clientWidth(ancestor)
      const bottom=clip.y+clip.height<y+p.clientHeight(ancestor) ? clip.y+clip.height : y+p.clientHeight(ancestor)
      clip.x=clip.x>x ? clip.x : x;clip.y=clip.y>y ? clip.y : y
      clip.width=right-clip.x;clip.height=bottom-clip.y
    }
  }
  const check=(node: Node)=>{
    if(p.nodeType(node)!==1)return
    const e=node as Element
    if(isCaptureNode(e) || !p.visible(e,false))return
    if(p.visible(e) && !inside(e,target) && !inside(target,e)) {
      const bounds=p.bounds(e),css=p.computed(e)
      // the later text pass must not cover foreground
      // shadows, filters or outlines whose border box misses the scrollport.
      if(intersects(bounds,clip) || foregroundPaintOverlaps(bounds,clip,p.record({boxShadow:p.property(css,'box-shadow'),textShadow:p.property(css,'text-shadow'),filter:p.property(css,'filter'),backdropFilter:p.property(css,'backdrop-filter'),outlineStyle:p.property(css,'outline-style'),outlineWidth:p.property(css,'outline-width'),outlineOffset:p.property(css,'outline-offset')}),unscaledOutlineContext(e,(node,key)=>p.property(p.computed(node),key),node=>p.parent(node))))fail()
    }
    const children=p.children(e)
    for(let i=0;i<p.nodeCount(children);i++)check(p.nodeAt(children,i)!)
  }
  check(p.root(document))
  return clip
}
