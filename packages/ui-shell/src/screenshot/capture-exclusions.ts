// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import {domPrimitives} from './dom-primitives.js'
const p=domPrimitives
// Private identities only: signed App attributes cannot grant an exclusion.
const excluded=p ? new p.WeakMap<Node,boolean>() : null
export function excludeCaptureNode(node: Node): void {
  if(excluded)p!.mapSet(excluded,node,true)
}
export function isCaptureNode(node: Node): boolean {
  // Flat paint/coverage scans must exclude descendants too. Attributes never
  // grant this capability, and parent traversal uses saved native operations.
  if(!excluded)return false
  for(let next:Node|null=node;next;next=p!.parent(next))if(p!.mapGet(excluded,next))return true
  return false
}
