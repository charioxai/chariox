import assert from "node:assert/strict"
import test from "node:test"
import {
  agentRuntimeActiveTurnIsBusy,
  agentRuntimeCompletedTurnIsNewer,
  projectAgentRuntimeActivity,
} from "./agent-activity.js"
import { paintTileInk, tileOutsideBox } from "./browser-mirror2-tile-ink.js"

function makeFakeElement() {
  const props = new Map<string, { value: string; priority: string }>()
  const children: Array<{ attrs: Map<string, string>; styleMap: Map<string, string>; removed: boolean }> = []
  const element = {
    children,
    style: {
      getPropertyValue(k: string) { return props.get(k)?.value ?? "" },
      getPropertyPriority(k: string) { return props.get(k)?.priority ?? "" },
      setProperty(k: string, value: string, priority = "") { props.set(k, { value, priority }) },
      removeProperty(k: string) { props.delete(k) },
    },
    ownerDocument: {
      defaultView: {
        getComputedStyle() { return { borderLeftWidth: "2px", borderTopWidth: "3px", position: "static" } },
      },
      createElement() {
        const attrs = new Map<string, string>()
        const styleMap = new Map<string, string>()
        const child = {
          attrs,
          styleMap,
          removed: false,
          hasAttribute(name: string) { return attrs.has(name) },
          setAttribute(name: string, value: string) { attrs.set(name, value) },
          remove() {
            child.removed = true
            const idx = children.indexOf(child)
            if (idx >= 0) children.splice(idx, 1)
          },
          style: {
            setProperty(k: string, v: string) { styleMap.set(k, v) },
          },
        }
        return child
      },
    },
    append(child: (typeof children)[number]) { children.push(child) },
  }
  return { element: element as unknown as HTMLElement, props, children }
}

test("tileOutsideBox and paintTileInk guard non-finite/non-positive dimensions and unsafe URLs", () => {
  assert.equal(tileOutsideBox({ x: Number.NaN, y: 0, width: 10, height: 10 }, [5, 5]), false)
  assert.equal(tileOutsideBox({ x: -10, y: 0, width: 0, height: 10 }, [5, 5]), false)
  assert.equal(tileOutsideBox({ x: -10, y: 0, width: 10, height: 10 }, [Number.NaN, 5]), false)
  assert.equal(tileOutsideBox({ x: -10, y: 0, width: 20, height: 10 }, [5, 5]), true)

  const { element, children } = makeFakeElement()
  paintTileInk(element, { x: -4, y: -2, width: 20, height: 10 }, "blob:https://example.test/1")
  assert.equal(children.length, 1)
  assert.equal(children[0]!.styleMap.get("background-image"), 'url("blob:https://example.test/1")')

  // Unsafe URL scheme or ASCII control characters remove existing ink rather than injecting CSS.
  paintTileInk(element, { x: -4, y: -2, width: 20, height: 10 }, 'javascript:alert(1)')
  assert.equal(children.length, 0)
  paintTileInk(element, { x: -4, y: -2, width: 20, height: 10 }, `blob:https://example.test/bad${String.fromCharCode(0)}1`)
  assert.equal(children.length, 0)
  paintTileInk(element, { x: -4, y: -2, width: 20, height: 10 }, `blob:https://example.test/bad${String.fromCharCode(0x1f)}1`)
  assert.equal(children.length, 0)
  paintTileInk(element, { x: -4, y: -2, width: 20, height: 10 }, `blob:https://example.test/bad${String.fromCharCode(0x7f)}1`)
  assert.equal(children.length, 0)

  // Non-finite tile geometry refuses to create ink.
  paintTileInk(element, { x: Number.NaN, y: 0, width: 20, height: 10 }, "blob:https://example.test/2")
  assert.equal(children.length, 0)

  // Quotes/backslashes in valid blob URLs are escaped inside url("...").
  paintTileInk(element, { x: -4, y: -2, width: 20, height: 10 }, 'blob:https://example.test/a"b\\c')
  assert.equal(children.length, 1)
  assert.equal(children[0]!.styleMap.get("background-image"), 'url("blob:https://example.test/a\\"b\\\\c")')
})

test("agent-activity uses own-property reads, safe integer counts, and finite completedAtMs comparison", () => {
  const inheritedActivity = Object.create({
    status: "working",
    busy: true,
    active_prompt_count: 3,
    error: true,
  })
  const projected = projectAgentRuntimeActivity(inheritedActivity)
  assert.equal(projected.status, null)
  assert.equal(projected.busy, false)
  assert.equal(projected.activePromptCount, 0)
  assert.equal(projected.error, false)

  const inheritedTurn = Object.create({ status: "completed" })
  assert.equal(agentRuntimeActiveTurnIsBusy(inheritedTurn), true)

  const overflowCounts = projectAgentRuntimeActivity({
    active_prompt_count: Number.MAX_SAFE_INTEGER + 10,
    queued_prompt_count: 1e30,
  })
  assert.equal(overflowCounts.activePromptCountExplicit, false)
  assert.equal(overflowCounts.queuedPromptCountExplicit, false)

  const baseTurn = {
    turnId: "t1",
    promptId: "p1",
    providerRunId: "r1",
    agentId: "a1",
    completedAtMs: 100,
    settlementStatus: "completed" as const,
    providerTermination: null,
    durationMs: 10,
    changedPaths: [],
    undoAvailable: false,
    undoUnavailableReason: null,
  }
  assert.equal(agentRuntimeCompletedTurnIsNewer(baseTurn, { ...baseTurn, completedAtMs: Number.NaN }), false)
  assert.equal(agentRuntimeCompletedTurnIsNewer({ ...baseTurn, completedAtMs: Number.NaN }, baseTurn), true)
})
