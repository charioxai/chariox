// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// prove ordinary host paint is below an opaque surface.
// Only positive, explicit surface stacking levels qualify (a query container is a context too). Equal/unknown
// levels and top-layer paint still require the checked DOM capture path.
function index(element:Element,style:CSSStyleDeclaration,pseudo=false):number|null {
  const parent=pseudo?element:element.parentElement,layout=parent?getComputedStyle(parent).display:""
  if(style.position==="static"&&!layout.includes("flex")&&!layout.includes("grid")||style.zIndex==="auto")return 0
  const value=Number(style.zIndex)
  return Number.isSafeInteger(value)?value:null
}
// A query container applies layout containment: a stacking context at level 0 unless it has an explicit one.
const queryContainer=(style:CSSStyleDeclaration)=>!!style.containerType&&style.containerType!=="normal"
export function neutralContext(style:CSSStyleDeclaration):boolean {
  return style.opacity==="1"&&style.mixBlendMode==="normal"&&(style.isolation==="auto"||style.isolation==="isolate")
    &&[style.transform,style.translate,style.rotate,style.scale,style.perspective,style.filter,style.backdropFilter,style.clipPath,style.maskImage].every(value=>value==="none")
    &&style.contain==="none"&&style.contentVisibility==="visible"
    &&style.animationName==="none"&&style.willChange==="auto"
}
export function paintsBelowSurface(element:Element,surface:Element,pseudo?:string):boolean {
  const path:Element[]=[]
  for(let e:Element|null=surface;e;e=e.parentElement)path.unshift(e)
  let shared:Element=document.documentElement
  let front:number|undefined,frontElement:Element|undefined
  for(const e of path) {
    if(e.matches("dialog:modal,:popover-open,:fullscreen"))return false
    const style=getComputedStyle(e),value=index(e,style)
    if(value===null||!neutralContext(style)||style.display==="contents"||e.namespaceURI!=="http://www.w3.org/1999/xhtml")return false
    // Isolation changes stacking order without changing the pixels themselves.
    const context=style.zIndex!=="auto"||style.position==="fixed"||style.position==="sticky"||style.isolation==="isolate"||queryContainer(style)||e===document.documentElement
    if(context) {
      if(e.contains(element))shared=e
      else {if(value<=0)return false;front=value;frontElement=e;break}
    }
  }
  if(front===undefined)return false
  // Extra contexts can trap descendants lower, never lift them above the
  // largest explicit index on this branch. Do not assume an animated or
  // transformed ancestor traps a high-index child: check every descendant.
  for(let e:Element|null=element;e;e=e.parentElement) {
    if(e.matches("dialog:modal,:popover-open,:fullscreen"))return false
    if(e===shared)break
    const value=index(e,getComputedStyle(e))
    // Equal explicit levels paint in tree order: an earlier context root sits below the surface's.
    if(value===null||value>front||value===front&&!(frontElement!.compareDocumentPosition(e)&Node.DOCUMENT_POSITION_PRECEDING))return false
  }
  if(pseudo) {
    const value=index(element,getComputedStyle(element,pseudo),true)
    if(value===null||value>=front)return false
  }
  return true
}
