// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { domPrimitives } from "./dom-primitives.js"
// Top-layer dialogs ignore ancestor boxes. Preserve their ancestor chain in a
// separate paint pass, with those boxes absent, rather than hoisting a clone.
export function modalTree(element: Element, clone: (element: Element) => Element, width: number, height: number): Element {
  const p=domPrimitives!
  const build=(node: Element): {root: Element, current: Element} => {
    const parent=p.parent(node) as Element | null
    let current: Element
    if(node===element) current=clone(node)
    else {
      const tag=p.tag(node) as string
      let custom=p.has(node,"is")
      for(let i=0;i<tag.length;i++)if(tag[i]==="-")custom=true
      current=p.create(document,custom ? "div" : tag)
      p.set(current,"style",parent ? "display:contents!important;" : `display:block;width:${width}px;height:${height}px;margin:0;padding:0;background:transparent;`)
    }
    if(!parent)return p.record({root:current,current})
    const previous=build(parent)
    p.append(previous.current,current)
    return p.record({root:previous.root,current})
  }
  return build(element).root
}
