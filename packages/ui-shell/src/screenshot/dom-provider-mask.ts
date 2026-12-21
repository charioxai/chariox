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
export async function prepareProviderMasks(root:Element,region:Rect,scale:number) {
  const p=domPrimitives!,masks=new p.WeakMap<Element,{value:string;pixels:string|null}>(),elements=p.queryElements(root,'.provider-mark-image')
  for(let i=0;i<p.nodeCount(elements);i++) {
    const element=p.nodeAt(elements,i) as Element,box=p.bounds(element)
    if(!p.visible(element)||!intersects(box,region))continue
    const value=p.property(p.computed(element),'mask-image'),url=sourceUrl(value)
    if(!url)continue
    let pixels:string|null=null
    try {
      const image=new p.Image();p.imageSrc(image,url);await p.pinPromise(p.decode(image))
      const w=p.imageWidth(image),h=p.imageHeight(image)
      if(!w||!h)throw new p.Error('Mask image unavailable')
      const canvas=p.create(document,'canvas')
      const ratio=(box.width/w>box.height/h?box.width/w:box.height/h)*scale
      p.canvasWidth(canvas,p.ceil(w*ratio));p.canvasHeight(canvas,p.ceil(h*ratio))
      if(p.pixelWidth(canvas)*p.pixelHeight(canvas)>16*1024*1024)throw new p.Error('Mask image exceeds limit')
      p.drawSized(p.context(canvas,'2d'),image,0,0,p.pixelWidth(canvas),p.pixelHeight(canvas))
      pixels=p.toDataURL(canvas,'image/png');p.canvasWidth(canvas,0);p.canvasHeight(canvas,0)
    } catch { /* An unavailable asset becomes a labelled omission. */ }
    p.mapSet(masks,element,p.record({value,pixels}))
  }
  return (element:Element):string|null|undefined=>{
    const mask=p.mapGet(masks,element)
    return mask&&p.property(p.computed(element),'mask-image')===mask.value?mask.pixels:undefined
  }
}
