// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The SVG image cannot fetch the desktop wallpaper, so its file is inlined before paint.
import {shownLandscape,type ShownLandscape} from '../landscape.js'
import {domPrimitives} from './dom-primitives.js'
// Paints nothing, but keeps the layer's place: position, size and repeat lists pair with it by order.
const emptyLayer='linear-gradient(rgba(0, 0, 0, 0), rgba(0, 0, 0, 0))'
function replaceAll(text:string,part:string,by:string):string {
  if(!domPrimitives!.includes(text,part))return text
  let result=''
  for(let i=0;i<text.length;) {
    let j=0
    while(j<part.length&&text[i+j]===part[j])j++
    if(j===part.length){result+=by;i+=j}else result+=text[i++]
  }
  return result
}
/** `style` carries the file once per image; `embed` refers to them from every layer that shows the wallpaper. */
export type Wallpaper={style:string;embed(css:string):string;without(css:string):string}
const property='--chariox-capture-wallpaper'
// Chromium drops a custom property longer than 2 MiB, and base64 makes the file a third longer.
const maxWallpaperBytes=1_500_000
// The wallpaper stays the same between captures until another one is shown.
let encoded:{url:string,image:string}|undefined
async function wallpaperImage({url,file}:ShownLandscape):Promise<string> {
  const p=domPrimitives!
  if(encoded?.url===url)return encoded.image
  const bytes=await(file?p.blobBytes(file,maxWallpaperBytes):p.fetchBytes(url,maxWallpaperBytes))
  if(!bytes)throw new p.Error('Wallpaper cannot be read or exceeds its limit')
  const image=`url("data:image/webp;base64,${bytes.base64}")`
  encoded=p.record({url,image})
  return image
}
export async function prepareWallpaper():Promise<Wallpaper> {
  const p=domPrimitives!,shown=shownLandscape()
  if(!shown)return p.record({style:'',embed:(css:string)=>css,without:(css:string)=>css})
  const live=`url("${shown.url}")`,image=await wallpaperImage(shown)
  return p.record({style:`svg{${property}:${image}}`,embed:(css:string)=>replaceAll(css,live,`var(${property})`),without:(css:string)=>replaceAll(css,live,emptyLayer)})
}
