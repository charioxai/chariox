// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type {MirrorNode} from './browser-mirror-types.js'

// The native host uses a physical-DPR1 font grid. Normalize the iframe's
// effective font scale while keeping the canonical visual and flow extent.
export function mirrorViewportStyle(density:number,width=1280,height=800):string {
 if(!Number.isFinite(density)||density<.5||density>4)throw Error('unsupported viewer density')
 return `zoom:${1/density};transform:scale(${density});transform-origin:top left;margin-right:${width*(density-1)}px;margin-bottom:${height*(density-1)}px`
}
export function mirrorScrollbarSize(root:MirrorNode|undefined,width:number):number|null {
 if(root?.kind!=='element'||root.tag!=='html'||!root.box||root.box.x!==0||root.style?.width!=='auto')return null
 if(parseFloat(root.style?.['margin-left']??'0')!==0||parseFloat(root.style?.['margin-right']??'0')!==0)return null
 const gutter=width-root.box.width
 return Number.isFinite(gutter)&&gutter>=0&&gutter<=32?gutter:null
}
// A used baseline is native geometry, not a portable CSS super/sub keyword.
// Adjust only an untransformed, static inline run whose dimensions and
// horizontal position already match. This never relaxes drift/input admission.
export function mirrorInlineBaselineOffset(record:MirrorNode,records:ReadonlyMap<string,MirrorNode>,current:{x:number;y:number;width:number;height:number},style:{display:string;position:string;transform:string},fragments:ReadonlyArray<{x:number;y:number;width:number;height:number}>):number|null {
 const tag=record.tag,va=record.style?.['vertical-align']
 if(record.kind!=='element'||!record.box||!(tag==='sup'||tag==='sub'||va==='super'||va==='sub')||!fragments.length||fragments.length>64||style.display!=='inline'||style.position!=='static'||style.transform!=='none')return null
 for(let node:MirrorNode|undefined=record;node;node=records.get(node.parent??'')){
  const zoom=node.style?.zoom
  if(node.kind==='mask'||(node.style?.transform&&node.style.transform!=='none')||(zoom&&zoom!=='1'&&zoom!=='normal'))return null
 }
 // Bidi isolates split a single line into adjacent boxes. Genuine wrapping
 // remains inadmissible; every fragment must share the same used baseline.
 for(let i=0;i<fragments.length;i++){
  const rect=fragments[i]!
  if(!Number.isFinite(rect.x)||!Number.isFinite(rect.y)||!Number.isFinite(rect.width)||!Number.isFinite(rect.height)||rect.width<0||Math.abs(rect.y-current.y)>.015625||Math.abs(rect.height-current.height)>.015625||rect.x<current.x-.015625||rect.x+rect.width>current.x+current.width+.015625)return null
 }
 const box=record.box,dy=box.y-current.y
 if(!Number.isFinite(current.x)||!Number.isFinite(current.y)||!Number.isFinite(current.width)||!Number.isFinite(current.height)||!Number.isFinite(dy)||Math.abs(box.x-current.x)>.5||Math.abs(box.width-current.width)>.5||Math.abs(box.height-current.height)>.5||Math.abs(dy)>3)return null
 return dy
}
