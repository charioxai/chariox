// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { roomDisplayGeometry } from "../react/terminal/room-display-geometry.js"
export type BrowserViewport = {width:number;height:number}
export const browserMirrorViewport: BrowserViewport = {width:1280,height:800}
export function browserInputPoint(bounds: DOMRect, clientX: number, clientY: number, viewport: BrowserViewport = browserMirrorViewport, rotation: 0 | 90 = 0): {x:number;y:number}|null {
  const effectiveBounds = rotation === 90
    ? { x: 0, y: 0, width: bounds.height, height: bounds.width }
    : bounds
  const localX = rotation === 90 ? clientY - bounds.y : clientX - bounds.x
  const localY = rotation === 90 ? bounds.x + bounds.width - clientX : clientY - bounds.y
  const geometry=roomDisplayGeometry(effectiveBounds,viewport,viewport)
  if (!geometry) return null
  const x=Math.floor((localX-geometry.left)*viewport.width/geometry.width),y=Math.floor((localY-geometry.top)*viewport.height/geometry.height)
  return x>=0&&x<viewport.width&&y>=0&&y<viewport.height ? {x,y} : null
}
/** A letter as the key press it is: a page that listens for keys (a shortcut, a game, a player) sees no inserted text. What
 * no single key makes on every layout stays text. */
export function browserLetterKey(key: string): {kind:"key";key:string} | null {
  return key === " " ? {kind:"key",key:"Space"} : /^[\x21-\x7e]$/.test(key) ? {kind:"key",key} : null
}
export function browserKeyInput(key: string, modifiers = 0) {
  // protocol498: Chromium modifier bits, never arbitrary chords.
  if (!Number.isInteger(modifiers) || modifiers < 0 || modifiers > 15) return null
  if (modifiers && (["Tab","Enter","Space","Escape","Backspace","Delete","ArrowLeft","ArrowRight","ArrowUp","ArrowDown","Home","End","PageUp","PageDown"].includes(key) || /^[^\p{C}]$/u.test(key))) return {kind:"key" as const,key,modifiers}
  if (["Tab","Shift+Tab","Enter","Space","Escape","Backspace","Delete","ArrowLeft","ArrowRight","ArrowUp","ArrowDown","Home","End","PageUp","PageDown"].includes(key)) return {kind:"key" as const,key}
  if (/^[^\p{C}]$/u.test(key)) return {kind:"text" as const,text:key}
  return null
}
