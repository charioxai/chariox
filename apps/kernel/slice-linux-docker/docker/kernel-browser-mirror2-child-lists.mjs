// Row 2007: the list of a parent's children. Every change of it, and every part of a large page that is still being copied,
// named all children again; packing cannot save that, because a long list does not fit its window. A viewer that said it
// understands (`child_splice`) gets only the changed stretch: `splice: [first, removed]`, and `children` holds the new ones.
//
// Both sides remember the last list of the same parents, by the same rules and in the order of the packets: a reset starts
// afresh, short lists are not kept, and of too many the one unchanged for longest goes. The viewer's half is
// packages/ui-shell/src/kernel/browser-mirror2-child-lists.ts; a test holds the two together.
export const CHILD_LIST_MIN = 64, CHILD_LISTS_MAX = 64;

export function rememberChildList(lists, id, children) {
  lists.delete(id);
  if (children.length < CHILD_LIST_MIN) return;
  lists.set(id, children);
  if (lists.size > CHILD_LISTS_MAX) lists.delete(lists.keys().next().value);
}

/** The operation as it travels, and the list remembered. Call it once for each packet that is issued, in order. */
export function shortenChildList(lists, op) {
  const before = lists.get(op.id), after = op.children;
  rememberChildList(lists, op.id, after);
  if (!before) return op;
  const most = Math.min(before.length, after.length);
  let first = 0, last = 0;
  while (first < most && before[first] === after[first]) first++;
  while (last < most - first && before[before.length - 1 - last] === after[after.length - 1 - last]) last++;
  const children = after.slice(first, after.length - last);
  // A list that is new for the most part goes whole.
  return children.length * 2 > after.length ? op : { ...op, children, splice: [first, before.length - first - last] };
}
