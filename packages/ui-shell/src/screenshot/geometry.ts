// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type Rect = {x: number; y: number; width: number; height: number}
const validRect = (rect: Rect): boolean =>
  Number.isFinite(rect.x) && Number.isFinite(rect.y)
  && Number.isFinite(rect.width) && Number.isFinite(rect.height)
  && rect.width > 0 && rect.height > 0
export function intersection(a: Rect, b: Rect): Rect | null {
  if (!validRect(a) || !validRect(b)) return null
  const x = Math.max(a.x, b.x), y = Math.max(a.y, b.y)
  const width = Math.min(a.x + a.width, b.x + b.width) - x
  const height = Math.min(a.y + a.height, b.y + b.height) - y
  return width > 0 && height > 0 ? {x, y, width, height} : null
}
export function selection(a: {x: number; y: number}, b: {x: number; y: number}, viewport: Rect): Rect | null {
  if (![a.x, a.y, b.x, b.y].every(Number.isFinite)) return null
  return intersection({x: Math.floor(Math.min(a.x,b.x)), y: Math.floor(Math.min(a.y,b.y)), width: Math.ceil(Math.abs(a.x-b.x)), height: Math.ceil(Math.abs(a.y-b.y))}, viewport)
}

/** Check every output CSS pixel: corner sampling can miss an opaque popup.
 * Row runs keep the clipping path small; pathological fragmentation fails closed. */
export function visiblePixelRects(region: Rect, visible: (x: number,y: number)=>boolean): Rect[] {
  if (!validRect(region)) return []
  const left=Math.floor(region.x),top=Math.floor(region.y)
  const right=Math.ceil(region.x+region.width),bottom=Math.ceil(region.y+region.height)
  if((right-left)*(bottom-top)>16*1024*1024)throw new Error("Visibility capture exceeds limit")
  const clips: Rect[]=[]
  let previous=new Map<string,Rect>()
  for(let y=top;y<bottom;y++) {
    const row=new Map<string,Rect>(),y0=Math.max(y,region.y),y1=Math.min(y+1,region.y+region.height)
    let start: number|null=null
    const finish=(end: number)=>{
      if(start===null)return
      const x0=Math.max(start,region.x),x1=Math.min(end,region.x+region.width),key=x0+":"+x1
      const prior=previous.get(key)
      if(prior && prior.y+prior.height===y0){prior.height=y1-prior.y;row.set(key,prior)}
      else {const rect={x:x0,y:y0,width:x1-x0,height:y1-y0};clips.push(rect);row.set(key,rect)}
      start=null
      if(clips.length>100000)throw new Error("Capture visibility is too fragmented")
    }
    for(let x=left;x<right;x++) {
      const x0=Math.max(x,region.x),x1=Math.min(x+1,region.x+region.width)
      if(visible((x0+x1)/2,(y0+y1)/2)){if(start===null)start=x}
      else finish(x)
    }
    finish(right);previous=row
  }
  return clips
}
