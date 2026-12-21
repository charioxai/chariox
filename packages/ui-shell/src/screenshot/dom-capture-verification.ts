// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {Rect} from "./geometry.js"
import {domPrimitives} from "./dom-primitives.js"
import {DomCaptureChanged,clippedGeometry,exactCaptureError,intersects,sameGeometry} from "./dom-geometry-guard.js"
import {isCaptureNode} from './capture-exclusions.js'
import type {createPaintPolicy} from './dom-paint-policy.js'
const p=domPrimitives!
export function textRects(node: Node): Rect[] {
  const range=p.createRange(document);p.selectContents(range,node)
  const list=p.rangeRects(range),rects: Rect[]=p.setPrototype([] as Rect[],null)
  for(let i=0;i<p.rectCount(list);i++) {
    const r=p.readRect(p.rectAt(list,i)!)
    if(r.width>0 && r.height>0)rects[rects.length]=r
  }
  return rects
}
export function captureVerification(region: Rect,policy:ReturnType<typeof createPaintPolicy>,root:Element=p.root(document),checkContext:()=>void=()=>{}) {
  type Copy={source: Node,copy: Node,rects: Rect[],visible: Rect[],port: {width:number,height:number}|null,text: string|null,clip: Rect|null}
  const copies: Copy[]=p.setPrototype([] as Copy[],null),known=new p.WeakMap<Node,boolean>(),opaque=new p.WeakMap<Node,boolean>(),onlyBox=new p.WeakMap<Node,boolean>()
  const controls: {measure:()=>void,verify:()=>void,measured:boolean}[]=p.setPrototype([] as {measure:()=>void,verify:()=>void,measured:boolean}[],null)
  const fail=()=>{throw new p.Error(exactCaptureError)}
  const rects=(node: Node): Rect[]=>p.nodeType(node)===3 ? textRects(node) : p.setPrototype([p.bounds(node as Element)],null)
  const sourceVisible=(node: Node)=>{
    const element=p.nodeType(node)===1 ? node as Element : p.parent(node) as Element|null
    return !!element && p.visible(element)
  }
  const visibleRects=(node: Node,boxes: Rect[],paintClip: Rect|null): Rect[]=>{
    const clipped: Rect[]=p.setPrototype([] as Rect[],null),limit=p.record({...region})
    const restrict=(box: Rect)=>{
      const right=limit.x+limit.width<box.x+box.width ? limit.x+limit.width : box.x+box.width
      const bottom=limit.y+limit.height<box.y+box.height ? limit.y+limit.height : box.y+box.height
      limit.x=limit.x>box.x ? limit.x : box.x;limit.y=limit.y>box.y ? limit.y : box.y
      limit.width=right-limit.x;limit.height=bottom-limit.y
    }
    if(paintClip)restrict(paintClip)
    // Positioned content escapes overflow ancestors outside its containing
    // block. Follow the browser's actual offsetParent for that distinction.
    let skip: Element|null|undefined
    for(let element: Element|null=p.nodeType(node)===1 ? node as Element : p.parent(node);element;element=p.parent(element)) {
      const position=p.property(p.computed(element),'position')
      if((position==='absolute'||position==='fixed') && p.namespace(element)==='http://www.w3.org/1999/xhtml') {skip=p.offsetParent(element);break}
    }
    for(let ancestor=p.parent(node) as Element|null;ancestor;ancestor=p.parent(ancestor)) {
      if(skip!==undefined && ancestor!==skip)continue
      skip=undefined
      // Root overflow clips the viewport, not the scrolled root border box.
      if(p.tag(ancestor)==='HTML' || ancestor===p.scrollingElement(document))continue
      const style=p.computed(ancestor),contain=p.property(style,'contain'),cv=p.property(style,'content-visibility')
      const paint=p.includes(contain,'paint') || contain==='strict' || contain==='content' || cv!=='visible'
      const x=paint ? 'hidden' : p.property(style,'overflow-x'),y=paint ? 'hidden' : p.property(style,'overflow-y')
      if(x==='visible' && y==='visible')continue
      const b=p.bounds(ancestor)
      restrict(p.record({x:x==='visible' ? limit.x : b.x+p.clientLeft(ancestor),y:y==='visible' ? limit.y : b.y+p.clientTop(ancestor),
        width:x==='visible' ? limit.width : p.clientWidth(ancestor),height:y==='visible' ? limit.height : p.clientHeight(ancestor)}))
    }
    for(let i=0;i<boxes.length;i++) {
      // Keep empty intersections paired with their source box. Crossing a clip
      // edge by a subpixel must use the same tolerance as the complete geometry,
      // rather than turning one corresponding rectangle into a missing entry.
      clipped[clipped.length]=clippedGeometry(boxes[i]!,limit)
    }
    return clipped
  }
  const check=(item: Copy,changed=false)=>{
    const refuse=()=>{if(changed)throw new DomCaptureChanged(exactCaptureError);fail()}
    const live=sourceVisible(item.source) ? rects(item.source) : p.setPrototype([] as Rect[],null)
    if(item.port && (intersects(p.bounds(item.source as Element),region) || (item.rects.length>0 && intersects(item.rects[0]!,region)))
      && (p.clientWidth(item.source)!==item.port.width || p.clientHeight(item.source)!==item.port.height))refuse()
    if(item.text!==null && (p.textValue(item.source)!==item.text || p.textValue(item.copy)!==item.text))refuse()
    if(!sameGeometry(live,item.rects,region) || !sameGeometry(visibleRects(item.source,live,item.clip),item.visible,region))refuse()
  }
  return p.record({
    fail,
    addControl(control:{measure:()=>void,verify:()=>void}) {controls[controls.length]=p.record({...control,measured:false})},
    add(source: Node,copy: Node,clip: Rect|null=null,masked=false,boxOnly=false) {
      copies[copies.length]=p.record({source,copy,rects:p.setPrototype([] as Rect[],null),visible:p.setPrototype([] as Rect[],null),port:null,text:p.nodeType(source)===3 ? p.textValue(source) : null,clip})
      p.mapSet(known,source,true)
      if(masked)p.mapSet(opaque,source,true)
      if(boxOnly)p.mapSet(onlyBox,source,true)
    },
    measure(start: number) {
      for(let i=0;i<controls.length;i++){const control=controls[i]!;if(!control.measured){control.measure();control.measured=true}}
      for(let i=start;i<copies.length;i++) {
        const item=copies[i]!
        item.rects=sourceVisible(item.copy) ? rects(item.copy) : p.setPrototype([] as Rect[],null)
        item.visible=visibleRects(item.copy,item.rects,item.clip)
        if(p.nodeType(item.source)===1 && !p.mapGet(opaque,item.source) && !p.mapGet(onlyBox,item.source)) {
          const style=p.computed(item.source as Element)
          if(p.tag(item.source)==='HTML'||p.scrollLeft(item.source)||p.scrollTop(item.source)||p.property(style,'overflow-x')!=='visible'||p.property(style,'overflow-y')!=='visible') {
            item.port=p.record({width:p.clientWidth(item.copy),height:p.clientHeight(item.copy)})
          }
        }
        check(item)
      }
    },
    count:()=>copies.length,
    verify() {
      for(let i=0;i<controls.length;i++)controls[i]!.verify()
      checkContext()
      policy.verifyDocument()
      for(let i=0;i<copies.length;i++)check(copies[i]!,true)
      // Detect newly visible nodes added while image decode/encoding yielded.
      const walk=(node: Node)=>{
        if(p.nodeType(node)===1) {
          const e=node as Element,tag=p.tag(e)
          if(policy.invisible(e)||isCaptureNode(e))return
          if(!p.visible(e,false))return
          const box=p.bounds(e)
          if(sourceVisible(e) && intersects(box,region)) {
            if(!p.mapGet(known,e))throw new DomCaptureChanged(exactCaptureError)
          }
          if(sourceVisible(e)) {
            policy.check(e)
          }
          if(p.mapGet(opaque,e)||policy.clipped(e))return
          if(p.matches(e,'input,textarea,canvas,iframe,[data-chariox-observation-protected],[data-passkey-popup-root]') || p.shadow(e) || p.has(e,'is'))return
          for(let i=0;i<tag.length;i++)if(tag[i]==='-')return
        } else if(p.nodeType(node)===3) {
          if(sourceVisible(node) && !p.mapGet(known,node)) {
            const list=textRects(node)
            for(let i=0;i<list.length;i++)if(intersects(list[i]!,region))throw new DomCaptureChanged(exactCaptureError)
          }
          return
        } else return
        const children=p.children(node)
        for(let i=0;i<p.nodeCount(children);i++)walk(p.nodeAt(children,i)!)
      }
      walk(root)
    },
  })
}
