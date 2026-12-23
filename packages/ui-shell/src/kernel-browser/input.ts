// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { roomDisplayGeometry } from "../react/terminal/room-display-geometry.js"
export type BrowserViewport = {width:number;height:number}
export const browserMirrorViewport: BrowserViewport = {width:1280,height:800}
export function browserInputPoint(bounds: DOMRect, clientX: number, clientY: number, viewport: BrowserViewport = browserMirrorViewport): {x:number;y:number}|null {
  const geometry=roomDisplayGeometry(bounds,viewport,viewport)
  if (!geometry) return null
  const x=Math.floor((clientX-bounds.x-geometry.left)*viewport.width/geometry.width),y=Math.floor((clientY-bounds.y-geometry.top)*viewport.height/geometry.height)
  return x>=0&&x<viewport.width&&y>=0&&y<viewport.height ? {x,y} : null
}
export function browserKeyInput(key: string, modifiers = 0) {
  // protocol498: Chromium modifier bits, never arbitrary chords.
  if (!Number.isInteger(modifiers) || modifiers < 0 || modifiers > 15) return null
  if (modifiers && (["Tab","Enter","Space","Escape","Backspace","Delete","ArrowLeft","ArrowRight","ArrowUp","ArrowDown","Home","End","PageUp","PageDown"].includes(key) || /^[^\p{C}]$/u.test(key))) return {kind:"key" as const,key,modifiers}
  if (["Tab","Shift+Tab","Enter","Space","Escape","Backspace","Delete","ArrowLeft","ArrowRight","ArrowUp","ArrowDown","Home","End","PageUp","PageDown"].includes(key)) return {kind:"key" as const,key}
  if (/^[^\p{C}]$/u.test(key)) return {kind:"text" as const,text:key}
  return null
}
