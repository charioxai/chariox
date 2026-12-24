// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {exactCaptureError} from "./dom-geometry-guard.js"
import { domPrimitives } from "./dom-primitives.js"
import {excludeCaptureNode} from './capture-exclusions.js'
import type {EmbeddedFont} from './dom-font-faces.js'
export type PositionCopy = {copy: Element, parent: Element | null, relative: boolean, left: number, top: number, shiftX: number, shiftY: number}
// The hidden document every layer is laid out in. A web font loads asynchronously in each document, so the page's
// faces go into this document's font set (not a stylesheet) and are awaited before any synchronous measurement.
export type MeasurementFrame = {document: Document, expectedFaces: number, release: () => void}
export async function openMeasurementFrame(width: number, height: number, fonts: EmbeddedFont[]): Promise<MeasurementFrame> {
  const p=domPrimitives!
  const frame=p.create(document,"iframe")
  excludeCaptureNode(frame)
  p.set(frame,"data-screenshot-overlay","")
  p.set(frame,"sandbox","allow-same-origin")
  p.set(frame,"style",`position:fixed!important;left:0!important;top:0!important;width:${width}px!important;height:${height}px!important;border:0!important;visibility:hidden!important;pointer-events:none!important;display:block!important;`)
  const owner=p.root(document)
  p.append(owner,frame)
  const release=()=>p.removeChild(owner,frame)
  try {
    const target=p.frameDocument(frame) as Document | null
    if(!target)throw new p.Error("Native capture layout document unavailable")
    p.documentOpen(target);p.documentWrite(target,"<!doctype html><html><head></head><body></body></html>");p.documentClose(target)
    // The constructor comes from the frame's own window in this synchronous run, before any App code can reach it.
    const Face=(p.frameWindow(frame) as unknown as {FontFace: typeof FontFace}).FontFace
    const faces: FontFace[] = []
    for(const font of fonts) {
      const face=new Face(font.family,`url(${font.dataUrl})`,p.record({style:font.style,weight:font.weight,stretch:font.stretch,unicodeRange:font.unicodeRange}))
      p.fontAdd(p.fonts(target),face);faces[faces.length]=face
    }
    if(faces.length)await p.pinPromise(p.promiseAll(faces.map(face=>p.pinPromise(p.fontLoad(face)))))
    return p.record({document:target,expectedFaces:fonts.length,release})
  } catch(error) {release();throw error}
}

// Freeze browser-resolved sticky and absolute displacement without changing its parent's
// layout items or introducing a transform/fixed containing block. Measurements
// are synchronous, on a scriptless document; no App callback can run here.
export function freezePositions(frame: MeasurementFrame, root: Element, copies: Record<number, PositionCopy>, count: number, measure: () => void = () => {}, style: {element:Element,text:string}|null=null): void {
  const p=domPrimitives!
  const target=frame.document
  // Only the page's own loaded faces, in the document's font set, may influence this layout.
  const checkFonts=()=>{
    let faces=0,loaded=0
    p.fontEach(p.fonts(target),(face: FontFace)=>{faces++;if(p.fontStatus(face)==="loaded")loaded++})
    if(faces!==frame.expectedFaces || loaded!==faces)throw new p.Error(exactCaptureError)
  }
  p.replace(target,root,p.root(target))
  // Only the serialized inline styles may influence this layout. Same-realm
  // load hooks must not inject sheets that will be absent from the SVG.
  const checkSheets=()=>{
    const sheets=p.sheets(target)
    if(p.adoptedSheets(target).length || p.sheetCount(sheets)!==(style?1:0)
      || style&&(p.sheetOwner(p.sheetAt(sheets,0)!)!==style.element || p.textValue(style.element)!==style.text))throw new p.Error(exactCaptureError)
  }
  checkSheets()
  const offsetWithin=(element: Element, scope: Element | null) => {
    let x=p.offsetLeft(element),y=p.offsetTop(element)
    for(let parent=p.offsetParent(element) as HTMLElement | null;parent && parent!==scope;parent=p.offsetParent(parent)) {
      x+=p.offsetLeft(parent)+p.clientLeft(parent);y+=p.offsetTop(parent)+p.clientTop(parent)
    }
    return p.record({x,y})
  }
  // Relative scroll displacement can introduce an absolute containing block.
  // Compare in the original scope and compensate without moving the node.
  // Parents precede descendants, including nested sticky/absolute boxes.
  for(let i=0;i<count;i++) {
    const item=copies[i]!
    const actual=offsetWithin(item.copy,item.parent)
    const x=(item.relative ? item.shiftX : p.offsetLeft(item.copy))+item.left-actual.x
    const y=(item.relative ? item.shiftY : p.offsetTop(item.copy))+item.top-actual.y
    p.set(item.copy,"style",p.get(item.copy,"style")+`left:${x}px!important;top:${y}px!important;right:auto!important;bottom:auto!important;`+(item.relative ? "" : "margin:0!important;"))
  }
  checkSheets();checkFonts();measure();checkSheets();checkFonts()
}
