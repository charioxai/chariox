// SPDX-License-Identifier: AGPL-3.0-only
import assert from 'node:assert/strict'
import test from 'node:test'

import { selectionOverlaps } from './browser-mirror2-selection.js'

type FakeNode = {
  nodeType: number
  parentNode: FakeNode | null
  assignedSlot?: FakeNode | null
  host?: FakeNode
  shadowRoot?: FakeNode | null
  childNodes: FakeNode[]
  children: FakeNode[]
  assignedNodes?: () => FakeNode[]
  root: FakeNode
  ownerDocument?: unknown
  getRootNode: () => FakeNode
}

function makeNode(nodeType: number, root: FakeNode, parentNode: FakeNode | null = null): FakeNode {
  const node: FakeNode = {
    nodeType,
    parentNode,
    assignedSlot: null,
    shadowRoot: null,
    childNodes: [],
    children: [],
    root,
    getRootNode: () => node.root,
  }
  parentNode?.childNodes.push(node)
  if (nodeType === 1) parentNode?.children.push(node)
  return node
}

test('selectionOverlaps discovers shadow roots through nested slotted ancestors and shadow hosts', () => {
  const docRoot = { nodeType: 9, parentNode: null, childNodes: [], children: [], getRootNode() { return docRoot } } as unknown as FakeNode
  const host = makeNode(1, docRoot, docRoot)
  const otherHost = makeNode(1, docRoot, docRoot)
  const sr = { nodeType: 11, host, parentNode: null, childNodes: [], children: [], getRootNode() { return sr } } as unknown as FakeNode
  host.shadowRoot = sr
  const slot = makeNode(1, sr, sr)
  const preText = makeNode(3, sr, sr)

  const slottedDiv = makeNode(1, docRoot, host)
  slottedDiv.assignedSlot = slot
  slot.assignedNodes = () => [slottedDiv]
  const nestedSpan = makeNode(1, docRoot, slottedDiv)
  const nestedText = makeNode(3, docRoot, nestedSpan)

  let passedRoots: unknown[] = []
  const makeSelection = (startContainer: FakeNode, endContainer: FakeNode) => ({
    isCollapsed: true,
    rangeCount: 0,
    getComposedRanges(opts?: { shadowRoots?: unknown[] }) {
      passedRoots = opts?.shadowRoots ?? []
      if (!passedRoots.includes(sr)) return [{ collapsed: true, startContainer: docRoot, startOffset: 0, endContainer: docRoot, endOffset: 0 }]
      return [{ collapsed: false, startContainer, startOffset: 0, endContainer, endOffset: 5 }]
    },
  }) as unknown as Selection

  // 1. Cross-boundary selection from shadow text into nested slotted <span>
  assert.equal(selectionOverlaps(makeSelection(preText, nestedText), nestedSpan as unknown as Element), true)
  assert.ok(passedRoots.includes(sr))

  // 2. Selection entirely inside host.shadowRoot overlaps the shadow host itself
  assert.equal(selectionOverlaps(makeSelection(preText, preText), host as unknown as Element), true)
  assert.ok(passedRoots.includes(sr))

  // 3. Disjoint sibling host does not overlap
  assert.equal(selectionOverlaps(makeSelection(preText, preText), otherHost as unknown as Element), false)
})
