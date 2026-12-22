// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from './dom-primitives.js'
import {excludeCaptureNode,isCaptureNode} from './capture-exclusions.js'
import {assertPaintObservation,hasObservedShadow} from './paint-observation.js'
import {DomCaptureChanged,exactCaptureError} from './dom-geometry-guard.js'
import {clippedPaintOutside} from './dom-clipped-paint.js'
import type {Rect} from './geometry.js'
import {vectorPaintElement,vectorPaintAttributes} from './dom-vector-paint.js'
import {pseudoContentText} from './dom-pseudo-content.js'
import {documentFonts} from './dom-font-capture.js'
import {controlValue} from './dom-text-control.js'
import type {EmbeddableFont} from './dom-font-faces.js'
import type {Wallpaper} from './dom-wallpaper.js'
const p=domPrimitives
const normalBlend=Function.prototype.call.bind(RegExp.prototype.test,/^normal(?:, normal)*$/) as (value:string)=>boolean
const opacityValue=Function.prototype.call.bind(RegExp.prototype.test,/^(?:0(?:\.\d+)?|1(?:\.0+)?)$/) as (value:string)=>boolean
const blur=Function.prototype.call.bind(RegExp.prototype.test,/^blur\([\d.]+px\)$/) as (value:string)=>boolean
const pathGeometry=Function.prototype.call.bind(RegExp.prototype.test,/^path\("[MmZzLlHhVvCcSsQqTtAa0-9eE.,+ \-]*"\)$/) as (value:string)=>boolean
const contains=Function.prototype.call.bind(String.prototype.includes) as (s:string,part:string)=>boolean
const names=(text:string)=>{const result=Object.create(null) as Record<string,boolean>;for(const name of text.split(' '))result[name]=true;return result}
// Native paint inventory / sole allowlist (deny every unlisted feature):
// - HTML boxes/text/details: copied resolved styles plus live box/Range verification.
// - IMG and 2D CANVAS: saved native pixel reads, embedded bytes, byte rechecks.
//   Unreadable IMG/canvas and embedded media become labelled omissions. Native
//   text field values/placeholders are serialized; Vault targets remain opaque.
// - Static SVG icon geometry: saved attributes and computed styles; resources,
//   foreignObject, use, filters, text and SMIL refuse.
// - CSS colour, borders, gradients, shadows, layout and transforms: explicitly
//   copied below; neutral-only effects must equal a scriptless initial document.
//   URL/image-set/paint/content resources, border-image, unknown masks, list images,
//   filter/backdrop-filter/clip URLs, blending and animation refuse. Static
//   opacity, blur and backdrop blur use the browser's serialized paint. Product
//   provider masks and the desktop wallpaper embed native pixels from the same asset.
// - Pseudo paint: empty before/after boxes become styled spans; the solid,
//   full-viewport single modal backdrop is drawn.
//   Ordinary list markers retain their resolved styles in an owned sheet.
//   Painted scrollbars, unhandled controls/resizers, selections, highlights,
//   unloaded fonts/palettes, view transitions, popover/fullscreen top
//   layers and unlisted stylesheet rules refuse.
// - Protected nodes are intentional opaque redactions; registered host surfaces
//   get pixels exclusively from their private provider, under a neutral context.
// Unknown elements, namespaces, pseudos, properties and image/effect functions
// fail closed, including on newer browser versions.
const boxes=names('HTML BODY MAIN DIV SPAN P PRE SECTION ARTICLE HEADER FOOTER NAV ASIDE H1 H2 H3 H4 H5 H6 A B I EM STRONG SMALL S U DEL INS SUB SUP CODE KBD SAMP VAR BR WBR HR BLOCKQUOTE FIGURE FIGCAPTION TIME UL OL LI DL DT DD TABLE CAPTION COLGROUP COL THEAD TBODY TFOOT TR TD TH FORM BUTTON LABEL DIALOG')
const copied=names('corner-bottom-left-shape corner-bottom-right-shape corner-end-end-shape corner-end-start-shape corner-start-end-shape corner-start-start-shape corner-top-left-shape corner-top-right-shape transition-delay transition-duration transition-property transition-timing-function align-content align-items align-self alignment-baseline appearance aspect-ratio backface-visibility background-attachment background-clip background-color background-origin background-position background-repeat background-size baseline-shift baseline-source block-size border-block-end-color border-block-end-style border-block-end-width border-block-start-color border-block-start-style border-block-start-width border-bottom-color border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width border-collapse border-end-end-radius border-end-start-radius border-inline-end-color border-inline-end-style border-inline-end-width border-inline-start-color border-inline-start-style border-inline-start-width border-left-color border-left-style border-left-width border-right-color border-right-style border-right-width border-start-end-radius border-start-start-radius border-top-color border-top-left-radius border-top-right-radius border-top-style border-top-width bottom box-decoration-break box-shadow box-sizing break-after break-before break-inside caption-side clear clip color column-count column-fill column-gap column-rule-color column-rule-style column-rule-width column-span column-width cursor contain contain-intrinsic-block-size contain-intrinsic-height contain-intrinsic-inline-size contain-intrinsic-size contain-intrinsic-width container-name container-type content-visibility cx cy d direction display dominant-baseline empty-cells fill fill-opacity fill-rule flex-basis flex-direction flex-grow flex-shrink flex-wrap float forced-color-adjust grid-auto-columns grid-auto-flow grid-auto-rows grid-column-end grid-column-start grid-row-end grid-row-start grid-template-areas grid-template-columns grid-template-rows height hyphenate-character hyphenate-limit-chars hyphens inline-size inset-block-start inset-block-end inset-inline-start inset-inline-end isolation justify-content justify-items justify-self left letter-spacing line-break line-height list-style-position list-style-type margin-block-end margin-block-start margin-bottom margin-inline-end margin-inline-start margin-left margin-right margin-top max-block-size max-height max-inline-size max-width min-block-size min-height min-inline-size min-width object-fit object-position order orphans outline-color outline-offset outline-style outline-width overflow-anchor overflow-block overflow-clip-margin overflow-inline overflow-wrap overflow-x overflow-y overscroll-behavior-block overscroll-behavior-inline overscroll-behavior-x overscroll-behavior-y padding-block-end padding-block-start padding-bottom padding-inline-end padding-inline-start padding-left padding-right padding-top paint-order perspective perspective-origin pointer-events position print-color-adjust r resize right rotate row-gap ruby-align ruby-overhang ruby-position rx ry scale shape-rendering stroke stroke-dasharray stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity stroke-width tab-size table-layout text-align text-align-last text-anchor text-combine-upright text-decoration text-decoration-color text-decoration-inset text-decoration-line text-decoration-skip-ink text-decoration-style text-decoration-thickness text-emphasis-color text-emphasis-position text-emphasis-style text-indent text-justify text-orientation text-overflow text-rendering text-shadow text-size-adjust text-transform text-underline-offset text-underline-position text-wrap-mode text-wrap-style top touch-action transform transform-box transform-origin transform-style translate unicode-bidi user-select vector-effect vertical-align visibility white-space-collapse widows width will-change word-break word-spacing writing-mode x y z-index zoom -webkit-border-horizontal-spacing -webkit-border-vertical-spacing -webkit-box-align -webkit-box-decoration-break -webkit-box-direction -webkit-box-flex -webkit-box-ordinal-group -webkit-box-orient -webkit-box-pack -webkit-font-smoothing -webkit-line-break -webkit-line-clamp -webkit-locale -webkit-rtl-ordering -webkit-ruby-position -webkit-text-combine -webkit-text-decorations-in-effect -webkit-text-fill-color -webkit-text-orientation -webkit-text-stroke-color -webkit-text-stroke-width -webkit-writing-mode font-family font-feature-settings font-kerning font-language-override font-optical-sizing font-palette font-size font-size-adjust font-stretch font-style font-synthesis-small-caps font-synthesis-style font-synthesis-weight font-variant font-variant-alternates font-variant-caps font-variant-east-asian font-variant-emoji font-variant-ligatures font-variant-numeric font-variant-position font-variation-settings font-weight')
// Explicitly admitted only at their browser-initial, nonpainting values.
const neutral=names('-electron-corner-smoothing accent-color anchor-name anchor-scope animation-composition animation-delay animation-direction animation-duration animation-fill-mode animation-iteration-count animation-play-state animation-range-end animation-range-start animation-timeline animation-timing-function animation-trigger app-region border-image-outset border-image-repeat border-image-slice border-image-source border-image-width border-shape buffered-rendering caret-animation caret-color caret-shape clip-path clip-rule color-interpolation color-interpolation-filters color-rendering color-scheme column-height column-rule-break column-rule-inset-cap-end column-rule-inset-cap-start column-rule-inset-junction-end column-rule-inset-junction-start column-rule-visibility-items column-wrap counter-increment counter-reset counter-set cursor dynamic-range-limit field-sizing frame-sizing margin-trim text-decoration-skip-spaces flex-line-count flood-color flood-opacity image-orientation image-rendering initial-letter inset-block-end inset-block-start inset-inline-end inset-inline-start interactivity interest-delay-end interest-delay-start interpolate-size lighting-color list-style-image marker-end marker-mid marker-start mask-clip mask-composite mask-image mask-mode mask-origin mask-position mask-repeat mask-size mask-type math-depth math-shift math-style object-view-box offset-anchor offset-distance offset-path offset-position offset-rotate overlay position-anchor position-area position-try-fallbacks position-try-order position-visibility quotes reading-flow reading-order row-rule-break row-rule-color row-rule-inset-cap-end row-rule-inset-cap-start row-rule-inset-junction-end row-rule-inset-junction-start row-rule-style row-rule-visibility-items row-rule-width rule-overlap scroll-axis-lock scroll-behavior scroll-initial-target scroll-margin-block-end scroll-margin-block-start scroll-margin-bottom scroll-margin-inline-end scroll-margin-inline-start scroll-margin-left scroll-margin-right scroll-margin-top scroll-marker-group scroll-padding-block-end scroll-padding-block-start scroll-padding-bottom scroll-padding-inline-end scroll-padding-inline-start scroll-padding-left scroll-padding-right scroll-padding-top scroll-snap-align scroll-snap-stop scroll-snap-type scroll-target-group scroll-timeline-axis scroll-timeline-name scrollbar-color scrollbar-gutter shape-image-threshold shape-margin shape-outside speak stop-color stop-opacity text-autospace text-box-edge text-box-trim text-fit text-spacing-trim timeline-scope timeline-trigger-activation-range-end timeline-trigger-activation-range-start timeline-trigger-active-range-end timeline-trigger-active-range-start timeline-trigger-name timeline-trigger-source transition-behavior transition-delay transition-duration transition-property transition-timing-function trigger-scope view-timeline-axis view-timeline-inset view-timeline-name view-transition-class view-transition-group view-transition-name view-transition-scope window-drag -webkit-border-image -webkit-box-reflect -webkit-mask-box-image -webkit-mask-box-image-outset -webkit-mask-box-image-repeat -webkit-mask-box-image-slice -webkit-mask-box-image-source -webkit-mask-box-image-width -webkit-mask-position-x -webkit-mask-position-y -webkit-tap-highlight-color -webkit-text-security -webkit-user-modify')
const emptyBackdropText=names('color caret-color line-height user-select -webkit-text-fill-color -webkit-text-stroke-color')
const backdropInsets=names('top right bottom left inset-block-start inset-block-end inset-inline-start inset-inline-end')
const textTypes=names('text search email url tel')
const browserLink:Record<string,boolean>={'rgb(0, 0, 238)':true,'rgb(158, 158, 255)':true} // light and dark colour scheme
// Only a solid dialog backdrop has a pseudo paint implementation. Rules for
// paint already denied by native element/computed-state checks may be present
// without painting (the terminal bundle includes these for other views).
// before/after admit empty boxes only; marker must be absent in computed paint. Native
// placeholder/file-selector-button belong to denied form widgets; selection
// and custom highlights are document-level paint; first-letter/first-line and
// every unlisted pseudo have no trusted renderer.
const pseudoRules=names('backdrop')
const singleColonPseudos=names('before after first-letter first-line')
const checkedPseudos=names('before after marker placeholder file-selector-button selection highlight -webkit-details-marker -webkit-scrollbar -webkit-scrollbar-thumb -webkit-scrollbar-track -webkit-search-cancel-button -webkit-progress-bar -webkit-progress-value')
const inertRules=names('2 5 7 8 10') // charset, font-face (admitted or refused by dom-font-faces), unused keyframes, namespace
const groupingRules=names('4 12 0') // media, supports; resolved styles are copied
export function allowedPaintPseudo(name:string):boolean {return !!pseudoRules[name]}
// A stylesheet rule may name a pseudo only if its paint is admitted or checked at run time.
export function allowedRulePseudo(name:string,double:boolean):boolean {return double?allowedPaintPseudo(name)||!!checkedPseudos[name]:!(singleColonPseudos[name]&&!checkedPseudos[name]||name==='visited')}
import {protectedSelector} from './protection.js'
export {protectedSelector} from './protection.js'
export type PaintKind='box'|'bitmap'|'control'|'redacted'|'surface'|'clipped'|'omitted'
const colours=names('caret-color row-rule-color accent-color') // editable/native widgets are denied separately
const functions=names('rgb rgba hsl hsla hwb lab lch oklab oklch color color-mix light-dark cubic-bezier steps calc min max clamp matrix matrix3d perspective translate translateX translateY translateZ translate3d scale scaleX scaleY scaleZ scale3d rotate rotateX rotateY rotateZ rotate3d skew skewX skewY rect opacity blur linear-gradient repeating-linear-gradient radial-gradient repeating-radial-gradient conic-gradient repeating-conic-gradient fit-content repeat minmax superellipse')
const gradients=names('linear-gradient repeating-linear-gradient radial-gradient repeating-radial-gradient conic-gradient repeating-conic-gradient')
function knownFunctions(value:string):boolean {
  let word='',quote=''
  for(let i=0;i<value.length;i++) {
    const ch=value[i]!
    if(quote){if(ch==='\\')i++;else if(ch===quote)quote='';continue}
    if(ch==='"'||ch==="'"){quote=ch;word='';continue}
    if(ch==='('){if(!functions[word])return false;word=''}
    else if(ch==='-' || ch>='a'&&ch<='z' || ch>='A'&&ch<='Z' || word&&ch>='0'&&ch<='9')word+=ch
    else word=''
  }
  return true
}
export function allowedPaintElement(namespace:string,tag:string): boolean {
  return namespace==='http://www.w3.org/1999/xhtml' && (!!boxes[tag] || tag==='IMG' || tag==='CANVAS' || tag==='TEXTAREA' || tag==='DETAILS' || tag==='SUMMARY') || vectorPaintElement(namespace,tag)
}
// The design system's checkbox mark, the one SVG background the stylesheets use. Other SVG
// data URLs may animate, and a fresh image restarts that animation, so only this exact asset is static.
export const checkmarkBackground="url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'%3E%3Cpath d='M2 5l2.5 2.5L8 3' stroke='%23080908' stroke-width='1.8' fill='none' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E\")"
const checkmarkImage=(value:string)=>{
  if(value.slice(0,checkmarkBackground.length)!==checkmarkBackground)return false
  for(let rest=value.slice(checkmarkBackground.length);rest;rest=rest.slice(6))if(rest.slice(0,6)!==', none')return false
  return true
}
export function allowedPaintProperty(key:string,value:string,initial:Record<string,string>): boolean {
  if(key[0]==='-' && key[1]==='-')return true // variables cannot paint; resolved uses are checked
  if(key==='d')return value==='none'||pathGeometry(value)
  if(key==='background-image'&&checkmarkImage(value))return true
  if(!knownFunctions(value))return false
  // Anonymous controls and scrollbars are denied separately. Resolved box
  // colours are serialized, so the terminal's explicit colour scheme is safe.
  if(key==='color-scheme')return value==='normal'||value==='light'||value==='dark'||value==='light dark'||value==='dark light'||value==='only light'
  if(key==='font-palette')return value==='normal' // author palette rules are absent from SVG
  if(key==='resize')return value==='none' // native resizer is anonymous paint
  if(key==='appearance')return value==='none' // anonymous native widgets are not cloned
  if(key==='counter-increment'||key==='counter-reset'||key==='counter-set')return true
  if(copied[key]||colours[key])return true
  if(key==='background-image') {
    if(value==='none')return true
    let name='';for(let i=0;i<value.length&&value[i]!=='(';i++)name+=value[i]
    return !!gradients[name]
  }
  if(key==='filter')return value==='none' || value==='opacity(1)' || blur(value)
  if(key==='backdrop-filter')return value==='none' || blur(value)
  if(key==='opacity')return opacityValue(value)
  if(key==='mix-blend-mode')return value==='normal'
  if(key==='background-blend-mode')return normalBlend(value)
  if(key==='transition-behavior')return normalBlend(value)
  if(key==='content')return value==='none' || value==='normal'
  if(key==='animation-name')return value==='none'
  if(key==='scrollbar-color'||key==='scrollbar-gutter'||key==='-webkit-user-drag')return true
  if(key==='scrollbar-width')return value==='auto' || value==='none' || value==='thin'
  if(key==='view-transition-name')return value==='none' || value==='root'
  if(key==='overlay')return value==='none' || value==='auto'
  if(key==='interactivity')return value==='auto' || value==='inert' // hit testing only; a folded transcript section is inert
  if(key==='interpolate-size')return value==='numeric-only' || value==='allow-keywords' // only shapes transitions to intrinsic sizes; the shell sets it on every descendant, pseudo boxes included
  return !!neutral[key] && initial[key]!==undefined && value===initial[key]
}
// Native operations are private even while App prototypes are replaced.
export function createPaintPolicy(surface:(e:Element)=>boolean=()=>false,root:Element=p!.root(document),region?:Rect,maskPaint:(e:Element)=>string|null|undefined=()=>undefined,wallpaper?:Wallpaper) {
  const n=p!,fail=()=>{throw new n.Error(exactCaptureError)}
  const initial=n.createObject(null) as Record<string,string>
  const frame=n.create(document,'iframe');excludeCaptureNode(frame)
  n.set(frame,'sandbox','allow-same-origin');n.set(frame,'style','position:fixed!important;width:var(--px)!important;height:var(--px)!important;border:0!important;visibility:hidden!important;pointer-events:none!important;')
  const owner=n.root(document);n.append(owner,frame)
  try {
    const doc=n.frameDocument(frame);if(!doc)fail()
    n.documentOpen(doc);n.documentWrite(doc,'<!doctype html><html><body><span style="all:initial"></span></body></html>');n.documentClose(doc)
    const span=n.nodeAt(n.children(n.body(doc)),0) as Element
    if(n.get(span,'style')!=='all:initial' || n.sheetCount(n.sheets(doc)) || n.adoptedSheets(doc).length)fail()
    const style=n.computed(span)
    for(let i=0;i<n.styleCount(style);i++){const key=n.styleAt(style,i);initial[key]=n.property(style,key)}
    if(n.get(span,'style')!=='all:initial' || n.sheetCount(n.sheets(doc)) || n.adoptedSheets(doc).length)fail()
  } finally {n.removeChild(owner,frame)}
  const snapshots=new n.WeakMap<Element,{css:string,bitmap:string|null,kind:PaintKind,backdrop:string|null,pseudos:string[],vector:string|null,control:{value:string,placeholder:string}|null}>()
  const paintable=(key:string,value:string)=>allowedPaintProperty(key,key==='background-image'&&wallpaper?wallpaper.without(value):value,initial)
  const styleText=(style:CSSStyleDeclaration)=>{
    let text=''
    for(let i=0;i<n.styleCount(style);i++){const key=n.styleAt(style,i),value=n.property(style,key);text+=key+':'+value+';'}
    return text
  }
  // Clipping permits known native/animated paint outside the selection, never
  // new property names or effect functions with unknown paint semantics.
  const knownClippedStyle=(key:string,value:string)=>{
    if(key[0]==='-'&&key[1]==='-')return true
    if(key==='mask-image')return true // A mask only removes pixels already bounded by the off-region clip.
    if(key==='d')return value==='none'||pathGeometry(value)
    if(!knownFunctions(value))return false
    return !!copied[key]||!!neutral[key]||!!colours[key]||key==='background-image'||key==='filter'||key==='backdrop-filter'||key==='opacity'||key==='mix-blend-mode'||key==='background-blend-mode'||key==='content'||key==='animation-name'||key==='scrollbar-width'||key==='view-transition-name'||key==='overlay'
  }
  const unpainted=(e:Element)=>{
    const css=n.computed(e),display=n.property(css,'display')
    // Closed controls and skipped content can still have computed resource and
    // widget styles. The browser's box visibility decides whether they paint.
    return display==='none'||n.namespace(e)==='http://www.w3.org/1999/xhtml'&&display!=='contents'&&(!n.visible(e,false)||n.property(css,'opacity')==='0')
  }
  // An opacity:0 box paints nothing but keeps its place in flow. The clone keeps an empty hidden box there, so its siblings lay out as they do live.
  const ghost=(e:Element)=>{
    const css=n.computed(e),display=n.property(css,'display'),position=n.property(css,'position')
    return n.namespace(e)==='http://www.w3.org/1999/xhtml'&&display!=='none'&&display!=='contents'&&n.visible(e,false)&&n.property(css,'opacity')==='0'
      &&(position==='static'||position==='relative'||position==='sticky')
  }
  // A design-system checkbox (appearance none) is an ordinary painted box. Native-looking ones stay refused by the appearance rule.
  const toggle=(e:Element)=>n.tag(e)==='INPUT'&&n.namespace(e)==='http://www.w3.org/1999/xhtml'&&!n.has(e,'list')&&n.lower(n.get(e,'type')??'text')==='checkbox'
  // A one-line text field the stylesheet draws. An inset border is the browser's own field, whose native paint is not copied.
  const textInput=(e:Element)=>{
    if(n.tag(e)!=='INPUT'||n.namespace(e)!=='http://www.w3.org/1999/xhtml'||n.has(e,'list')||n.matches(e,':autofill'))return false
    const type=n.lower(n.get(e,'type')??'text')
    if(!textTypes[type]||n.property(n.computed(e),'border-top-style')==='inset')return false
    // The browser shows a filled search field's clear button only under the pointer or with focus.
    return type!=='search'||!n.inputValue(e)||!n.matches(e,':hover,:focus')
  }
  const kind=(e:Element):PaintKind=>{
    if(region&&clippedPaintOutside(e,region,knownClippedStyle)||ghost(e))return 'clipped'
    if(n.matches(e,protectedSelector)) {
      const tag=n.tag(e),field=tag==='INPUT'||tag==='TEXTAREA'
      if(n.namespace(e)!=='http://www.w3.org/1999/xhtml'||!field&&!allowedPaintElement(n.namespace(e),tag)||n.shadow(e)||hasObservedShadow(e)||n.has(e,'is'))fail()
      // A bounding-box mask cannot hide overflowing protected descendants.
      const css=n.computed(e)
      if(!field&&n.nodeCount(n.children(e))&&(n.property(css,'overflow-x')!=='hidden'||n.property(css,'overflow-y')!=='hidden'))fail()
      return 'redacted'
    }
    if(surface(e))return 'surface'
    if(maskPaint(e)===null)return 'omitted'
    const tag=n.tag(e)
    if(tag==='IFRAME'||tag==='VIDEO'||tag==='OBJECT'||tag==='EMBED')return 'omitted'
    // Browsers conceal visited-link paint from computed style reads. No admitted rule names :visited, so only the browser's own link colour is unknown.
    if(tag==='A'&&n.has(e,'href')&&browserLink[n.property(n.computed(e),'color')])fail()
    if(!(allowedPaintElement(n.namespace(e),tag)||toggle(e)||textInput(e))||n.shadow(e)||hasObservedShadow(e)||n.has(e,'is')||n.matches(e,':popover-open'))fail()
    if(n.namespace(e)==='http://www.w3.org/1999/xhtml' && n.editable(e))fail()
    if(tag==='TEXTAREA')return 'control'
    if(textInput(e))return 'control'
    if(tag==='IMG') {
      if(n.has(e,'srcset')||n.closest(e,'picture')||!n.imageComplete(e)||!n.imageWidth(e))fail()
      return 'bitmap'
    }
    if(tag==='CANVAS') {
      // WebGL may discard its drawing buffer after presentation. A pixel read
      // then differs from the compositor; transferred/offscreen contexts also
      // have no synchronous trusted pixel source.
      if(n.property(n.computed(e),'object-fit')!=='fill')fail()
      let context:RenderingContext|null=null
      try {context=n.context(e,'2d')} catch {return 'omitted'}
      if(!context)return 'omitted'
      return 'bitmap'
    }
    return 'box'
  }
  const bitmap=(e:Element,k:PaintKind):string|null=>{
    if(k!=='bitmap')return null
    try {
      if(n.tag(e)==='CANVAS') {
        if(n.pixelWidth(e)*n.pixelHeight(e)>16*1024*1024)fail()
        return n.toDataURL(e,'image/png') as string
      }
      const w=n.imageWidth(e),h=n.imageHeight(e);if(w*h>16*1024*1024)fail()
      const canvas=n.create(document,'canvas');n.canvasWidth(canvas,w);n.canvasHeight(canvas,h)
      n.draw(n.context(canvas,'2d'),e as HTMLImageElement,0,0)
      return n.toDataURL(canvas,'image/png') as string
    } catch {return fail()}
  }
  const assert=(e:Element,k:PaintKind)=>{
    if(k==='clipped'||k==='omitted')return
    const css=n.computed(e)
    // Native protected fields are opaque masks. Only their internal widget
    // appearance/editing state is exempt; outside paint still uses the allowlist.
    const field=k==='control'||k==='redacted'&&(n.tag(e)==='INPUT'||n.tag(e)==='TEXTAREA')
    const mask=k==='box'&&typeof maskPaint(e)==='string'
    for(let i=0;i<n.styleCount(css);i++){const key=n.styleAt(css,i),value=n.property(css,key);if(field&&(key==='appearance'||key==='-webkit-text-security'||key==='-webkit-user-modify'||key==='resize'||key==='field-sizing'))continue;if(mask&&(key==='mask-image'||key==='mask-size'||key==='mask-position'||key==='mask-position-x'||key==='mask-position-y'||key==='mask-repeat'||key==='mask-clip'||key==='mask-origin'||key==='mask-mode'||key==='mask-composite'||key==='-webkit-mask-position-x'||key==='-webkit-mask-position-y'))continue;if(!paintable(key,value))fail()}
    if(n.matches(e,':active'))fail()
    // A scrollbar outside the selected pixels cannot affect the capture.
    // Transparent terminal bars have no paint even while their content scrolls.
    const root=e===n.scrollingElement(document)
    let x=n.property(css,'overflow-x'),y=n.property(css,'overflow-y')
    if(root&&x==='visible'&&y==='visible') {
      const body=n.computed(n.body(document))
      if(n.property(css,'contain')==='none'&&n.property(body,'contain')==='none'
        &&n.property(css,'content-visibility')==='visible'&&n.property(body,'content-visibility')==='visible'&&n.property(body,'display')!=='none') {
        x=n.property(body,'overflow-x');y=n.property(body,'overflow-y')
      }
    }
    if(n.property(css,'scrollbar-width')!=='none' && n.property(css,'scrollbar-color')!=='rgba(0, 0, 0, 0) rgba(0, 0, 0, 0)') {
      const b=n.bounds(e),size=n.property(css,'scrollbar-width')==='thin'?10:20
      // Viewport gutters are measurable. A guessed overlay width rejects the
      // composer even when no scrollbar is painted (or it lies outside it).
      const horizontal=root?n.height(window)-n.clientHeight(e):size,vertical=root?n.width(window)-n.clientWidth(e):size
      if(horizontal>0&&(root && x==='visible' || x==='auto' || x==='scroll') && n.scrollWidth(e)>n.clientWidth(e)
        && (!region || region.y+region.height>b.y+b.height-horizontal && region.y<b.y+b.height && region.x<b.x+b.width && region.x+region.width>b.x))fail()
      if(vertical>0&&(root && y==='visible' || y==='auto' || y==='scroll') && n.scrollHeight(e)>n.clientHeight(e)
        && (!region || region.x+region.width>b.x+b.width-vertical && region.x<b.x+b.width && region.y<b.y+b.height && region.y+region.height>b.y))fail()
    }
    pseudoStyles(e)
  }
  const pseudoStyles=(e:Element)=>{
    const result:string[]=n.setPrototype([],null)
    for(let i=0;i<3;i++) {
      const css=n.computed(e,i===0?'::before':i===1?'::after':'::marker'),content=n.property(css,'content')
      result[i]=''
      if(i===2) {
        const owner=n.computed(e)
        if(n.property(owner,'display')!=='list-item'||n.property(owner,'list-style-type')==='none'||content==='none')continue
        if(content!=='normal')fail()
        for(let j=0;j<n.styleCount(css);j++) {
          const key=n.styleAt(css,j)
          if(!allowedPaintProperty(key,n.property(css,key),initial))fail()
        }
        result[i]=styleText(css)
        continue
      }
      if(!content||content==='none'||content==='normal')continue
      // Literal generated text includes the footer's separator. Counters and
      // resources need a renderer; skipped owners cannot supply visible paint.
      if(pseudoContentText(content)===null||!n.visible(e))fail()
      for(let j=0;j<n.styleCount(css);j++) {
        const key=n.styleAt(css,j),value=n.property(css,key)
        if(key==='content')continue
        if(!paintable(key,value))fail()
      }
      result[i]=styleText(css)
    }
    return result
  }
  const vector=(e:Element)=>vectorPaintElement(n.namespace(e),n.tag(e)) ? vectorPaintAttributes(e) : null
  const backdrop=(e:Element)=>{
    if(!n.matches(e,'dialog:modal'))return null
    const s=n.computed(e,'::backdrop')
    // A solid full-viewport backdrop is reproduced by native canvas fill in
    // the original top-layer order. Effects/layout beyond that are refused.
    for(let i=0;i<n.styleCount(s);i++) {
      const key=n.styleAt(s,i),value=n.property(s,key)
      if(key==='background-color'){if(!allowedPaintProperty(key,value,initial))fail();continue}
      if(emptyBackdropText[key] || copied[key]&&key[0]==='f'&&key[1]==='o'&&key[2]==='n'&&key[3]==='t'&&key[4]==='-' || key[0]==='-'&&key[1]==='-')continue
      if(key==='display'&&value==='block'||key==='overlay'&&value==='auto')continue
      if((key==='width'||key==='inline-size')&&value===n.width(window)+'px'||(key==='height'||key==='block-size')&&value===n.height(window)+'px')continue
      if(key==='transform-origin'||key==='perspective-origin')continue // transform and perspective must remain none
      if(key==='position'&&value==='fixed'||backdropInsets[key]&&value==='0px')continue
      if(value!==initial[key])fail()
    }
    return n.property(s,'background-color') as string
  }
  const auditRules=()=>{
    // A hidden parent may have a visible generated pseudo. Check actual
    // generated paint even when clone() would skip its ordinary element.
    const walk=(e:Element)=>{
      if(isCaptureNode(e)||unpainted(e)||region&&clippedPaintOutside(e,region,knownClippedStyle))return
      pseudoStyles(e)
      const children=n.children(e)
      for(let i=0;i<n.nodeCount(children);i++)if(n.nodeType(n.nodeAt(children,i)!)===1)walk(n.nodeAt(children,i) as Element)
    }
    walk(root)
    const rules=(list:CSSRuleList)=>{
      for(let i=0;i<n.ruleCount(list);i++) {
        const rule=n.ruleAt(list,i)!,type=n.ruleType(rule)
        if(type===1) {
          const selector=n.lower(n.selector(rule))
          // Escaped pseudo identifiers must not bypass the single-colon gate.
          if(contains(selector,'\\'))fail()
          for(let j=0;j<selector.length;j++)if(selector[j]===':') {
            const double=selector[j+1]===':'
            let name='',at=j+(double?2:1)
            while(at<selector.length && (selector[at]==='-' || selector[at]>='a'&&selector[at]<='z'))name+=selector[at++]
            if(!allowedRulePseudo(name,double))fail()
            if(double)j++
          }
          rules(n.nestedRules(rule))
        } else if(type===3) {const sheet=n.importSheet(rule);if(sheet)rules(n.rules(sheet))}
        else if(groupingRules[type] && (type!==0 || n.containerRule(rule)))rules(n.groupRules(rule))
        else if(!inertRules[type]&&!n.inertRule(rule))fail()
      }
    }
    const sheets=n.sheets(document)
    for(let i=0;i<n.sheetCount(sheets);i++)rules(n.rules(n.sheetAt(sheets,i)!))
    const adopted=n.adoptedSheets(document)
    for(let i=0;i<adopted.length;i++)rules(n.rules(adopted[i]!))
  }
  let fonts:EmbeddableFont[]|null=null
  return n.record({
    invisible:unpainted,
    ghost,
    fonts():EmbeddableFont[] {if(!fonts)fail();return fonts!},
    record(e:Element) {
      let k=kind(e),pixels:string|null=null
      try {pixels=bitmap(e,k)} catch {k='omitted'}
      assert(e,k)
      if(!n.mapGet(snapshots,e))n.mapSet(snapshots,e,n.freeze(n.record({css:styleText(n.computed(e)),bitmap:pixels,kind:k,backdrop:backdrop(e),pseudos:k==='clipped'||k==='omitted'?n.setPrototype(['','',''],null):pseudoStyles(e),vector:k==='clipped'||k==='omitted'?null:vector(e),control:k==='control'?n.record({value:controlValue(e),placeholder:styleText(n.computed(e,'::placeholder'))}):null})))
      return k
    },
    control:(e:Element)=>n.mapGet(snapshots,e)!.control,
    omission(e:Element):string {if(maskPaint(e)===null)return 'provider logo';const tag=n.tag(e);return tag==='IFRAME'?'embedded frame':tag==='VIDEO'?'video':tag==='CANVAS'?'canvas':tag==='IMG'?'image':'embedded content'},
    clipped:(e:Element)=>n.mapGet(snapshots,e)?.kind==='clipped',
    embed:(css:string)=>wallpaper?wallpaper.embed(css):css,
    without:(css:string)=>wallpaper?wallpaper.without(css):css,
    pseudo(e:Element,index:number):string {return n.mapGet(snapshots,e)!.pseudos[index]!},
    pseudoText(e:Element,index:number):string {return pseudoContentText(n.property(n.computed(e,index===0?'::before':'::after'),'content'))??''},
    bitmap(e:Element):string {return n.mapGet(snapshots,e)!.bitmap!},
    backdrop(e:Element):string|null {return n.mapGet(snapshots,e)!.backdrop},
    check(e:Element) {
      const item=n.mapGet(snapshots,e);if(!item)fail()
      const k=item.kind==='omitted'?'omitted':kind(e);assert(e,k)
      const skipped=k==='clipped'||k==='omitted',pseudos=skipped?n.setPrototype(['','',''],null):pseudoStyles(e)
      if(k!==item.kind||styleText(n.computed(e))!==item.css||bitmap(e,k)!==item.bitmap||backdrop(e)!==item.backdrop||pseudos[0]!==item.pseudos[0]||pseudos[1]!==item.pseudos[1]||pseudos[2]!==item.pseudos[2]||(skipped?null:vector(e))!==item.vector
        ||item.control&&(controlValue(e)!==item.control.value||styleText(n.computed(e,'::placeholder'))!==item.control.placeholder))throw new DomCaptureChanged(exactCaptureError)
    },
    verifyDocument() {
      assertPaintObservation()
      if(n.compatMode(document)!=='CSS1Compat'||n.highlightCount())fail()
      try {fonts=documentFonts()} catch {fail()}
      if(!fonts)fail()
      if(n.matches(n.root(document),':active-view-transition'))fail()
      const selection=n.selection(document);if(selection&&!n.collapsed(selection))fail()
      const topLayer=n.query(document,'dialog:modal,:popover-open,:fullscreen')
      let modals=0
      for(let i=0;i<n.nodeCount(topLayer);i++) {
        const e=n.nodeAt(topLayer,i) as Element
        if(isCaptureNode(e))continue
        if(n.matches(e,':popover-open,:fullscreen')||!n.matches(e,'dialog:modal')||++modals>1)fail()
        // top-layer paint survives ancestor opacity. Refuse
        // before audit/clone can elide the ancestor and silently omit the modal.
        for(let parent=n.parent(e);parent;parent=n.parent(parent))if(unpainted(parent))fail()
      }
      try {auditRules()} catch {fail()}
    },
  })
}
// Explicit compositor context: the host may crop private provider pixels only
// through neutral ancestors, with an opaque, plain source background. Complex
// transforms, compositing, clipping and resource paint are unsupported here.
const composited=Object.assign(Object.create(null),{'filter':'none','backdrop-filter':'none','opacity':'1','mix-blend-mode':'normal','transform':'none','translate':'none','rotate':'none','scale':'none','perspective':'none','clip-path':'none','mask-image':'none','-webkit-mask-box-image-source':'none','-webkit-box-reflect':'none','zoom':'1','clip':'auto','offset-path':'none'}) as Record<string,string>
export function assertCompositedSurface(element:Element):string {
  const n=p!,fail=()=>{throw new n.Error(exactCaptureError)}
  if(n.matches(n.root(document),':active-view-transition')||n.highlightCount()||n.nodeCount(n.query(document,':fullscreen')))fail()
  for(let next:Element|null=element;next;next=n.parent(next)) {
    const style=n.computed(next)
    for(const key in composited)if(n.property(style,key)!==composited[key])fail()
  }
  const style=n.computed(element)
  if(n.property(style,'pointer-events')!=='auto'||n.property(style,'box-shadow')!=='none')fail()
  if(n.property(style,'background-image')!=='none' || !contains(n.property(style,'background-color'),'rgb('))fail()
  for(const side of ['top','right','bottom','left']) {
    if(n.property(style,'padding-'+side)!=='0px'||n.property(style,'border-'+side+'-width')!=='0px')fail()
  }
  return n.property(style,'background-color')+';'+n.property(style,'border-top-left-radius')+';'+n.property(style,'border-top-right-radius')+';'+n.property(style,'border-bottom-left-radius')+';'+n.property(style,'border-bottom-right-radius')
}
