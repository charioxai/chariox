// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

const waiting=new WeakMap<HTMLCanvasElement,object>()
/** The canvas is shown, but the page copy still lies over it. */
export const uncoveringVideo=(canvas: HTMLCanvasElement)=>canvas.hidden===false&&waiting.has(canvas)

/** Row 1448: a canvas that was hidden comes back with the picture it held before; what its worker drew meanwhile reaches the
 * screen a frame later. So the page copy, which lies over it, goes only once the canvas has had two frames. `after` runs then. */
export function uncoverVideo(canvas: HTMLCanvasElement, container: HTMLElement, after?: () => void): void {
 const view=canvas.ownerDocument?.defaultView,wasHidden=canvas.hidden!==false
 const uncover=()=>{if(container.style)container.style.opacity='0'}
 canvas.hidden=false;container.inert=true
 if(!wasHidden){if(!waiting.has(canvas))uncover();after?.();return}
 if(!view?.requestAnimationFrame||canvas.ownerDocument.hidden){waiting.delete(canvas);uncover();after?.();return}
 const mine={};waiting.set(canvas,mine)
 view.requestAnimationFrame(()=>view.requestAnimationFrame(()=>{
  // Hidden again, or hidden and shown again meanwhile: this turn no longer decides about the page copy.
  if(waiting.get(canvas)===mine){waiting.delete(canvas);if(canvas.hidden===false)uncover()}
  after?.()
 }))
}
