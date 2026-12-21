// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
import type { RoomBrowserBinding, RoomBrowserRegion } from "./room-display-types.js"
import type { RoomEnvironmentSnapshot } from "./room-environment-requests.js"

/** Native content bounds are desktop physical pixels; the crop remains document CSS pixels. */
export type RoomBrowserPresentation = {
  readonly environment_id:string
  readonly runtime_generation:number
  readonly viewport_revision:number
  readonly document_revision:number
  readonly browser_generation:number
  readonly document_id:string
  readonly content_rect:{readonly x:number;readonly y:number;readonly width:number;readonly height:number}
  readonly css_width:number
  readonly css_height:number
}
export class RoomBrowserPresentationChanged extends Error {
  constructor(readonly current:{environment:RoomEnvironmentSnapshot;presentation:RoomBrowserPresentation}){super("The Room browser moved; wait for its presented frame before typing")}
}
export function sameRoomBrowserPresentation(a:RoomBrowserPresentation,b:RoomBrowserPresentation):boolean {
  return a.environment_id===b.environment_id&&a.runtime_generation===b.runtime_generation&&a.viewport_revision===b.viewport_revision
    &&a.document_revision===b.document_revision&&a.browser_generation===b.browser_generation&&a.document_id===b.document_id
    &&a.css_width===b.css_width&&a.css_height===b.css_height&&a.content_rect.x===b.content_rect.x&&a.content_rect.y===b.content_rect.y
    &&a.content_rect.width===b.content_rect.width&&a.content_rect.height===b.content_rect.height
}
const object=(value:unknown):Record<string,unknown>=>{if(!value||typeof value!=="object"||Array.isArray(value))throw Error("The Room returned no browser display binding");return value as Record<string,unknown>}
const nonNegativeSafeInt=(n:unknown):boolean=>Number.isSafeInteger(n)&&Number(n)>=0
const positiveSafeInt=(n:unknown):boolean=>Number.isSafeInteger(n)&&Number(n)>0
const finiteNumber=(n:unknown):n is number=>typeof n==="number"&&Number.isFinite(n)

export function readRoomBrowserPresentation(response:unknown,binding:RoomBrowserBinding,region:RoomBrowserRegion,environment:RoomEnvironmentSnapshot):RoomBrowserPresentation {
  const accessibility=object(object(response).RoomEnvironmentTabAccessibility).accessibility
  const outer=object(accessibility),value=object(outer.display_binding),rect=object(value.content_rect)
  let tab:RoomEnvironmentSnapshot["tabs"][number]|undefined
  for(let i=0;i<environment.tabs.length;i++){
    const candidate=environment.tabs[i]!
    if(candidate.tab_id===region.tab_id){tab=candidate;break}
  }
  if(outer.session_id!==binding.session_id||outer.tab_id!==region.tab_id||environment.session_id!==binding.session_id||environment.environment_id!==binding.environment_id
    ||value.environment_id!==binding.environment_id||value.runtime_generation!==environment.runtime_generation||value.viewport_revision!==environment.viewport.revision
    ||!tab||value.document_revision!==tab.document_revision||outer.document_revision!==tab.document_revision||value.browser_generation!==region.generation||value.document_id!==region.document_id
    ||value.css_width!==region.viewport_width||value.css_height!==region.viewport_height)throw Error("The Room browser display binding changed")
  if(!nonNegativeSafeInt(value.runtime_generation)||!nonNegativeSafeInt(value.viewport_revision)||!nonNegativeSafeInt(value.document_revision)
    ||!positiveSafeInt(value.browser_generation)||!positiveSafeInt(value.css_width)||!positiveSafeInt(value.css_height)
    ||!finiteNumber(rect.x)||!finiteNumber(rect.y)||!finiteNumber(rect.width)||!finiteNumber(rect.height)||rect.x<0||rect.y<0||rect.width<=0||rect.height<=0
    ||rect.x+rect.width>environment.viewport.desktop_pixel_width||rect.y+rect.height>environment.viewport.desktop_pixel_height)throw Error("The Room browser content bounds are invalid")
  return value as unknown as RoomBrowserPresentation
}

/** Pointer input starts in document CSS; only the fresh admitted measurement maps it onto the Room desktop. */
export function roomBrowserAction(input:import("@chariox/kernel-client/kernel-browser").KernelBrowserInput,presentation:RoomBrowserPresentation,environment:RoomEnvironmentSnapshot):import("./room-environment-requests.js").RoomEnvironmentHumanAction {
  if(input.kind==="text")return{kind:"keyboard_text",text:input.text}
  if(input.kind==="key"){
    const modifiers=input.modifiers??0
    let prefix=""
    if(modifiers&2)prefix+="ctrl+"
    if(modifiers&4)prefix+="super+"
    if(modifiers&1)prefix+="alt+"
    if(modifiers&8)prefix+="shift+"
    const key=prefix+(input.key==="Shift+Tab"?"shift+Tab":input.key)
    return{kind:"keyboard_key",key,repeat:1}
  }
  if(input.kind!=="click")throw Error("This Room browser input needs a supported Room action")
  if(!Number.isFinite(input.x)||!Number.isFinite(input.y)||input.x<0||input.y<0||input.x>=presentation.css_width||input.y>=presentation.css_height)throw Error("The pointer is outside this Room page")
  const r=presentation.content_rect,v=environment.viewport
  const x=Math.floor((r.x+input.x*r.width/presentation.css_width)*v.css_width/v.desktop_pixel_width)
  const y=Math.floor((r.y+input.y*r.height/presentation.css_height)*v.css_height/v.desktop_pixel_height)
  return{kind:"pointer_click",x,y,button:input.button??"left",click_count:1}
}
