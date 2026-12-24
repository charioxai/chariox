// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// inline the product's own mask assets before SVG-image paint.
import {providerMarkAssetUrlList} from '../ui/provider-mark-assets.js'
import {domPrimitives} from './dom-primitives.js'
import {intersects} from './dom-geometry-guard.js'
import type {Rect} from './geometry.js'
const sources=providerMarkAssetUrlList()
function sourceUrl(value:string):string|null {
  for(let i=0;i<sources.length;i++)if(value===`url("${sources[i]}")`)return sources[i]!
  return null
}
const maskCache=new Map<string,string>()
const maxCachedMasks=64

async function rasterizeMask(url:string,width:number,height:number,scale:number):Promise<string|null> {
  const p=domPrimitives!
  const image=new p.Image();p.imageSrc(image,url);await p.pinPromise(p.decode(image))
  const w=p.imageWidth(image),h=p.imageHeight(image)
  if(!w||!h)throw new p.Error('Mask image unavailable')
  const ratio=(width/w>height/h?width/w:height/h)*scale
  const pixelW=p.ceil(w*ratio),pixelH=p.ceil(h*ratio)
  const key=`${url}|${pixelW}x${pixelH}`
  const cached=maskCache.get(key)
  if(cached)return cached
  const canvas=p.create(document,'canvas')
  p.canvasWidth(canvas,pixelW);p.canvasHeight(canvas,pixelH)
  if(p.pixelWidth(canvas)*p.pixelHeight(canvas)>16*1024*1024)throw new p.Error('Mask image exceeds limit')
  p.drawSized(p.context(canvas,'2d'),image,0,0,p.pixelWidth(canvas),p.pixelHeight(canvas))
  const pixels=p.toDataURL(canvas,'image/png');p.canvasWidth(canvas,0);p.canvasHeight(canvas,0)
  if(maskCache.size>=maxCachedMasks){
    const oldest=maskCache.keys().next().value
    if(oldest!==undefined)maskCache.delete(oldest)
  }
  maskCache.set(key,pixels)
  return pixels
}

export async function prepareProviderMasks(root:Element,region:Rect,scale:number) {
  const p=domPrimitives!,masks=new p.WeakMap<Element,{value:string;pixels:string|null}>(),elements=p.queryElements(root,'.provider-mark-image')
  const work: Promise<void>[]=[]
  for(let i=0;i<p.nodeCount(elements);i++) {
    const element=p.nodeAt(elements,i) as Element,box=p.bounds(element)
    if(!p.visible(element)||!intersects(box,region))continue
    const value=p.property(p.computed(element),'mask-image'),url=sourceUrl(value)
    if(!url)continue
    work.push((async()=>{
      let pixels:string|null=null
      try { pixels=await rasterizeMask(url,box.width,box.height,scale) }
      catch { /* An unavailable asset becomes a labelled omission. */ }
      p.mapSet(masks,element,p.record({value,pixels}))
    })())
  }
  if(work.length)await p.pinPromise(p.promiseAll(work))
  return (element:Element):string|null|undefined=>{
    const mask=p.mapGet(masks,element)
    return mask&&p.property(p.computed(element),'mask-image')===mask.value?mask.pixels:undefined
  }
}
