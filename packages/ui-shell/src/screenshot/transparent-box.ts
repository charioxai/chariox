// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Host portal/layout boxes contribute no pixels of their own. Descendants
// remain in the coverage audit, including pointer-inert foreground paint.
export function transparentBox(element:Element,style:CSSStyleDeclaration):boolean {
  if(!/^(DIV|SECTION|MAIN|ASIDE|NAV|HEADER|FOOTER|ARTICLE|SPAN|FORM)$/.test(element.tagName)
    ||element.namespaceURI!=="http://www.w3.org/1999/xhtml"||element.shadowRoot||element.hasAttribute("is"))return false
  if(style.backgroundColor!=="rgba(0, 0, 0, 0)"||style.backgroundImage!=="none"||style.borderImageSource!=="none"
    ||!["normal","none"].includes(style.content)||style.getPropertyValue("-webkit-box-reflect")!=="none"
    ||style.textDecorationLine!=="none"||style.display==="list-item")return false
  if([style.borderTopWidth,style.borderRightWidth,style.borderBottomWidth,style.borderLeftWidth].some(value=>value!=="0px"))return false
  if((style.overflowX==="auto"||style.overflowX==="scroll")&&element.scrollWidth>element.clientWidth
    ||(style.overflowY==="auto"||style.overflowY==="scroll")&&element.scrollHeight>element.clientHeight)return false
  return !Array.from(element.childNodes).some(node=>node.nodeType===Node.TEXT_NODE&&node.textContent!=="")
}

// Display suppression and opacity apply to the complete subtree. Top-layer
// paint escapes ordinary ancestors; never inherit a proof across that boundary.
export function hiddenPaint(element:Element):boolean {
  for(let node:Element|null=element;node;node=node.parentElement) {
    if(node.matches('dialog:modal,:popover-open,:fullscreen'))return false
    const style=getComputedStyle(node)
    if(style.display==='none'||style.opacity==='0')return true
  }
  return false
}
