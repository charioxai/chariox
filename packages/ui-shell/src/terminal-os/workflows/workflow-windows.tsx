// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The prototype's Workflows list, using the shared window cards.
import { OpenArea } from "../../design-system/OpenArea.js"
import { memo, useCallback, useEffect, useMemo, useRef, useSyncExternalStore } from "react"
import type { Navigator } from "@chariox/terminal-domain"
import { deskName, type ShellState } from "@chariox/terminal-os-model"
import { ActionControl } from "../action-control.js"
import { Icon } from "../icon.js"
import { Overlay } from "../overlay.js"
import { installOverviewStyles } from "../shell-sheets.js"
import { RoomWindow } from "../lazy-surfaces.js"
import { useCompact } from "../use-compact.js"
import { useFastTouchTap } from "../use-fast-touch-tap.js"
import { awaitsWorkflowRoom, workflowWindows } from "./workflow-window-state.js"

const noop = () => {}
const previewViews = { select: noop, selectSubAgent: noop, takeBrowserPage: noop, takeRevealHit: noop, subAgents: noop, filesSplit: noop, open: noop, remove: noop, closeTile: noop, arrange: noop, move: noop, fullScreen: noop, resize: noop, openRoom: noop, openApp: noop, workflow: noop, node: noop, openWorkflow: noop, surface: noop, run: noop }

type KernelNames = Readonly<Record<string, string | undefined>>
const EMPTY_KERNEL_NAMES: KernelNames = {}

function useWorkflowKernelNames(navigator: Navigator, entries: ReturnType<typeof workflowWindows>): KernelNames {
  const cache = useRef<KernelNames>(EMPTY_KERNEL_NAMES)
  const getSnapshot = useCallback((): KernelNames => {
    if (entries.length === 0) return EMPTY_KERNEL_NAMES
    const byId = navigator.kernels.get().byId
    const prev = cache.current
    const next: Record<string, string | undefined> = {}
    let same = true
    let count = 0
    for (const { tab } of entries) {
      const key = String(tab.kernel)
      if (Object.prototype.hasOwnProperty.call(next, key)) continue
      const name = byId[key]?.name
      next[key] = name
      count += 1
      if (same && (!Object.prototype.hasOwnProperty.call(prev, key) || prev[key] !== name)) same = false
    }
    if (same && Object.keys(prev).length === count) return prev
    cache.current = next
    return next
  }, [navigator, entries])
  return useSyncExternalStore(navigator.kernels.subscribe, getSnapshot)
}

export const WorkflowWindows = memo(function WorkflowWindows({ state, navigator, choose, newWorkflow, close }: {
  readonly state: ShellState; readonly navigator: Navigator
  readonly choose: (deskId: string, windowId: string, tabId: string) => void
  readonly newWorkflow: () => void; readonly close: () => void
}) {
  useEffect(() => { void import("../overview-styles.js").then(module => installOverviewStyles(module.overviewStyles)) }, [])
  const compact = useCompact()
  const grid = useRef<HTMLDivElement | null>(null)
  useFastTouchTap(grid, compact, ".window-card", ".overview-sheet")
  const entries = useMemo(() => workflowWindows(state), [state])
  const kernelNames = useWorkflowKernelNames(navigator, entries)
  return <Overlay label="Workflows" className="overview-sheet service-overview-sheet" layer="window-list-overlay service-window-overview" deferFocus={compact ? "after-transition" : false} onClose={close}>
    <div ref={grid} className="overview-grid">
      {entries.length ? entries.map(({ desk, frame, tab }) => {
        const focused = desk.id === state.activeDeskId && desk.focusedWindowId === frame.id && (frame.activeTabId ?? frame.id) === tab.id
        return <div role="button" tabIndex={0} key={`${desk.id}:${frame.id}:${tab.id}`} className={`window-card${frame.minimized ? " minimized" : ""}${focused ? " focused" : ""}`} data-overview-window={frame.id} data-overview-tab={tab.id} data-overview-desk={desk.id} aria-label={`Open ${String(tab.title)} on ${deskName(state, desk)}`} onClick={() => choose(desk.id, frame.id, tab.id)} onKeyDown={event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); choose(desk.id, frame.id, tab.id) } }}>
          <div className="window-card-preview workflow"><div className="window-preview-surface" inert>{awaitsWorkflowRoom(tab) ? <div className="workflow-stage workflow-stage-empty" /> : <RoomWindow deskActive={false} navigator={navigator} tab={{ ...tab, id: `preview:${tab.id}` }} focused={false} onTarget={noop} onClose={noop} onRenamed={noop} storage={null} principal={null} roomBrowser={undefined} views={previewViews} />}</div></div>
          <span className="window-card-title"><strong>{String(tab.title)}</strong><small className="window-status">{frame.minimized ? "Minimized" : focused ? "Focused" : "Open"}</small></span>
          <small>{deskName(state, desk)} · {String(kernelNames[String(tab.kernel)] ?? tab.kernelName ?? tab.kernel ?? "")}</small>
        </div>
      }) : <div className="overview-empty">No workflow windows.</div>}
      <ActionControl action="workflow.new"><OpenArea className="window-card new-window-card" data-overview-new="workflow" onClick={newWorkflow}><Icon name="plus" /><strong>New workflow</strong></OpenArea></ActionControl>
    </div>
  </Overlay>
})
