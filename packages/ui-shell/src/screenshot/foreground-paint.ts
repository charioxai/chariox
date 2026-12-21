// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {intersection,type Rect} from './geometry.js'
const parse=parseFloat,finite=Number.isFinite,max=Math.max
export type ForegroundPaint={boxShadow:string;textShadow:string;filter:string;backdropFilter:string;outlineStyle:string;outlineWidth:string;outlineOffset:string}
/** Unknown effects may reach outside their box; CSS outlines have a finite extent. */
export function foregroundPaintOverlaps(bounds:Rect,region:Rect,paint:ForegroundPaint,unscaled=false):boolean {
  if(paint.boxShadow!=='none'||paint.textShadow!=='none'||paint.filter!=='none'||paint.backdropFilter!=='none')return true
  if(paint.outlineStyle==='none')return false
  if(!unscaled||paint.outlineStyle==='auto')return true
  const width=parse(paint.outlineWidth),offset=parse(paint.outlineOffset)
  if(!finite(width)||!finite(offset)||width<0)return true
  const extent=max(0,width+offset)
  return intersection(region,{x:bounds.x-extent,y:bounds.y-extent,width:bounds.width+2*extent,height:bounds.height+2*extent})!==null
}

/** Outline CSS pixels match the host viewport only under an unscaled ancestry. */
export function unscaledOutlineContext(element:Element,read:(element:Element,key:string)=>string,parent:(element:Element)=>Element|null):boolean {
  for(let e:Element|null=element;e;e=parent(e)) {
    for(const key of ['transform','scale','rotate','translate','perspective','offset-path','filter','backdrop-filter'])if(read(e,key)!=='none')return false
    if(read(e,'zoom')!=='1')return false
  }
  return true
}
