import type { Mirror2Packet } from './browser-mirror2-types.js'

// Row 2007: the viewer's half of kernel-browser-mirror2-child-lists.mjs, which says why and by which rules.
export const CHILD_LIST_MIN = 64, CHILD_LISTS_MAX = 64

export function rememberChildList(lists: Map<string, readonly string[]>, id: string, children: readonly string[]): void {
  lists.delete(id)
  if (children.length < CHILD_LIST_MIN) return
  lists.set(id, children)
  if (lists.size > CHILD_LISTS_MAX) lists.delete(lists.keys().next().value!)
}

/** The packet with whole lists again. `lists` changes with it, so each packet passes here once, in order. */
export function resolveMirror2ChildLists(packet: Mirror2Packet, lists: Map<string, readonly string[]>): Mirror2Packet {
  if (packet.reset) lists.clear()
  if (!packet.ops?.some(op => op.op === 'children')) return packet
  return { ...packet, ops: packet.ops.map(op => {
    if (op.op !== 'children') return op
    const { splice, ...whole } = op
    if (splice !== undefined) {
      const before = lists.get(op.id)
      if (!before || !Array.isArray(splice) || splice.length !== 2 || !splice.every(value => Number.isSafeInteger(value) && value >= 0) || splice[0] + splice[1] > before.length || !Array.isArray(op.children)) throw Error('mirror lost child list')
      whole.children = [...before.slice(0, splice[0]), ...op.children, ...before.slice(splice[0] + splice[1])]
    }
    if (Array.isArray(whole.children)) rememberChildList(lists, op.id, whole.children)
    return whole
  }) }
}
