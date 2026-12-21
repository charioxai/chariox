// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {foregroundPaintOverlaps,unscaledOutlineContext} from './foreground-paint.js'
import {domPrimitives} from './dom-primitives.js'
import {isCaptureNode} from './capture-exclusions.js'
import {intersects,exactCaptureError} from './dom-geometry-guard.js'
import type {Rect} from './geometry.js'

const neutral:Record<string,string>=Object.assign(Object.create(null),{'filter':'none','backdrop-filter':'none','opacity':'1','mix-blend-mode':'normal','transform':'none','translate':'none','rotate':'none','scale':'none','perspective':'none','clip-path':'none','mask-image':'none','-webkit-mask-box-image-source':'none','-webkit-box-reflect':'none','zoom':'1','clip':'auto','offset-path':'none'})
const opaqueColour=Function.prototype.call.bind(RegExp.prototype.test,/^rgb\([\d.]+, [\d.]+, [\d.]+\)$/) as (value:string)=>boolean
const contains=(a:Rect,b:Rect)=>a.x<=b.x&&a.y<=b.y&&a.x+a.width>=b.x+b.width&&a.y+a.height>=b.y+b.height
const inside=(node:Node,root:Node)=>{for(let e:Node|null=node;e;e=domPrimitives!.parent(e))if(e===root)return true;return false}
// A native top-layer modal can fully occlude the underlying document. Capture
// the smallest covering subtree only after proving its background and paint
// context; unrelated animated controls behind it contribute no selected pixels.
export function modalCaptureRoot(region:Rect) {
  const p=domPrimitives!,fail=()=>{throw new p.Error(exactCaptureError)}
  const list=p.query(document,'dialog:modal'),modals:Element[]=p.setPrototype([],null)
  for(let i=0;i<p.nodeCount(list);i++){const e=p.nodeAt(list,i) as Element;if(!isCaptureNode(e))modals[modals.length]=e}
  if(modals.length!==1)return null
  const modal=modals[0]!
  if(!contains(p.bounds(modal),region))return null
  let root=modal
  const descend=(e:Element)=>{
    const children=p.children(e)
    for(let i=0;i<p.nodeCount(children);i++) {
      const child=p.nodeAt(children,i)!
      if(p.nodeType(child)!==1||isCaptureNode(child)||!p.visible(child as Element))continue
      if(contains(p.bounds(child as Element),region)){root=child as Element;descend(root);return}
    }
  }
  descend(root)
  const check=()=>{
    if(!p.matches(modal,'dialog:modal')||!inside(root,modal)||!contains(p.bounds(root),region))fail()
    let background:string|null=null
    for(let e:Element|null=root;e;e=p.parent(e)) {
      const css=p.computed(e)
      for(const key in neutral)if(p.property(css,key)!==neutral[key])fail()
      if(e!==root&&p.property(css,'text-decoration-line')!=='none')fail()
      if(e!==root&&(p.includes(p.property(css,'box-shadow'),'inset')||p.property(css,'outline-style')!=='none'&&p.parse(p.property(css,'outline-offset'))<0))fail()
      if(!background) {
        if(p.property(css,'background-image')!=='none')fail()
        const colour=p.property(css,'background-color')
        if(opaqueColour(colour)){if(p.property(css,'background-clip')==='text')fail();background=colour}
        else if(colour!=='rgba(0, 0, 0, 0)')fail()
      }
    }
    if(!background)fail()
    // Hit testing alone misses pointer-inert foreground paint. Reject other
    // top layers, generated foreground and overlapping modal siblings too.
    const top=p.query(document,':popover-open,:fullscreen,dialog:modal')
    for(let i=0;i<p.nodeCount(top);i++){const e=p.nodeAt(top,i)!;if(e!==modal&&!isCaptureNode(e))fail()}
    const walk=(e:Element)=>{
      if(isCaptureNode(e)||inside(e,root))return
      const css=p.computed(e)
      if(p.property(css,'display')==='none')return
      for(let i=0;i<2;i++){const content=p.property(p.computed(e,i===0?'::before':'::after'),'content');if(content&&content!=='none'&&content!=='normal')fail()}
      if(!inside(root,e)&&p.visible(e)) {
        const bounds=p.bounds(e)
        if(foregroundPaintOverlaps(bounds,region,p.record({boxShadow:p.property(css,'box-shadow'),textShadow:p.property(css,'text-shadow'),filter:p.property(css,'filter'),backdropFilter:p.property(css,'backdrop-filter'),outlineStyle:p.property(css,'outline-style'),outlineWidth:p.property(css,'outline-width'),outlineOffset:p.property(css,'outline-offset')}),unscaledOutlineContext(e,(node,key)=>p.property(p.computed(node),key),node=>p.parent(node))))fail()
        if(intersects(bounds,region))fail()
      }
      const children=p.children(e)
      for(let i=0;i<p.nodeCount(children);i++)if(p.nodeType(p.nodeAt(children,i)!)===1)walk(p.nodeAt(children,i) as Element)
    }
    walk(modal)
    // Native hit testing checks rounded clips and occlusion at every CSS pixel.
    for(let y=region.y;y<region.y+region.height;y++)for(let x=region.x;x<region.x+region.width;x++) {
      const node=p.elementAt(document,x+.5,y+.5)
      if(!node||!inside(node,root))fail()
    }
    return background!
  }
  try {const background=check();return p.record({root,background,check})}catch{return null}
}
