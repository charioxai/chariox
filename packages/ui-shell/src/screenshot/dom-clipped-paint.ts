// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from './dom-primitives.js'
import {isCaptureNode} from './capture-exclusions.js'
import {hasObservedShadow} from './paint-observation.js'
import {intersects} from './dom-geometry-guard.js'
import {vectorPaintElement} from './dom-vector-paint.js'
import type {Rect} from './geometry.js'

const neutral:Record<string,string>=Object.assign(Object.create(null),{filter:'none','backdrop-filter':'none','mix-blend-mode':'normal',transform:'none',translate:'none',rotate:'none',scale:'none',perspective:'none','clip-path':'none','-webkit-box-reflect':'none',zoom:'1'})
const paintContainment=Function.prototype.call.bind(RegExp.prototype.test,/(^|\s)(paint|strict|content)(\s|$)/) as (value:string)=>boolean
const nativeTextType=Function.prototype.call.bind(RegExp.prototype.test,/^(text|search|email|url|tel|password|number|hidden)$/) as (value:string)=>boolean
const htmlElements:Record<string,boolean>=Object.create(null)
for(const tag of 'MAIN DIV SPAN P PRE SECTION ARTICLE HEADER FOOTER NAV ASIDE H1 H2 H3 H4 H5 H6 A B I EM STRONG SMALL S U DEL INS SUB SUP CODE KBD SAMP VAR BR WBR HR BLOCKQUOTE FIGURE FIGCAPTION UL OL LI DL DT DD TABLE CAPTION COLGROUP COL THEAD TBODY TFOOT TR TD TH FORM BUTTON LABEL DETAILS SUMMARY INPUT TEXTAREA IMG CANVAS'.split(' '))htmlElements[tag]=true
const inside=(node:Element|null,root:Element)=>{for(let e=node;e;e=domPrimitives!.parent(e))if(e===root)return true;return false}
// An off-region overflow/paint-containment clip can hold native or animated paint.
// Omit it only when every descendant stays in that clip. Bounds alone cannot
// prove this: fixed/escaping absolute content and outer effects must refuse.
export function clippedPaintOutside(root:Element,region:Rect,knownStyle:(key:string,value:string)=>boolean):boolean {
  const p=domPrimitives!,css=p.computed(root),b=p.bounds(root)
  const namespace=p.namespace(root),tag=p.tag(root)
  const html=namespace==='http://www.w3.org/1999/xhtml',svg=namespace==='http://www.w3.org/2000/svg'&&tag==='svg'
  if((!html&&!svg)||tag==='HTML'||tag==='BODY'||!p.visible(root)||intersects(b,region))return false
  const x=p.property(css,'overflow-x'),y=p.property(css,'overflow-y')
  // A textarea's anonymous text, scrollbars and resizer stay inside its box.
  // Active fields still refuse below; resize/layout changes are rechecked.
  const textarea=p.tag(root)==='TEXTAREA'&&x!=='visible'&&y!=='visible'
  // A closed native select paints inside its own box. Its picker is a top layer
  // when :open; custom base-select controls do not have this native boundary.
  const select=p.tag(root)==='SELECT'&&p.property(css,'appearance')==='auto'&&!p.matches(root,':open')
  // Paint containment also bounds scrollbars; outer root effects still refuse.
  const contained=paintContainment(p.property(css,'contain'))
  // SVG serializes its initial zero-offset clip margin as content-box.
  const margin=p.property(css,'overflow-clip-margin'),zeroMargin=margin==='0px'||svg&&margin==='content-box'
  if(!textarea&&!select&&!contained&&((x!=='hidden'&&x!=='clip')||(y!=='hidden'&&y!=='clip')||!zeroMargin))return false
  if(p.property(css,'box-shadow')!=='none'||p.property(css,'outline-style')!=='none'||p.property(css,'border-image-source')!=='none')return false
  if(select&&p.property(css,'text-shadow')!=='none')return false
  // Ancestor effects can carry pixels beyond the measured clipping box.
  for(let e:Element|null=root;e;e=p.parent(e)) {
    const style=p.computed(e)
    for(const key in neutral)if(p.property(style,key)!==neutral[key])return false
  }
  const walk=(e:Element):boolean=>{
    if(isCaptureNode(e))return true
    const style=p.computed(e)
    if(p.property(style,'display')==='none')return true
    if(p.shadow(e)||hasObservedShadow(e)||p.has(e,'is')||p.matches(e,':popover-open,:fullscreen,dialog:modal'))return false
    for(let i=0;i<p.styleCount(style);i++){const key=p.styleAt(style,i);if(!knownStyle(key,p.property(style,key)))return false}
    const tag=p.tag(e),html=p.namespace(e)==='http://www.w3.org/1999/xhtml'
    if(select&&e!==root&&(!html||tag!=='OPTION'&&tag!=='OPTGROUP'))return false
    if(html&&!htmlElements[tag]&&!(select&&(tag==='SELECT'||tag==='OPTION'||tag==='OPTGROUP'))||!html&&!vectorPaintElement(p.namespace(e),tag))return false
    // External documents and native picker windows have no observable clip.
    if(tag==='DETAILS'&&p.has(e,'open'))return false
    if(tag==='IFRAME'||tag==='OBJECT'||tag==='EMBED'||tag==='SELECT'&&(!select||e!==root)||tag==='VIDEO')return false
    if((tag==='INPUT'||tag==='TEXTAREA')&&p.active(document)===e)return false
    if(tag==='INPUT') {
      const type=p.lower(p.get(e,'type')??'text')
      if(p.has(e,'list')||!nativeTextType(type))return false
    }
    const position=p.property(style,'position')
    if(position==='fixed')return false
    if(e!==root&&position==='absolute'&&(!html||!inside(p.offsetParent(e),root)))return false
    for(let i=0;i<2;i++) {
      const pseudo=p.computed(e,i===0?'::before':'::after'),content=p.property(pseudo,'content')
      if(content&&content!=='none'&&content!=='normal') {
        for(let j=0;j<p.styleCount(pseudo);j++){const key=p.styleAt(pseudo,j);if(!knownStyle(key,p.property(pseudo,key)))return false}
        const position=p.property(pseudo,'position')
        if(position==='fixed'||position==='absolute'&&p.property(css,'position')==='static')return false
      }
    }
    const children=p.children(e)
    for(let i=0;i<p.nodeCount(children);i++)if(p.nodeType(p.nodeAt(children,i)!)===1&&!walk(p.nodeAt(children,i) as Element))return false
    return true
  }
  return walk(root)
}
