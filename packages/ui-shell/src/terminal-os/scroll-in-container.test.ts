// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "node:fs"
import { resolve } from "node:path"
import test from "node:test"
import { findScrollContainer, scrollIntoContainer } from "./scroll-in-container.js"

function readSource(relFromTerminalOs: string): string {
  const local = new URL(`./${relFromTerminalOs}`, import.meta.url)
  const fromDist = new URL(`../../src/terminal-os/${relFromTerminalOs}`, import.meta.url)
  const target = existsSync(local) ? local : existsSync(fromDist) ? fromDist : resolve(process.cwd(), "packages/ui-shell/src/terminal-os", relFromTerminalOs)
  return readFileSync(target, "utf8")
}

interface FakeBox {
  scrollTop: number
  scrollHeight: number
  clientHeight: number
  offsetTop: number
  offsetHeight: number
  top: number
  height: number
  overflowY: string
  parentElement: FakeBox | null
  scrollIntoViewCalls: number
  getBoundingClientRect(): { top: number; bottom: number; height: number }
  scrollIntoView(): void
  ownerDocument: {
    defaultView: {
      getComputedStyle(el: FakeBox): { overflowY: string }
    }
  }
}

function makeBox(options: {
  scrollTop?: number
  scrollHeight?: number
  clientHeight?: number
  offsetTop?: number
  offsetHeight?: number
  top?: number
  height?: number
  overflowY?: string
  parentElement?: FakeBox | null
} = {}): FakeBox {
  const box: FakeBox = {
    scrollTop: options.scrollTop ?? 0,
    scrollHeight: options.scrollHeight ?? 0,
    clientHeight: options.clientHeight ?? 0,
    offsetTop: options.offsetTop ?? 0,
    offsetHeight: options.offsetHeight ?? 0,
    top: options.top ?? 0,
    height: options.height ?? 0,
    overflowY: options.overflowY ?? "visible",
    parentElement: options.parentElement ?? null,
    scrollIntoViewCalls: 0,
    getBoundingClientRect() {
      return { top: this.top, bottom: this.top + this.height, height: this.height }
    },
    scrollIntoView() {
      this.scrollIntoViewCalls += 1
    },
    ownerDocument: {
      defaultView: {
        getComputedStyle(el: FakeBox) {
          return { overflowY: el.overflowY }
        },
      },
    },
  }
  return box
}

test("Row 1600: scrollIntoContainer scrolls only the nearest container without touching outer ancestors or calling scrollIntoView", () => {
  const outerShell = makeBox({ scrollTop: 0, scrollHeight: 1800, clientHeight: 844, top: 0, height: 844, overflowY: "auto" })
  const list = makeBox({
    scrollTop: 40,
    scrollHeight: 1200,
    clientHeight: 300,
    top: 100,
    height: 300,
    overflowY: "auto",
    parentElement: outerShell,
  })
  // Target sits at visual top 520 inside list (content top = 520 - 100 + 40 = 460), height 40.
  const target = makeBox({ top: 520, height: 40, offsetTop: 460, offsetHeight: 40, parentElement: list })

  assert.equal(findScrollContainer(target as unknown as HTMLElement), list as unknown as HTMLElement)

  // "start" aligns target to top of list (460) and leaves outerShell at 0.
  scrollIntoContainer(target as unknown as HTMLElement, { container: list as unknown as HTMLElement, block: "start" })
  assert.equal(list.scrollTop, 460)
  assert.equal(outerShell.scrollTop, 0, "outer ancestor scroll container must never jump")
  assert.equal(target.scrollIntoViewCalls, 0, "must never call native scrollIntoView")

  // "center" centers target vertically inside list: 460 - (300 - 40) / 2 = 330.
  list.scrollTop = 0
  target.top = 560 // 560 - 100 + 0 = 460
  scrollIntoContainer(target as unknown as HTMLElement, { container: list as unknown as HTMLElement, block: "center" })
  assert.equal(list.scrollTop, 330)
  assert.equal(outerShell.scrollTop, 0)

  // "nearest" does nothing when target is already fully inside the container viewport.
  list.scrollTop = 200
  target.top = 180 // content top = 180 - 100 + 200 = 280, bottom = 320, viewport = [200, 500]
  scrollIntoContainer(target as unknown as HTMLElement, { container: list as unknown as HTMLElement, block: "nearest" })
  assert.equal(list.scrollTop, 200, "already-visible item must not cause any scroll shift")

  // "nearest" scrolls down just enough when target is below the viewport.
  list.scrollTop = 100
  target.top = 460 // content top = 460 - 100 + 100 = 460, bottom = 500 -> scrollTop = 500 - 300 = 200
  scrollIntoContainer(target as unknown as HTMLElement, { container: list as unknown as HTMLElement, block: "nearest" })
  assert.equal(list.scrollTop, 200)

  // "nearest" scrolls up just enough when target is above the viewport.
  list.scrollTop = 500
  target.top = 20 // content top = 20 - 100 + 500 = 420 -> scrollTop = 420
  scrollIntoContainer(target as unknown as HTMLElement, { container: list as unknown as HTMLElement, block: "nearest" })
  assert.equal(list.scrollTop, 420)

  // Clamps to [0, scrollHeight - clientHeight].
  list.scrollTop = 0
  target.top = 1150 // content top = 1050, max scrollTop = 1200 - 300 = 900
  scrollIntoContainer(target as unknown as HTMLElement, { container: list as unknown as HTMLElement, block: "start" })
  assert.equal(list.scrollTop, 900)

  // Falls back to offsetTop when rects are zero (JSDOM).
  const jsdomList = makeBox({ scrollTop: 0, scrollHeight: 0, clientHeight: 0, top: 0, height: 0, overflowY: "auto" })
  const jsdomTarget = makeBox({ top: 0, height: 0, offsetTop: 180, offsetHeight: 24, parentElement: jsdomList })
  scrollIntoContainer(jsdomTarget as unknown as HTMLElement, { container: jsdomList as unknown as HTMLElement, block: "start" })
  assert.equal(jsdomList.scrollTop, 180)
  assert.equal(jsdomTarget.scrollIntoViewCalls, 0)
})

test("Row 1600: scrollIntoContainer block:'nearest' preserves size-aware alignment for targets taller than the viewport", () => {
  const outerShell = makeBox({ scrollTop: 0, scrollHeight: 4000, clientHeight: 900, top: 0, height: 900, overflowY: "auto" })
  const viewport = makeBox({
    scrollTop: 0,
    scrollHeight: 3000,
    clientHeight: 600,
    top: 50,
    height: 600,
    overflowY: "auto",
    parentElement: outerShell,
  })
  // 1200px tall run card inside a 600px viewport.
  const card = makeBox({ top: 0, height: 1200, offsetTop: 100, offsetHeight: 1200, parentElement: viewport })

  // 1) Oversized card starting below viewport top (partially visible at bottom):
  // content y = 100..1300, viewport = [0, 600] -> align top to 100 (not 700) so heading stays visible.
  viewport.scrollTop = 0
  card.top = viewport.top + 100 - viewport.scrollTop
  assert.equal(scrollIntoContainer(card as unknown as HTMLElement, { container: viewport as unknown as HTMLElement, block: "nearest" }), true)
  assert.equal(viewport.scrollTop, 100)
  assert.equal(outerShell.scrollTop, 0)

  // 2) Oversized card starting completely below the viewport:
  // content y = 800..2000, viewport = [0, 600] -> align top to 800.
  viewport.scrollTop = 0
  card.top = viewport.top + 800 - viewport.scrollTop
  assert.equal(scrollIntoContainer(card as unknown as HTMLElement, { container: viewport as unknown as HTMLElement, block: "nearest" }), true)
  assert.equal(viewport.scrollTop, 800)

  // 3) Oversized card spanning across both viewport edges:
  // content y = 100..1300, viewport = [300, 900] -> leave in place without jumping to top.
  viewport.scrollTop = 300
  card.top = viewport.top + 100 - viewport.scrollTop
  assert.equal(scrollIntoContainer(card as unknown as HTMLElement, { container: viewport as unknown as HTMLElement, block: "nearest" }), false)
  assert.equal(viewport.scrollTop, 300)

  // 4) Oversized card partially above the viewport (ending inside viewport):
  // content y = 100..1300, viewport = [1000, 1600] -> align bottom edge to 1300 - 600 = 700.
  viewport.scrollTop = 1000
  card.top = viewport.top + 100 - viewport.scrollTop
  assert.equal(scrollIntoContainer(card as unknown as HTMLElement, { container: viewport as unknown as HTMLElement, block: "nearest" }), true)
  assert.equal(viewport.scrollTop, 700)

  // 5) Oversized card completely above the viewport:
  // content y = 100..1300, viewport = [1600, 2200] -> align bottom edge to 1300 - 600 = 700.
  viewport.scrollTop = 1600
  card.top = viewport.top + 100 - viewport.scrollTop
  assert.equal(scrollIntoContainer(card as unknown as HTMLElement, { container: viewport as unknown as HTMLElement, block: "nearest" }), true)
  assert.equal(viewport.scrollTop, 700)
  assert.equal(outerShell.scrollTop, 0)
  assert.equal(card.scrollIntoViewCalls, 0)
})

test("Row 1600: Contacts, Agents panel, Appearance customize, and MachineTree use scrollIntoContainer instead of ancestor-jumping scrollIntoView", () => {
  const contacts = readSource("programs/contacts/contacts-view.tsx")
  assert.doesNotMatch(contacts, /\.scrollIntoView\b/, "Contacts jumpToLetter must scroll only its own list container")
  assert.match(contacts, /scrollIntoContainer\(target,\s*\{\s*container,\s*block:\s*"start"\s*\}\)/)

  const agentsPanel = readSource("agents-panel/agents-panel.tsx")
  assert.doesNotMatch(agentsPanel, /\.scrollIntoView\b/, "AgentsPanel revealSelected must scroll only its own list container")
  assert.match(agentsPanel, /scrollIntoContainer\(active,\s*\{\s*container:\s*list,\s*block:\s*"nearest"\s*\}\)/)

  const customize = readSource("appearance/customize.tsx")
  assert.doesNotMatch(customize, /\.scrollIntoView\b/, "CustomizePage picked-token reveal must scroll only its own container")
  assert.match(customize, /scrollIntoContainer\(value,\s*\{\s*block:\s*"center"\s*\}\)/)
  assert.match(customize, /value\.focus\(\{\s*preventScroll:\s*true\s*\}\)/, "CustomizePage focus must pass preventScroll: true so focus does not jump ancestors")
  assert.match(customize, /visibilityState === "hidden"/, "CustomizePage must keep its hidden-page guard")

  const machineTree = readSource("machines/machine-tree.tsx")
  assert.doesNotMatch(machineTree, /\.scrollIntoView\b/, "MachineTree focus reveal must scroll only its own scroll container")
  assert.match(machineTree, /scrollIntoContainer\(focused,\s*\{\s*block:\s*"nearest"\s*\}\)/)
  assert.match(machineTree, /!el\.ownerDocument\.hidden && !el\.closest\("\[hidden\]"\)/, "MachineTree must keep its hidden-table guard")

  const callAgent = readSource("programs/phone/call-agent-settings.tsx")
  assert.doesNotMatch(callAgent, /\.scrollIntoView\b/, "CallAgentSettings focus reveal must scroll only its own container")
  assert.match(callAgent, /scrollIntoContainer\(host,\s*\{\s*block:\s*"start"\s*\}\)/)
  assert.match(callAgent, /visibilityState === "hidden"/, "CallAgentSettings focus reveal must skip hidden pages")
  assert.match(callAgent, /focus\(\{\s*preventScroll:\s*true\s*\}\)/)

  const workflows = readSource("workflows/workflow-surfaces.tsx")
  assert.doesNotMatch(workflows, /\.scrollIntoView\b/, "WorkflowSurface showMarked must scroll only its own container")
  assert.match(workflows, /scrollIntoContainer\(card,\s*\{\s*block:\s*"nearest"\s*\}\)/)
  assert.match(workflows, /visibilityState === "hidden"/, "WorkflowSurface showMarked must keep its hidden-page guard")
})
