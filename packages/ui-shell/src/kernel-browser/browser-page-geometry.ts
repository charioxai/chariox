// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { supportsBrowserLiveResize } from "./mirror-policy.js"
import { roomDisplayGeometry, type RoomDisplaySize } from "../react/terminal/room-display-geometry.js"

// protocol 629 is the allocated live-resize contract. Until a
// kernel supports it, retain the fitted page so controls cannot be cropped out.
/** `layout` is the size the page was laid out at. A native page raster omits Chrome's scrollbars, so it is the
 * top-left part of that layout: it sits at the layout's origin, where the mirror and Chrome's window display show the
 * same content, never centred on its own narrower size (that shifted the page at each handover). */
const positiveFinite = (value: number | undefined): value is number => typeof value === "number" && Number.isFinite(value) && value > 0

export function browserPageGeometry(protocol:number|undefined,panel:RoomDisplaySize,page:RoomDisplaySize,anchor:"center"|"top",layout:RoomDisplaySize=page) {
  const fitted=roomDisplayGeometry(panel,page,page,anchor)
  if(!fitted||!supportsBrowserLiveResize(protocol))return fitted
  const layoutWidth = positiveFinite(layout.width) ? layout.width : page.width
  const layoutHeight = positiveFinite(layout.height) ? layout.height : page.height
  // Whole CSS pixels: the page is even-sized, the panel need not be, and a half-pixel offset moves every edge one device pixel.
  return {left:Math.max(0,Math.floor((panel.width-layoutWidth)/2)),top:anchor==="top"?0:Math.max(0,Math.floor((panel.height-layoutHeight)/2)),width:page.width,height:page.height}
}

// Mirror iframes keep their source layout before the live-resize contract.
// Fitting the wrapper without this projection crops controls out of reach.
export function browserMirrorProjection(protocol:number|undefined,page:RoomDisplaySize,rendered:RoomDisplaySize){
  const legacy=!supportsBrowserLiveResize(protocol)
  const scale = legacy && positiveFinite(page.width) && positiveFinite(rendered.width) ? rendered.width / page.width : null
  return {width:legacy?page.width:rendered.width,height:legacy?page.height:rendered.height,transform:scale!==null?`scale(${scale})`:"none"}
}

/** `fitWidth` is the width the picture should have now: the window box's width plus Chrome's window frame. While a live resize is
 * still re-binding Chrome's window, the picture on screen is of the old width: it is stretched to `fitWidth` (BUX-3) so the header
 * follows the pane at once, and it is exactly its own size again when the new window's first frame arrives. */
export function browserCanvasProjection(unscaled:boolean,viewport:RoomDisplaySize|null,fitWidth?:number){
  if(!unscaled)return {width:"100%",height:"100%"}
  if(!viewport||!positiveFinite(viewport.width)||!positiveFinite(viewport.height))return null
  return {width:`${positiveFinite(fitWidth)?fitWidth:viewport.width}px`,height:`${viewport.height}px`}
}
