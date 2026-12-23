// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {assertCompositedSurface} from './dom-paint-policy.js'
import type {Rect} from './geometry.js'

// this proves only the source's own rectangular hit area.
// The caller must still audit ALL foreground paint and pointer targets. A few
// hit-test samples alone cannot prove coverage (a one-pixel popup can hide).
export function rectangularCoverage(element:Element,region:Rect):boolean {
  if(element.localName!=='div'||element.getRootNode()!==document
    ||document.querySelector('dialog:modal'))return false
  try {assertCompositedSurface(element)} catch {return false}
  for(let node:Element|null=element;node;node=node.parentElement) {
    if(!(node instanceof HTMLElement)||node.getClientRects().length!==1||node.getAnimations().length)return false
    const style=getComputedStyle(node)
    if(style.contentVisibility!=='visible'||style.visibility!=='visible'||style.display==='contents'
      ||!['auto','1'].includes(style.columnCount)||style.columnWidth!=='auto')return false
    const overflow=[style.overflowX,style.overflowY]
    if(overflow.some(value=>!['visible','hidden','clip','scroll','auto'].includes(value)))return false
    if(node!==element&&overflow.every(value=>value==='visible')
      &&!/(?:^|\s)(?:paint|strict|content)(?:\s|$)/.test(style.contain))continue
    // Use an inscribed rectangle, including scrollbars and rounded clipping.
    // Integer client dimensions can round outwards: two CSS pixels of inset
    // make that uncertainty conservative. Unknown/percentage radii fall back.
    let radius=0
    for(const value of [style.borderTopLeftRadius,style.borderTopRightRadius,style.borderBottomLeftRadius,style.borderBottomRightRadius]) {
      for(const part of value.split(/\s+/)) {
        if(!/^\d+(?:\.\d+)?px$/.test(part))return false
        radius=Math.max(radius,Number.parseFloat(part))
      }
    }
    const box=node.getBoundingClientRect(),inset=radius+2
    const left=box.x+node.clientLeft+inset,top=box.y+node.clientTop+inset
    if(region.x<left||region.y<top||region.x+region.width>left+node.clientWidth-2*inset
      ||region.y+region.height>top+node.clientHeight-2*inset)return false
  }
  return true
}
