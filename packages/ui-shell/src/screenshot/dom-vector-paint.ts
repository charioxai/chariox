// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from './dom-primitives.js'
import {exactCaptureError} from './dom-geometry-guard.js'

const tags=new Set(['svg','g','path','line','polyline','polygon','circle','ellipse','rect'])
const attributes=new Set(['xmlns','width','height','viewBox','preserveAspectRatio','x','y','x1','x2','y1','y2','cx','cy','r','rx','ry','d','points','transform','fill','fill-rule','fill-opacity','stroke','stroke-width','stroke-linecap','stroke-linejoin','stroke-miterlimit','stroke-dasharray','stroke-dashoffset','stroke-opacity','vector-effect','class','style','role','focusable','aria-hidden','aria-label'])
const has=Function.prototype.call.bind(Set.prototype.has) as (set:Set<string>,value:string)=>boolean
const test=Function.prototype.call.bind(RegExp.prototype.test,/url\s*\(|[<>]/i) as (value:string)=>boolean
export function vectorPaintElement(namespace:string,tag:string):boolean {
  return namespace==='http://www.w3.org/2000/svg' && has(tags,tag)
}
// Static, self-contained icon geometry only. No scripts, animation, references,
// external images, foreignObject, filters or resources are serialized.
export function vectorPaintAttributes(element:Element):string {
  const p=domPrimitives!,list=p.attributes(element)
  let text=''
  for(let i=0;i<p.attributeCount(list);i++) {
    const attribute=p.attributeAt(list,i),key=p.attributeName(attribute),value=p.get(element,key)!
    if(!has(attributes,key)||key!=='style'&&test(value))throw new p.Error(exactCaptureError)
    // Computed style is checked and copied by the paint policy, never raw CSS.
    if(key!=='style')text+=key.length+':'+key+value.length+':'+value
  }
  return text
}
