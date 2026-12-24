// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { NodeLocator } from "./mirror-typing-hold.js"

/** Where a node sits in a document so a replacement mirror (whose ids restart) can find the same node again; shared by
 * the renderer and by recovery capture on the held page, so both describe a node the same way. */

// What tells one element without an id from its neighbour of the same tag; a text node is told by its start.
const SIGNATURE_ATTRIBUTES = ['name', 'type', 'placeholder', 'aria-label', 'autocomplete', 'for', 'role']
const CONTROL_TAG = /^(?:INPUT|TEXTAREA|SELECT)$/
function signature(node: Node): string {
  if (node.nodeType !== 1) return (node.nodeValue ?? '').slice(0, 80)
  const el = node as Element
  let out = el.getAttribute(SIGNATURE_ATTRIBUTES[0]!) ?? ''
  for (let i = 1; i < SIGNATURE_ATTRIBUTES.length; i++) {
    out += '\u0000' + (el.getAttribute(SIGNATURE_ATTRIBUTES[i]!) ?? '')
  }
  return out
}
function hasIdentifyingSig(sig: string | undefined): boolean {
  if (!sig) return false
  let field = 0
  let start = 0
  const len = sig.length
  for (let i = 0; i <= len; i++) {
    if (i === len || sig.charCodeAt(i) === 0) {
      if ((field === 0 || (field >= 2 && field <= 5)) && i > start) return true
      field++
      if (field > 5) return false
      start = i + 1
    }
  }
  return false
}
function findUniqueControl(tree: Document | ShadowRoot | undefined, nodeName: string, sig: string): Element | null {
  const list = tree?.querySelectorAll?.('input,textarea,select')
  if (!list) return null
  let match: Element | null = null
  for (let i = 0; i < list.length; i++) {
    const element = list[i]!
    if (element.nodeName === nodeName && signature(element) === sig) {
      if (match !== null) return null
      match = element
    }
  }
  return match
}
/** Siblings (this node included) that look the same: when their number changes, a shifted neighbour is not the node. */
function twins(node: Node, sig = signature(node)): number {
  const children = node.parentNode?.childNodes
  if (!children) return 1
  let count = 0
  for (let i = 0; i < children.length; i++) {
    const sibling = children[i]!
    if (sibling.nodeType === node.nodeType && sibling.nodeName === node.nodeName && signature(sibling) === sig) count++
  }
  return count
}
const MAX_SCOPE_DEPTH = 32
function escapeCssString(value: string): string {
  return value.replace(/[\\"\n\r\f]/g, ch => {
    if (ch === '\\' || ch === '"') return `\\${ch}`
    return `\\${ch.charCodeAt(0).toString(16)} `
  })
}
function countById(tree: Document | ShadowRoot, id: string): number {
  return tree.querySelectorAll(`[id="${escapeCssString(id)}"]`).length
}
function findUniqueById(tree: Document | ShadowRoot | undefined, id: string): Element | null {
  const first = tree?.getElementById?.(id) ?? null
  return tree && first && countById(tree, id) === 1 ? first : null
}
function nodeAtPath(root: Node, path: readonly number[]): Node | null {
  let node: Node | null | undefined = root
  for (let i = 0; i < path.length; i++) node = node?.childNodes[path[i]!]
  return node ?? null
}
function describe(at: Node, path: number[]): NodeLocator {
  const tree = at.getRootNode?.() as Document | ShadowRoot | undefined
  const own = at.nodeType === 1 ? (at as Element).getAttribute('id') : null
  if (own && findUniqueById(tree, own) === at) return { path, type: at.nodeType, name: at.nodeName, id: own }
  const sig = signature(at)
  const unique = CONTROL_TAG.test(at.nodeName) && hasIdentifyingSig(sig) && findUniqueControl(tree, at.nodeName, sig) !== null
  const sharedId = own && tree?.querySelectorAll ? { id: own, count: countById(tree, own) } : null
  return { path, type: at.nodeType, name: at.nodeName, sig, twins: twins(at, sig), ...(unique ? { unique: true } : {}), ...(sharedId ? { sharedId } : {}) }
}
/** The node's path inside its own tree, and for a shadow root or child document where that root's host sits. */
export function locateNode(doc: Node, at: Node, depth = 0): NodeLocator | null {
  let node = at; const path: number[] = []
  while (node !== doc) {
    const parent: Node | null = node.parentNode
    if (!parent) {
      const host = node.nodeType === 11 ? (node as ShadowRoot).host : node.nodeType === 9 ? (node as Document).defaultView?.frameElement : null
      const root = host && depth < MAX_SCOPE_DEPTH ? locateNode(doc, host, depth + 1) : null
      if (!root) return null
      path.reverse()
      return { ...describe(at, path), scope: node.nodeType === 11 ? 'shadow' : 'frame', root }
    }
    const children = parent.childNodes
    let index = -1
    for (let i = 0; i < children.length; i++) {
      if (children[i] === node) { index = i; break }
    }
    if (index < 0) return null
    path.push(index); node = parent
  }
  path.reverse()
  return describe(at, path)
}
export function findNode(doc: Node, locator: NodeLocator, depth = 0): Node | null {
  if (depth > MAX_SCOPE_DEPTH) return null
  let root: Node | null | undefined = doc
  if (locator.root) {
    const host = findNode(doc, locator.root, depth + 1)
    root = locator.scope === 'shadow' ? (host as Element | null)?.shadowRoot : (host as HTMLIFrameElement | null)?.contentDocument
  }
  if (!root) return null
  // A page's own unique element id is its identity: it survives markup changes between snapshots.
  // When an id is missing or no longer unique in the replacement tree, refuse rather than delivering
  // input to a duplicate field. Else verify position, signature and twin count.
  if (locator.id) {
    const unique = findUniqueById(root as Document | ShadowRoot, locator.id)
    return unique && unique.nodeType === locator.type && unique.nodeName === locator.name ? unique : null
  }
  // An id several elements shared cannot name one of them, but the element at that position must still carry it, among as many.
  const shared = locator.sharedId
  if (shared && countById(root as Document | ShadowRoot, shared.id) !== shared.count) return null
  const keepsId = (found: Node | null): boolean => !shared || (found as Element | null)?.getAttribute('id') === shared.id
  const node = nodeAtPath(root, locator.path)
  if (node && node.nodeType === locator.type && node.nodeName === locator.name) {
    const sig = signature(node)
    if (sig === locator.sig && twins(node, sig) === locator.twins && keepsId(node)) return node
  }
  // A header may acquire a wrapper while the link is down. An identified field
  // can move, but an anonymous control or two matching replacements cannot.
  if (locator.type !== 1 || !locator.unique || !hasIdentifyingSig(locator.sig)) return null
  const moved = findUniqueControl(root as Document | ShadowRoot, locator.name, locator.sig!)
  return keepsId(moved) ? moved : null
}
