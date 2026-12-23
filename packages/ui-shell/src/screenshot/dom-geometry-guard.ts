// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {Rect} from "./geometry.js"
export const exactCaptureError = "Couldn't capture this area exactly — try scrolling it into view"
export class DomCaptureChanged extends Error {}
const abs=Math.abs,finite=Number.isFinite
const create=Object.create
export function clippedGeometry(box:Rect,clip:Rect):Rect {
  const clamp=(value:number,start:number,end:number)=>value<start?start:value>end?end:value
  const right=clip.x+(clip.width>0?clip.width:0),bottom=clip.y+(clip.height>0?clip.height:0)
  const x=clamp(box.x,clip.x,right),y=clamp(box.y,clip.y,bottom)
  const endX=clamp(box.x+box.width,clip.x,right),endY=clamp(box.y+box.height,clip.y,bottom)
  const result=create(null) as Rect
  result.x=x;result.y=y;result.width=endX>x?endX-x:0;result.height=endY>y?endY-y:0
  return result
}
export function intersects(a: Rect, b: Rect): boolean {
  return a.width>0 && a.height>0 && b.width>0 && b.height>0 && a.x<b.x+b.width && b.x<a.x+a.width && a.y<b.y+b.height && b.y<a.y+a.height
}
// Check both directions: offscreen live text must not enter the cloned region.
// Compare complete runs, including line wrapping, rather than just their union.
export function sameGeometry(live: readonly Rect[], clone: readonly Rect[], region: Rect): boolean {
  let relevant=false
  for(let side=0;side<2;side++) {
    const boxes=side===0 ? live : clone
    for(let i=0;i<boxes.length;i++) {
      const r=boxes[i]!
      if(!finite(r.x)||!finite(r.y)||!finite(r.width)||!finite(r.height))return false
      if(intersects(r,region))relevant=true
    }
  }
  if(!relevant)return true
  if(live.length!==clone.length)return false
  for(let i=0;i<live.length;i++) {
    const a=live[i]!,b=clone[i]!
    if(abs(a.x-b.x)>.5||abs(a.y-b.y)>.5||abs(a.width-b.width)>.5||abs(a.height-b.height)>.5||abs(a.x+a.width-b.x-b.width)>.5||abs(a.y+a.height-b.y-b.height)>.5)return false
  }
  return true
}
