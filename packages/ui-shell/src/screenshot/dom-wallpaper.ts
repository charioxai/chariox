// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The SVG image cannot fetch the desktop wallpaper, so its decoded pixels are inlined before paint.
import {shownLandscape} from '../landscape.js'
import {domPrimitives} from './dom-primitives.js'
// Paints nothing, but keeps the layer's place: position, size and repeat lists pair with it by order.
const emptyLayer='linear-gradient(rgba(0, 0, 0, 0), rgba(0, 0, 0, 0))'
function replaceAll(text:string,part:string,by:string):string {
  let result=''
  for(let i=0;i<text.length;) {
    let j=0
    while(j<part.length&&text[i+j]===part[j])j++
    if(j===part.length){result+=by;i+=j}else result+=text[i++]
  }
  return result
}
export type Wallpaper={embed(css:string):string;without(css:string):string}
export async function prepareWallpaper():Promise<Wallpaper> {
  const p=domPrimitives!,url=shownLandscape()
  if(!url)return p.record({embed:(css:string)=>css,without:(css:string)=>css})
  const image=new p.Image();p.imageSrc(image,url);await p.pinPromise(p.decode(image))
  const canvas=p.create(document,'canvas'),width=p.imageWidth(image),height=p.imageHeight(image)
  if(width*height>16*1024*1024)throw new p.Error('Wallpaper exceeds limit')
  p.canvasWidth(canvas,width);p.canvasHeight(canvas,height);p.draw(p.context(canvas,'2d'),image,0,0)
  const live=`url("${url}")`,pixels=`url("${p.toDataURL(canvas,'image/png')}")`
  p.canvasWidth(canvas,0);p.canvasHeight(canvas,0)
  return p.record({embed:(css:string)=>replaceAll(css,live,pixels),without:(css:string)=>replaceAll(css,live,emptyLayer)})
}
