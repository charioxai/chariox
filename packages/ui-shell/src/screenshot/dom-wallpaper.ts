// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The SVG image cannot fetch the desktop wallpaper, so its file is inlined before paint.
import {shownLandscapes,type ShownLandscape} from '../landscape.js'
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
// The wallpaper and its frosted copy stay the same between captures until another one is shown.
let encoded:Array<{url:string,image:string}>=[]
async function wallpaperImage({url,file,type}:ShownLandscape):Promise<string> {
  const p=domPrimitives!
  for(let i=0;i<encoded.length;i++)if(encoded[i]!.url===url)return encoded[i]!.image
  const bytes=await(file?p.blobBytes(file,maxWallpaperBytes):p.fetchBytes(url,maxWallpaperBytes))
  if(!bytes)throw new p.Error('Wallpaper cannot be read or exceeds its limit')
  return `url("data:${type};base64,${bytes.base64}")`
}
export async function prepareWallpaper():Promise<Wallpaper> {
  const p=domPrimitives!,shown=shownLandscapes(),images:Array<{url:string,image:string}>=[]
  let style=''
  for(let i=0;i<shown.length;i++) {
    const image=await wallpaperImage(shown[i]!)
    images[i]=p.record({url:shown[i]!.url,image})
    style+=`svg{${property}-${i}:${image}}`
  }
  encoded=images
  const each=(css:string,by:(i:number)=>string)=>{
    for(let i=0;i<images.length;i++)css=replaceAll(css,`url("${images[i]!.url}")`,by(i))
    return css
  }
  return p.record({style,embed:(css:string)=>each(css,i=>`var(${property}-${i})`),without:(css:string)=>each(css,()=>emptyLayer)})
}
