// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Rows 3286 & 3290: waiting-reason text and its hover tag stay out of all agent sidebars (wide and phone),
// and the Room window footer omits the folder, Room name, and machine name without replacing them.
import "./test-dom.js"
import assert from "node:assert/strict"
import { existsSync } from "node:fs"
import test from "node:test"
import { act, useState } from "react"
import { createRoot } from "react-dom/client"
import { createDataStore, createStore, noAgentsPanelFilters, type KernelId, type PersonAgentRow, type PersonAgents, type RoomAgent } from "@chariox/terminal-domain"
import { stylesheet } from "../styles.js"
import { terminalOsStyles } from "./styles.js"
import { AgentsPanel } from "./agents-panel/agents-panel.js"
import { agentsPanelMoreStyles } from "./agents-panel/agents-panel-more-styles.js"
import { AgentRow } from "./agents-panel/agents-panel-parts.js"
import { agentsPanelStyles } from "./agents-panel/agents-panel-styles.js"
import { CarryProvider } from "./carry-state.js"
import { DataProvider } from "./data/data-context.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { prototypeStyles } from "./prototype-styles.js"
import { PasskeyContext } from "./passkey-context.js"
import { RoomAgentRows } from "./room-agent-rows.js"
import { RoomWindow } from "./room-window.js"

const NOW = 1_800_000_000_000

test("row 3286: Agents panel (desktop and phone) and Room sidebar render no waiting-reason line, hover tag, or dead wait CSS", async t => {
  const waitingRow: PersonAgentRow = {
    kernel_id: "k1" as KernelId,
    machine: "Studio",
    room_id: "r1",
    room_name: "Release",
    agent_id: "a-wait",
    name: "Builder",
    status: "waiting",
    provider: "codex",
    project: "workspace",
    worktree: { kind: "branch", label: "main" },
    last_active_ms: NOW - 120_000,
    unreachable: false,
    waiting_on: { kind: "background_command", detail: "cargo test", sinceMs: NOW - 240_000 },
  } as unknown as PersonAgentRow

  const roomAgent: RoomAgent = {
    id: "a-wait",
    name: "Builder",
    provider: "codex",
    model: "gpt-5",
    hidden: false,
    status: "waiting",
    unread: false,
    banners: [],
    liveness: {
      stalled: false,
      waitingOn: { kind: "timer", detail: "timer check CI build", sinceMs: NOW - 30_000 },
      events: [{ id: "w1", kind: "timer", label: "timer check CI build", sinceMs: NOW - 30_000 }],
    },
  }

  const prevScrollIntoView = window.HTMLElement.prototype.scrollIntoView
  window.HTMLElement.prototype.scrollIntoView = () => {}
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.HTMLElement.prototype.scrollIntoView = prevScrollIntoView })

  await act(async () => root.render(
    <div>
      <aside className="agents-panel" data-width="compact">
        <AgentRow row={waitingRow} where={{ machine: "Studio", project: "workspace", room: "Release" }} chip active={false} menuOpen={false} now={NOW} />
      </aside>
      <aside className="agents-panel" data-phone-start-panel data-width="compact">
        <AgentRow row={waitingRow} where={{ machine: "Studio", project: "workspace", room: "Release" }} chip active={false} menuOpen={false} now={NOW} />
      </aside>
      <div className="room-panel">
        <RoomAgentRows
          navigator={{} as never}
          kernelId={"k1" as KernelId}
          roomId="r1"
          agents={[roomAgent]}
          listed={new Map()}
          remote={() => null}
          transcripts={{}}
          selected={null}
          deskActive
          collapsed={false}
          reveal={() => {}}
        />
      </div>
    </div>,
  ))

  assert.equal(host.querySelectorAll(".agents-wait-line").length, 0, "no sidebar may render .agents-wait-line")
  assert.equal(host.querySelectorAll("[data-agent-wait]").length, 0, "no sidebar may render [data-agent-wait]")
  assert.equal(host.querySelectorAll("[data-waiting-line]").length, 0, "no agent row may set [data-waiting-line]")
  for (const node of host.querySelectorAll<HTMLElement>("[data-tooltip]")) {
    assert.doesNotMatch(node.getAttribute("data-tooltip") ?? "", /Waiting for|cargo test|check CI build/i, "no hover tooltip may carry waiting-reason text")
  }
  assert.doesNotMatch(host.textContent ?? "", /Waiting for|cargo test|check CI build/i, "sidebar rows must not show waiting-reason text")
  assert.equal(host.querySelectorAll('[data-status="waiting"]').length, 3, "waiting status dot stays on all three lists")
  assert.doesNotMatch(agentsPanelStyles, /\.agents-wait-line/, "dead .agents-wait-line styles must be removed")
  assert.doesNotMatch(agentsPanelMoreStyles, /data-waiting-line/, "dead [data-waiting-line] styles must be removed")
})

test("row 3290: Room window footer omits folder, Room name, and machine name while keeping minimap, summary, modes, and settings", async t => {
  const agents = [
    { id: "a1", name: "First", provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] },
    { id: "a2", name: "Second", provider: "codex", model: "gpt-5", hidden: false, status: "idle" as const, unread: false, banners: [] },
  ]
  const state = createStore({
    phase: "ready",
    title: "Release Room",
    viewerOwnsRoom: false,
    agents,
    transcripts: Object.fromEntries(agents.map(entry => [entry.id, { turns: [], blobErrors: {} }])),
    interactions: [], decisions: [], operationStatuses: [], trees: [], waits: [], sudoWindows: [], setup: [], work: [], roomNotices: [],
  })
  const none = createStore<readonly never[]>([]), nothing = createStore<Record<string, never>>({})
  const session = {
    kernelId: "k1", roomId: "r1", state, stops: createStore({ waits: [], wakes: [], prompts: [] }), refresh: async () => {}, refreshHistory: async () => {}, showing: () => {},
    followAgents: () => ({ update: () => {}, release: () => {} }), attachment: () => null, markRead: () => {}, close: () => {},
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "StudioBox", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    launch: createStore({ byKernel: { k1: { catalog: null, accountCatalogs: {}, agentConfigurations: {}, refreshing: false } } }),
    agents: createStore({ k1: { r1: agents } }),
    rooms: createStore({
      k1: {
        phase: { state: "ready" },
        projects: [{ id: "p1", name: "ProjectAlpha" }],
        rooms: [{ id: "r1", projectId: "p1", title: "Release Room", workflows: [] }],
      },
    }),
    stops: { turns: none, ends: none, stop: async () => {} },
    prompts: {
      creationIssues: nothing, pending: none, failures: none, settingRefusals: none, queueChanges: none, pendingDeletes: none, pendingSpawns: none, configurationChanges: createStore(null),
      pendingSettings: createStore(new Map()), afterTurn: createStore(new Map()), configurationSnapshot: () => null, withPendingSettings: (_agent: unknown, value: unknown) => value,
      configuration: async () => ({ provider: "codex", model: "gpt-5" }), removedNow: () => false, hiddenNow: (_agent: unknown, reported: boolean) => reported,
    },
    warmLaunch: () => {}, rememberAgentConfiguration: () => {}, openRoomSession: () => session,
    openViewLink: () => ({ status: () => ({ state: "closed", protocol: null }), onStatus: () => () => {}, onEvent: () => () => {}, send: async () => ({}), close: () => {} }),
  }
  const frames = { ask: window.requestAnimationFrame, cancel: window.cancelAnimationFrame }
  window.requestAnimationFrame = (() => 1) as typeof window.requestAnimationFrame
  window.cancelAnimationFrame = () => {}
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.requestAnimationFrame = frames.ask; window.cancelAnimationFrame = frames.cancel })
  const hub = { state: createStore({ entries: [], focus: null }), installFailures: none, retain: () => () => {} }
  const tab = { id: "t-r1", kind: "room" as const, title: "Release Room", kernel: "k1", roomId: "r1", promptAgentId: "a1" }
  await act(async () => root.render(
    <CarryProvider state={null} change={undefined} navigator={navigator as never}>
      <PasskeyContext.Provider value={hub as never}>
        <RoomWindow
          {...({ navigator, focused: true, deskActive: true, prepared: { room: session }, onClose: () => {}, onRenamed: () => {}, storage: null, principal: "u1", rememberedPrincipal: "u1", views: { select: () => {} }, onTarget: () => {}, tab } as unknown as Parameters<typeof RoomWindow>[0])}
        />
      </PasskeyContext.Provider>
    </CarryProvider>,
  ))

  const footer = host.querySelector<HTMLElement>(".room-window-footer")
  assert.ok(Boolean(footer), "Room window renders its footer")
  assert.equal(footer!.querySelectorAll(".room-footer-context").length, 0, "Room footer must not render .room-footer-context")
  assert.equal(footer!.querySelectorAll("[data-room-project]").length, 0, "Room footer must not show folder/project")
  assert.equal(footer!.querySelectorAll("[data-room-name]").length, 0, "Room footer must not show Room name")
  assert.equal(footer!.querySelectorAll("[data-room-kernel]").length, 0, "Room footer must not show machine name")
  const footerText = footer!.textContent ?? ""
  assert.doesNotMatch(footerText, /ProjectAlpha|Release Room|StudioBox/, "folder, Room name, and machine name must not appear in the Room footer")
  assert.equal(footer!.querySelectorAll(".room-footer-panes").length, 1, "minimap remains in Room footer")
  assert.equal(footer!.querySelectorAll(".room-agent-summary").length, 1, "agent summary remains in Room footer")
  assert.equal(footer!.querySelectorAll('[data-action="room-panes-overview"]').length, 1, "overview mode button remains in Room footer")
  assert.equal(footer!.querySelectorAll(".room-footer-settings").length, 1, "Room settings gear button remains in Room footer")
  assert.doesNotMatch(paneStripStyles, /\[data-room-name\]|\[data-room-project\]/, "dead Room footer field CSS rules must be removed")
})

test("row 3290: one click to expand the Agents panel from an open Room shows the Room folder even with one project", async t => {
  const kernelId = "k1" as KernelId
  const rows: readonly PersonAgentRow[] = [
    {
      kernel_id: kernelId,
      room_id: "r1",
      agent_id: "a1",
      name: "First",
      status: "working",
      provider: "codex",
      worktree: { kind: "branch", label: "main" },
      machine: "StudioBox",
      project: { id: "p1", name: "ProjectAlpha" },
      room_name: "Release Room",
      activity_line: null,
      waiting_on: null,
      last_said: null,
      last_active_ms: NOW - 60_000,
      hidden: false,
      unreachable: false,
    },
    {
      kernel_id: kernelId,
      room_id: "r1",
      agent_id: "a2",
      name: "Second",
      status: "idle",
      provider: "codex",
      worktree: null,
      machine: "StudioBox",
      project: { id: "p1", name: "ProjectAlpha" },
      room_name: "Release Room",
      activity_line: null,
      waiting_on: null,
      last_said: null,
      last_active_ms: NOW - 120_000,
      hidden: false,
      unreachable: false,
    },
  ]
  const agents: PersonAgents = {
    rows,
    totals: { working: 1, waiting: 0, blocked: 0, done: 0, idle: 1 },
    groups: {
      machines: [{ id: kernelId, name: "StudioBox" }],
      projects: [{ kernel_id: kernelId, id: "p1", name: "ProjectAlpha" }],
      rooms: [{ kernel_id: kernelId, room_id: "r1", name: "Release Room", project_id: "p1" }],
    },
  }
  const navigator = {
    kernels: createStore({ byId: { k1: { id: "k1", name: "StudioBox", link: { state: "ready", protocol: 9999 }, connectivity: { state: "connected" }, serviceTierSupported: false } }, order: ["k1"] }),
    prompts: { pendingDeletes: createStore([]) },
    rooms: createStore({
      k1: {
        phase: { state: "ready" },
        projects: [{ id: "p1", name: "ProjectAlpha" }],
        rooms: [{ id: "r1", projectId: "p1", title: "Release Room", workflows: [] }],
      },
    }),
  }

  const dataStore = createDataStore({ principal: "u1", persistence: null })

  function Harness() {
    const [width, setWidth] = useState<"compact" | "expanded">("compact")
    return (
      <DataProvider store={dataStore}>
        <aside className="agents-panel pinned" data-width={width} data-pinned="true">
          <AgentsPanel
            navigator={navigator as never}
            agents={agents}
            place={{ width, pinned: true, setWidth, setPinned: () => {}, close: () => {} }}
            choices={{ group: "status", filters: noAgentsPanelFilters }}
            change={() => {}}
            search=""
            onSearch={() => {}}
            selected="k1/r1/a1"
            takeFocus={false}
            startButton={() => null}
            onOpen={() => {}}
            changeRoom={async () => false}
            onSeeArchive={() => {}}
            favoriteRooms={[]}
            toggleFavorite={() => {}}
            pinnedProjects={[]}
            toggleProjectPin={() => {}}
          />
        </aside>
      </DataProvider>
    )
  }

  const prevScrollIntoView = window.HTMLElement.prototype.scrollIntoView
  window.HTMLElement.prototype.scrollIntoView = () => {}
  const host = document.body.appendChild(document.createElement("div"))
  const root = createRoot(host)
  t.after(async () => { await act(async () => root.unmount()); host.remove(); window.HTMLElement.prototype.scrollIntoView = prevScrollIntoView })

  await act(async () => root.render(<Harness />))
  const expandButton = host.querySelector<HTMLButtonElement>('button[data-action="panel-width"]')
  assert.ok(Boolean(expandButton), "compact pinned Agents sidebar exposes the one-click Expand button")

  await act(async () => { expandButton!.click() })

  assert.equal(host.querySelector<HTMLElement>(".agents-panel")?.getAttribute("data-width"), "expanded", "one click expands the Agents panel")
  assert.equal(host.querySelector<HTMLElement>(".agents-list")?.getAttribute("data-has-where"), "true", "expanded Agents table keeps the Where column visible for a single project")
  assert.equal(host.querySelectorAll("table.agents-data-table").length, 1, "expanded Agents table renders")
  const projectCells = [...host.querySelectorAll<HTMLElement>(".agents-where-project")]
  assert.equal(projectCells.length, 2, "every agent row in the open Room shows its folder in the expanded Agents table")
  assert.deepEqual(projectCells.map(cell => cell.textContent), ["ProjectAlpha", "ProjectAlpha"])
  assert.deepEqual(projectCells.map(cell => cell.getAttribute("data-tooltip")), ["ProjectAlpha", "ProjectAlpha"])
  assert.match(agentsPanelMoreStyles, /\.terminal-os \.agents-cell-where > \.agents-where-project\s*\{\s*color:\s*var\(--ink\);/, "folder in Where column overrides .agents-cell-where small with var(--ink)")
})

test("row 3290: without the three left context texts, the pane strip and count stay at the exact same distance from the right edge as main (1440 & 390, 1/4/8 panes)", async t => {
  assert.doesNotMatch(
    paneStripStyles,
    /\.room-footer-panes\s*\{[^}]*margin-right:\s*auto/,
    "pane strip must not push itself to the far left with margin-right: auto",
  )
  assert.match(
    prototypeStyles,
    /\.terminal-os \.room-window-footer:not\(\[data-sub-agents-footer\]\):not\(\[data-assistants-footer\]\)\s*\{\s*justify-content:\s*flex-end;\s*\}/,
    "Room footer right-aligns remaining controls without shifting sub-agents or assistants footers",
  )
  assert.match(
    prototypeStyles,
    /\.terminal-os \.room-window-footer:not\(\[data-sub-agents-footer\]\):not\(\[data-assistants-footer\]\) \.room-footer-settings\s*\{\s*margin-left:\s*0;\s*\}/,
    "Room settings button stays grouped with the right-hand controls",
  )

  const chromePath = [process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE, process.env.CHROME_PATH, "/opt/google/chrome/chrome", "/usr/bin/google-chrome-stable", "/usr/bin/google-chrome", "/usr/bin/chromium"]
    .find((candidate): candidate is string => Boolean(candidate && existsSync(candidate)))
  if (!chromePath) {
    if (process.env.REQUIRE_BROWSER_TESTS === "1" || process.env.CI === "true") {
      assert.fail("Chrome/Chromium binary is required when REQUIRE_BROWSER_TESTS=1 or CI=true")
    }
    return
  }

  const { chromium } = await import("playwright-core")
  const browser = await chromium.launch({ headless: true, executablePath: chromePath, args: ["--no-sandbox", "--disable-dev-shm-usage"] })
  t.after(async () => { await browser.close() })

  const allCss = `${stylesheet}\n${terminalOsStyles}`
  const footerHtml = (withContext: boolean, paneCount: number) => {
    const context = withContext
      ? `<div class="room-footer-context"><span class="room-footer-field" data-room-project><span class="room-footer-value">ProjectAlpha</span></span><span class="room-footer-field" data-room-name><span class="room-footer-value">Release Room</span></span><span class="room-footer-field" data-room-kernel="k1"><span class="room-footer-value">StudioBox</span></span></div>`
      : ""
    const cols = Array.from({ length: paneCount }, (_, idx) => `<span class="mm-col" style="left:${(idx * 100 / paneCount).toFixed(1)}%;width:${(92 / paneCount).toFixed(1)}%"><span class="mm-pane${idx === 0 ? " focus" : ""}"></span></span>`).join("")
    const strip = paneCount > 1
      ? `<button type="button" class="pane-action room-footer-step" data-action="room-panes-previous" aria-label="Move one column left">&lt;</button><div class="room-minimap" role="slider" aria-label="Pane view">${cols}</div><button type="button" class="pane-action room-footer-step" data-action="room-panes-next" aria-label="Move one column right">&gt;</button>`
      : ""
    const overviewBtn = paneCount > 1
      ? `<button type="button" class="pane-action room-footer-overview" data-action="room-panes-overview" aria-label="Overview">O</button>`
      : ""
    return `<footer class="app-kernel-footer room-window-footer" data-room-footer-view="agents" data-test-footer="${withContext ? "main" : "ours"}">${context}<div class="room-footer-panes" role="group" aria-label="Pane view">${strip}</div><div class="room-agent-summary" role="group"><span class="room-agent-summary-items"><span class="room-agent-summary-item"><span class="room-agent-summary-dot idle"></span><strong>${paneCount}</strong><span class="room-agent-summary-label">idle</span></span></span></div>${overviewBtn}<button type="button" class="pane-action room-footer-fullscreen" data-action="room-panes-fullscreen" aria-label="Full screen">F</button><button type="button" class="pane-action room-footer-settings" data-action="room-settings" aria-label="Room settings">S</button></footer>`
  }

  // Baseline main CSS override ONLY on the [data-test-footer="main"] element so both render at identical width side-by-side.
  const mainBaselineCss = `
    .terminal-os .room-window-footer[data-test-footer="main"] { justify-content: flex-start; }
    .terminal-os .room-window-footer[data-test-footer="main"] .room-footer-panes { margin-right: 0; }
    .terminal-os .room-window-footer[data-test-footer="main"] .room-footer-settings { margin-left: auto; }
  `

  for (const width of [1440, 390] as const) {
    const page = await browser.newPage({ viewport: { width, height: 400 } })
    for (const paneCount of [1, 4, 8] as const) {
      await page.setContent(`<!doctype html><html data-theme="light"><head><meta charset="utf-8"><style>${allCss}\n${mainBaselineCss}</style></head><body style="margin:0"><div class="terminal-os" data-look="original" data-density="comfortable" style="width:${width}px">${footerHtml(true, paneCount)}${footerHtml(false, paneCount)}</div></body></html>`)
      const measured = await page.evaluate(() => {
        const selectors = [".room-footer-panes", ".room-agent-summary", '[data-action="room-panes-overview"]', ".room-footer-fullscreen", ".room-footer-settings"]
        const measure = (footerSel: string) => {
          const footer = document.querySelector<HTMLElement>(footerSel)!
          const fr = footer.getBoundingClientRect()
          const out: Record<string, { visible: boolean; distRight: number; distLeft: number; width: number }> = {}
          for (const sel of selectors) {
            const el = footer.querySelector<HTMLElement>(sel)
            if (!el) continue
            const r = el.getBoundingClientRect()
            const style = getComputedStyle(el)
            const visible = style.display !== "none" && r.width > 0 && r.height > 0
            out[sel] = { visible, distRight: fr.right - r.right, distLeft: fr.right - r.left, width: r.width }
          }
          return out
        }
        return { main: measure('[data-test-footer="main"]'), ours: measure('[data-test-footer="ours"]') }
      })
      for (const [sel, mainPos] of Object.entries(measured.main)) {
        const oursPos = measured.ours[sel]
        assert.ok(oursPos, `width=${width} panes=${paneCount}: ${sel} exists in ours`)
        assert.equal(oursPos.visible, mainPos.visible, `width=${width} panes=${paneCount}: ${sel} visibility matches main`)
        if (mainPos.visible) {
          assert.ok(
            Math.abs(oursPos.distRight - mainPos.distRight) <= 0.5 && Math.abs(oursPos.distLeft - mainPos.distLeft) <= 0.5,
            `width=${width} panes=${paneCount}: ${sel} right-edge distance differs from main (main: right=${mainPos.distRight.toFixed(1)} left=${mainPos.distLeft.toFixed(1)}, ours: right=${oursPos.distRight.toFixed(1)} left=${oursPos.distLeft.toFixed(1)})`,
          )
        }
      }
    }
    await page.close()
  }
})
