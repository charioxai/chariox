// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { UserAppKernelClient } from "../user-app-views/contract.js"
import { intersection, type Rect } from "./geometry.js"
export type KernelSurface =
  | {kind: "room"; session_id: string; runtime_generation: number; viewport_revision: number}
  | {kind: "kernel_browser"; tab_id: string; generation: number}
  | {kind: "user_app_view"; view_id: string; generation: number}
export type CaptureSurface = {bounds: Rect; frameWidth: number; frameHeight: number; client?: UserAppKernelClient} & (
  | {source: KernelSurface; capture?: never}
  | {source: {kind: "native_app"; view_id: string}; capture(): Promise<Blob>})
type Registration={read:()=>CaptureSurface|null;pause?:()=>Promise<()=>void>}
const surfaces = new Map<Element, Registration>()
export function isScreenshotSurface(element:Element):boolean {return surfaces.get(element)?.read() != null}
export function registerScreenshotSurface(element: Element, read: () => CaptureSurface | null, pause?:()=>Promise<()=>void>): () => void {
  const registration={read,pause}
  surfaces.set(element,registration)
  return () => { if (surfaces.get(element) === registration) surfaces.delete(element) }
}
export function visibleScreenshotSurfaces(): {element: Element; surface: CaptureSurface}[] {
  const result: {element: Element; surface: CaptureSurface}[] = []
  for (const [element,{read}] of surfaces) {
    if (!element.isConnected) continue
    const style = getComputedStyle(element)
    if (style.visibility === "hidden" || style.visibility === "collapse" || style.display === "none") continue
    const surface = read()
    if (surface) result.push({element,surface})
  }
  return result
}

/** Settle host-owned presentation only; native capture/protection stays kernel-owned. */
export async function pauseScreenshotSurfaces(region:Rect):Promise<()=>void> {
  const releases:(()=>void)[]=[]
  const release=()=>{for(const resume of releases.splice(0).reverse()){try{resume()}catch{ /* continue resuming remaining surfaces */ }}}
  try {
    for(const {element,surface} of visibleScreenshotSurfaces()) {
      if(intersection(region,surface.bounds)) {
        const pause=surfaces.get(element)?.pause
        if(pause)releases.push(await pause())
      }
    }
    return release
  }catch(error){release();throw error}
}
