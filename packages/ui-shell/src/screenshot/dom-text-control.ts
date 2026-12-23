// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from './dom-primitives.js'
import {DomCaptureChanged,exactCaptureError} from './dom-geometry-guard.js'
const p=domPrimitives!
const oneLine=(e:Element)=>p.tag(e)==='INPUT'
export const controlValue=(e:Element):string=>oneLine(e)?p.inputValue(e):p.textareaValue(e)
// SVG foreignObject reparses controls with zero scroll. Keep the native text
// layout in an expanded control, then clip and displace it in a fixed viewport.
// The viewport sits at the origin of the copy's client area: the border and a
// start-side scrollbar gutter (RTL) are already skipped by the containing block.
export function textControlContent(source:Element,copy:Element,css:string,value:string,placeholder:string,id:string,fail:()=>never) {
  const style=p.computed(source),width=p.clientWidth(source),height=p.clientHeight(source)
  const contentWidth=p.scrollWidth(source),contentHeight=p.scrollHeight(source)
  const left=p.scrollLeft(source),top=p.scrollTop(source)
  // The viewport is explicitly left-to-right (`all` does not reset direction). Native RTL
  // scrollLeft is 0 at the right end and negative towards the left, so the expanded copy
  // starts displaced by the width difference.
  const offsetLeft=p.property(style,'direction')==='rtl'?width-contentWidth-left:-left
  const viewport=p.create(document,'div'),text=p.clone(source,false) as Element
  const attributes=p.attributes(text)
  for(let i=p.attributeCount(attributes)-1;i>=0;i--) {
    const name=p.attributeName(p.attributeAt(attributes,i)) as string
    if(name!=='wrap'&&name!=='placeholder'&&name!=='dir'&&name!=='lang')p.remove(text,name)
  }
  p.set(viewport,'style',`all:initial;direction:ltr;position:absolute;left:0;top:0;width:${width}px;height:${height}px;overflow:hidden;`)
  p.set(text,'style',css+`position:relative!important;display:block!important;box-sizing:border-box!important;field-sizing:fixed!important;left:${offsetLeft}px!important;top:${-top}px!important;right:auto!important;bottom:auto!important;width:${contentWidth}px!important;height:${contentHeight}px!important;min-width:0!important;max-width:none!important;min-height:0!important;max-height:none!important;margin:0!important;border:0!important;border-radius:0!important;outline:none!important;box-shadow:none!important;background:transparent!important;opacity:1!important;filter:none!important;backdrop-filter:none!important;mix-blend-mode:normal!important;clip-path:none!important;mask:none!important;translate:none!important;rotate:none!important;scale:none!important;overflow:hidden!important;scrollbar-gutter:auto!important;resize:none!important;transform:none!important;`)
  if(oneLine(source)){p.set(text,'type','text');p.set(text,'value',value)}else p.text(text,value)
  p.set(text,'data-chariox-capture-control',id)
  p.set(copy,'style',css+(p.property(style,'position')==='static'?'position:relative!important;':'')+'field-sizing:fixed!important;')
  p.append(viewport,text);p.append(copy,viewport)
  return p.record({placeholderRule:`[data-chariox-capture-control="${id}"]::placeholder{${placeholder}}`,verify:()=>{
    // Anonymous native text has no Range API. Validate its actual laid-out
    // extents and the viewport, as well as the value and offset snapshot.
    if(controlValue(source)!==value||controlValue(text)!==value
      ||p.scrollLeft(source)!==left||p.scrollTop(source)!==top
      ||p.clientWidth(source)!==width||p.clientHeight(source)!==height
      ||p.scrollWidth(source)!==contentWidth||p.scrollHeight(source)!==contentHeight)throw new DomCaptureChanged(exactCaptureError)
  },measure:()=>{
    // The visible area must start where the source's does: border plus gutter.
    // offsetLeft/Top are measured from the padding edge, so they include a gutter.
    const copyStyle=p.computed(copy)
    if(p.offsetLeft(viewport)+p.parse(p.property(copyStyle,'border-left-width'))!==p.clientLeft(source)||p.offsetTop(viewport)+p.parse(p.property(copyStyle,'border-top-width'))!==p.clientTop(source)
      ||p.clientWidth(viewport)!==width||p.clientHeight(viewport)!==height
      ||p.scrollWidth(text)!==contentWidth||p.scrollHeight(text)!==contentHeight)fail()
  }})
}
