// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { ToolbarButton } from "../design-system/ToolbarButton.js"
import { SheetRow } from "../design-system/SheetRow.js"
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react"
import { createPortal } from "react-dom"
import {
  accessModeChoices,
  accessModeConfig,
  accessModeLabel,
  accessModeOf,
  agentMoveChoices,
  cancelMoveChoice,
  executionRouteView,
  formatServiceTierLabel,
  kernelEntrySupportsServiceTier,
  launchCatalogScopeKey,
  launchOf,
  modelIdForBackend,
  normalizeBackendProviderId,
  profileChoices,
  providerExecutionModeOptions,
  providerModelChoices,
  resolveNewRoom,
  retryMoveChoice,
  selectConfiguredModel,
  serviceTierChoices,
  type AccessMode,
  type AgentRef,
  type AgentUsageSnapshot,
  type BackendProviderId,
  type KernelId,
  type KernelLaunch,
  type Navigator,
  type NewRoomPicks,
  type ProviderModelChoice,
} from "@chariox/terminal-domain"
import { accessModeIcon, hasNamedProvider, type AgentSettings } from "./agent-settings.js"
import { useBackdropDismiss } from "./dismiss-gesture.js"
import { ensureHeadStyle, warmHeadStyle } from "./head-style.js"
import { Icon } from "./icon.js"
import { LiveKernelStatus, useKernelRoster } from "./kernel-status.js"
import { pickNewRoomOption } from "./new-room-selection.js"
import { leaveMoving } from "./phone-leave.js"
import { usePhoneOverlay } from "./phone-overlay.js"
import { createSheetDrag } from "./phone-sheet-drag.js"
import { usePhoneScreenBack } from "./use-phone-screen-back.js"
import { ProviderIcon } from "./provider-icon.js"
import { reportUiError } from "./ui-error.js"
import { useFastTouchTap } from "./use-fast-touch-tap.js"
import { useProviderRegistry } from "./use-provider-registry.js"
import { useStillLoading } from "./loading-patience.js"
import { useWorkspaceDirectories } from "./use-workspace-directories.js"

const createDirectory = "create-directory"
const baseName = (path: string) => path.replace(/\/+$/, "").split("/").filter(Boolean).at(-1) ?? path

interface PhoneSheetChoice {
  readonly value: string
  readonly label: string
  readonly caption?: string
  readonly selected: boolean
  readonly disabled?: boolean
  readonly icon?: string
  readonly kernelId?: string
}

interface PhoneSheetWorkspaceEditor {
  readonly navigator: Navigator
  readonly kernelId: KernelId
  readonly currentPath: string
  readonly onSelect: (path: string, create: boolean) => void
}

interface PhoneSheetSettingRow {
  readonly key: "effort" | "serviceTier" | "access" | "machine" | "workspace" | "worktree" | "account" | "runtime"
  readonly group: "primary" | "context"
  readonly label: string
  readonly value: string
  readonly disabled?: boolean
  readonly choices?: readonly PhoneSheetChoice[]
  readonly onChoose?: (value: string) => void
  readonly onAction?: () => void
  readonly onOpen?: () => void
  readonly footerAction?: {
    readonly action: string
    readonly icon?: string
    readonly label: string
    readonly caption?: string
    readonly onClick: () => void
  }
  readonly workspaceEditor?: PhoneSheetWorkspaceEditor
}

export type PhoneModelSheetProps =
  | {
      readonly mode: "room"
      readonly host: HTMLElement | null
      readonly navigator: Navigator
      readonly agent: AgentRef
      readonly settings: AgentSettings
      readonly kernelName: string
      readonly route?: AgentUsageSnapshot["route"]
      readonly workspaceLocation?: { readonly kind: "branch" | "directory"; readonly label: string }
      readonly working: boolean
      readonly assistantMode?: boolean
      readonly onClose: () => void
    }
  | {
      readonly mode: "newRoom"
      readonly host: HTMLElement | null
      readonly navigator: Navigator
      readonly kernel: KernelId | null
      readonly selection: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }
      readonly change: (selection: { readonly kernel: KernelId | null; readonly picks: NewRoomPicks }) => void
      readonly picked: (kernel: KernelId, picks: NewRoomPicks, field?: "workspace" | "worktree" | "model" | "account" | "variant" | "access" | "serviceTier") => void
      readonly openNewRoom: () => void
      readonly assistantMode?: boolean
      readonly onClose: () => void
    }

export const phoneModelSheetStyles = `
.terminal-os .phone-model-sheet-scrim {
  position: fixed;
  inset: 0;
  z-index: var(--z-sheet);
  display: flex;
  align-items: flex-end;
  justify-content: center;
  background: transparent;
  isolation: isolate;
}
.terminal-os .phone-model-sheet-scrim:not([style*="height"]),
.terminal-os .shell[data-inapp-keyboard="true"] > .phone-model-sheet-scrim {
  box-sizing: border-box;
  padding-bottom: var(--phone-keyboard-inset, 0px);
}
.terminal-os .phone-model-sheet-backdrop {
  position: absolute;
  inset: 0;
  pointer-events: none;
  background: var(--sheet-shade);
  transform: translateZ(0);
  contain: strict;
}
.terminal-os .phone-model-sheet {
  position: relative;
  flex: none;
  width: calc(100% + var(--px) * 2);
  max-width: calc(var(--px) * 540);
  max-height: min(84dvh, 92%);
  display: flex;
  flex-direction: column;
  padding: calc(var(--px) * 10) calc(var(--px) * 16) max(calc(var(--px) * 18), env(safe-area-inset-bottom));
  /* The same width all around, or each picture of the sheet takes extra drawing passes; the sides stand just outside the screen. */
  border: var(--rule);
  border-bottom-color: transparent !important;
  border-radius: calc(var(--px) * 24) calc(var(--px) * 24) 0 0;
  background: var(--paper);
  color: var(--ink);
  box-shadow: var(--window-shadow);
  outline: 0;
  transform: translateZ(0);
  contain: layout style paint;
}
.terminal-os .phone-model-sheet-grabber {
  width: calc(var(--px) * 36);
  height: calc(var(--px) * 4);
  margin: 0 auto calc(var(--px) * 12);
  border-radius: calc(var(--px) * 999);
  background: color-mix(in srgb, var(--muted) 42%, transparent);
  flex: 0 0 auto;
  touch-action: none;
}
.terminal-os .phone-model-sheet-header {
  display: grid;
  grid-template-columns: calc(var(--px) * 36) minmax(0, 1fr) calc(var(--px) * 36);
  align-items: center;
  gap: calc(var(--px) * 8);
  margin-bottom: calc(var(--px) * 14);
  flex: 0 0 auto;
  touch-action: none;
}
@media (prefers-reduced-motion: no-preference) {
  .terminal-os .phone-model-sheet { --sheet-way: 100%; will-change: transform, opacity; animation: phone-sheet-comes var(--move-duration) cubic-bezier(0.22, 1, 0.36, 1); }
  .terminal-os .phone-model-sheet:not([data-sheet-dragging]) {
    transition: transform var(--move-duration) cubic-bezier(0.22, 1, 0.36, 1);
  }
  .terminal-os .phone-model-sheet-backdrop { will-change: opacity; }
  .terminal-os .phone-model-sheet-backdrop:not([data-sheet-dragging]) {
    transition: opacity var(--move-duration) ease-out;
    @starting-style { opacity: 0; }
  }
  @keyframes phone-model-sheet-stays { from, to { opacity: 1; } }
  @keyframes phone-model-sheet-leaves { to { transform: translate3d(0, 100%, 0); } }
  @keyframes phone-model-shade-leaves { to { opacity: 0; } }
  .terminal-os .phone-model-sheet-scrim[data-leaving] { pointer-events: none; animation: phone-model-sheet-stays var(--move-duration) forwards; }
  .terminal-os .phone-model-sheet-scrim[data-leaving] > .phone-model-sheet { transition: none; animation: phone-model-sheet-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
  .terminal-os .phone-model-sheet-scrim[data-leaving] > .phone-model-sheet-backdrop { transition: none; animation: phone-model-shade-leaves var(--move-duration) cubic-bezier(0.3, 0.2, 0.6, 0.9) forwards; }
}
.terminal-os .phone-model-sheet-close {
  display: grid;
  width: calc(var(--px) * 36);
  height: calc(var(--px) * 36);
  padding: 0;
  place-items: center;
  border: var(--rule);
  border-radius: 50%;
  background: var(--panel);
  color: var(--ink);
  cursor: var(--cursor-pointer);
}
.terminal-os .phone-model-sheet-close:hover,
.terminal-os .phone-model-sheet-close:focus-visible { background: var(--surface-hover); }
.terminal-os .phone-model-sheet-close .icon { width: calc(var(--px) * 16); height: calc(var(--px) * 16); }
.terminal-os .phone-model-sheet-back .icon { transform: rotate(180deg); }
.terminal-os .phone-model-sheet-title {
  margin: 0;
  text-align: center;
  font-weight: 600;
  color: var(--ink);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .phone-model-sheet-body {
  display: flex;
  flex-direction: column;
  gap: calc(var(--px) * 12);
  overflow-y: auto;
  min-height: 0;
}
.terminal-os .phone-model-sheet-group { display: flex; flex-direction: column; gap: var(--density-gap); flex: 0 0 auto; }
.terminal-os .phone-model-sheet-section-label { padding: 0 var(--density-pad-inline); color: var(--muted); font-weight: 500; }
.terminal-os .phone-model-sheet-card {
  display: flex;
  flex-direction: column;
  flex: 0 0 auto;
  border: var(--rule);
  border-radius: calc(var(--px) * 16);
  background: var(--panel);
  overflow: hidden;
}
.terminal-os .phone-model-sheet-row {
  display: flex;
  flex: 0 0 auto;
  width: 100%;
  align-items: center;
  justify-content: space-between;
  gap: calc(var(--px) * 12);
  min-height: calc(var(--px) * 50);
  padding: calc(var(--px) * 11) calc(var(--px) * 16);
  border: 0;
  background: transparent;
  color: var(--ink);
  font: inherit;
  text-align: left;
  cursor: var(--cursor-pointer);
}
.terminal-os .phone-model-sheet-row + .phone-model-sheet-row { border-top: var(--rule); }
.terminal-os .phone-model-sheet-row:hover:not(:disabled),
.terminal-os .phone-model-sheet-row:focus-visible:not(:disabled) { background: var(--surface-hover); }
.terminal-os .phone-model-sheet-row:is(.selected, [aria-checked="true"]) { font-weight: 600 !important; background: var(--surface-selected); color: var(--ink); }
.terminal-os .phone-model-sheet-row:disabled { color: var(--muted); opacity: 0.5; cursor: var(--cursor-default); }
.terminal-os .phone-model-sheet-row-copy { display: flex; flex-direction: column; gap: calc(var(--px) * 2); min-width: 0; flex: 1 1 auto; }
.terminal-os .phone-model-sheet-model-name { display: flex; align-items: center; gap: calc(var(--px) * 7); min-width: 0; }
.terminal-os .phone-model-sheet-model-name strong { font-weight: inherit; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .phone-model-sheet-model-name .provider-icon,
.terminal-os .phone-model-sheet-model-name .icon { width: calc(var(--px) * 15); height: calc(var(--px) * 15); flex: 0 0 auto; }
.terminal-os .phone-model-sheet-caption { font-weight: 400; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .phone-model-sheet-setting-right { display: inline-flex; align-items: center; gap: calc(var(--px) * 6); min-width: 0; max-width: 58%; color: var(--muted); }
.terminal-os .phone-model-sheet-value { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .phone-model-sheet-setting-right .icon { width: calc(var(--px) * 14); height: calc(var(--px) * 14); flex: 0 0 auto; }
.terminal-os .phone-model-sheet-empty { padding: calc(var(--px) * 14) calc(var(--px) * 16); color: var(--muted); }
.terminal-os .phone-model-sheet-empty[data-pending="true"] { animation: pending-value-reveal var(--motion-120) ease calc(var(--ms) * 300) both; }
.terminal-os .phone-model-sheet-failed { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .phone-model-sheet-retry { flex: 0 0 auto; min-height: var(--touch-target); padding: 0 var(--density-pad-inline); border: 0; background: transparent; color: var(--accent); font: inherit; font-weight: 600; white-space: nowrap; cursor: var(--cursor-pointer); }
.terminal-os .phone-model-sheet-input-wrap { display: flex; align-items: center; gap: calc(var(--px) * 8); padding: calc(var(--px) * 10) calc(var(--px) * 14); border-bottom: var(--rule); }
.terminal-os .phone-model-sheet-input-wrap input { flex: 1 1 auto; min-width: 0; border: var(--rule); border-radius: calc(var(--px) * 8); padding: calc(var(--px) * 8) calc(var(--px) * 10); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .phone-model-sheet-input-wrap button { flex: 0 0 auto; height: calc(var(--px) * 34); padding: 0 calc(var(--px) * 12); border: 0; border-radius: calc(var(--px) * 8); background: var(--pink); color: var(--on-accent); font: inherit; font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .phone-model-sheet-input-wrap button:disabled { opacity: 0.45; cursor: var(--cursor-default); }
`

function modelCaption(choice: ProviderModelChoice): string | null {
  if (choice.serviceLabel) return choice.groupLabel || choice.serviceLabel
  return null
}

const WorkspaceSubView = memo(function WorkspaceSubView({ editor, onDone }: { readonly editor: PhoneSheetWorkspaceEditor; readonly onDone: () => void }) {
  const [typed, setTyped] = useState(editor.currentPath)
  const { directories, status } = useWorkspaceDirectories(editor.navigator, editor.kernelId, typed, true, "phone-sheet.workspace")
  const path = typed.trim()
  const checked = status?.kernel === editor.kernelId && status.path === typed
  const options = [...new Set(directories.filter(Boolean))]
  const canCreate = Boolean(checked && !status.exists && path)
  const canApply = Boolean(path && checked && status.exists)
  const apply = (nextPath: string, create: boolean) => {
    editor.onSelect(nextPath, create)
    onDone()
  }
  return (
    <div className="phone-model-sheet-card">
      <div className="phone-model-sheet-input-wrap">
        <input
          type="text"
          aria-label="Workspace path"
          value={typed}
          onChange={event => setTyped(event.currentTarget.value)}
          onKeyDown={event => {
            if (event.key === "Enter" && canApply) {
              event.preventDefault()
              apply(path, false)
            }
          }}
        />
        <button type="button" disabled={!canApply && !canCreate} onClick={() => apply(path, canCreate && !canApply)}>
          {canCreate && !canApply ? "Create" : "Use"}
        </button>
      </div>
      {canCreate || options.length > 0 ? (
        <div role="menu" aria-label="Workspace directories">
          {canCreate ? (
            <SheetRow role="menuitem" data-sheet-choice={createDirectory} onClick={() => apply(path, true)}>
              <span className="phone-model-sheet-row-copy">
                <span className="phone-model-sheet-model-name"><Icon name="folder" /><strong>{`Create directory: ${path}`}</strong></span>
              </span>
            </SheetRow>
          ) : null}
          {options.map(option => (
            <SheetRow key={option} role="menuitemradio" className={`${option === editor.currentPath ? " selected" : ""}`} data-sheet-choice={option} aria-checked={option === editor.currentPath} onClick={() => apply(option, false)}>
              <span className="phone-model-sheet-row-copy">
                <span className="phone-model-sheet-model-name"><Icon name="folder" /><strong>{option}</strong></span>
              </span>
            </SheetRow>
          ))}
        </div>
      ) : null}
    </div>
  )
})

const SheetBody = memo(function SheetBody({
  host,
  navigator,
  launch,
  selectedProvider,
  selectedAccount,
  selectedModel,
  workerKernelId,
  settings,
  onChooseModel,
  onRetry,
  onClose,
}: {
  readonly host: HTMLElement | null
  readonly navigator: Navigator
  readonly launch: KernelLaunch
  readonly selectedProvider: string
  readonly selectedAccount?: string
  readonly selectedModel: string
  readonly workerKernelId?: string
  readonly settings: readonly PhoneSheetSettingRow[]
  readonly onChooseModel: (choice: { readonly provider: BackendProviderId; readonly model: string; readonly catalogId: string }) => void
  readonly onRetry?: () => void
  readonly onClose: () => void
}) {
  const providerRegistry = useProviderRegistry()
  const [retrySeq, setRetrySeq] = useState(0)
  const catalogFailed = Boolean(launch.catalog === null && launch.catalogProblem)
  const catalogLoading = useStillLoading(launch.catalog === null && !catalogFailed, `${selectedProvider}:${workerKernelId ?? ""}:${retrySeq}`)
  const handleRetry = () => {
    setRetrySeq(n => n + 1)
    onRetry?.()
  }
  const [subKey, setSubKey] = useState<PhoneSheetSettingRow["key"] | null>(null)
  const scrimRef = useRef<HTMLDivElement>(null)
  const backdropRef = useRef<HTMLDivElement>(null)
  const sheetRef = useRef<HTMLDivElement>(null)
  const choices = useMemo(
    () => providerModelChoices(launch, { provider: selectedProvider, accountProfile: selectedAccount, model: selectedModel, workerKernelId }),
    [launch, selectedProvider, selectedAccount, selectedModel, workerKernelId, providerRegistry],
  )
  const groups = useMemo(() => {
    const grouped: { readonly key: string; readonly label: string; readonly serviceLabel?: string; readonly items: ProviderModelChoice[] }[] = []
    for (const item of choices) {
      const existing = grouped.find(group => group.key === item.groupKey)
      if (existing) existing.items.push(item)
      else grouped.push({ key: item.groupKey, label: item.groupLabel, ...(item.serviceLabel ? { serviceLabel: item.serviceLabel } : {}), items: [item] })
    }
    return grouped
  }, [choices])
  const selectedBackend = normalizeBackendProviderId(selectedProvider)
  const activeSetting = subKey ? settings.find(item => item.key === subKey) ?? null : null
  const primarySettings = settings.filter(item => item.group === "primary")
  const contextSettings = settings.filter(item => item.group === "context")

  const onCloseRef = useRef(onClose)
  onCloseRef.current = onClose
  const dragRef = useRef<ReturnType<typeof createSheetDrag> | null>(null)
  if (!dragRef.current) {
    dragRef.current = createSheetDrag(
      () => ({ sheet: sheetRef.current, scrim: backdropRef.current }),
      () => onCloseRef.current(),
    )
  }
  useEffect(() => () => dragRef.current?.cancel(), [])

  useEffect(() => {
    const sheet = sheetRef.current
    if (!sheet) return
    const active = sheet.ownerDocument.activeElement
    // Keep a focused prompt textarea alive on initial open so Wayland/mobile OSKs stay open instead of collapsing and resizing the viewport.
    // Hide its blinking caret behind the modal so caret ticks do not trigger extra GPU frames while the sheet is open.
    if (subKey === null && active?.matches?.("[data-prompt-input]")) {
      const prompt = active as HTMLElement
      const prevCaret = prompt.style.caretColor
      prompt.style.caretColor = "transparent"
      return () => { prompt.style.caretColor = prevCaret }
    }
    sheet.focus({ preventScroll: true })
  }, [subKey])

  const hasSubRef = useRef(Boolean(activeSetting))
  hasSubRef.current = Boolean(activeSetting)
  useEffect(() => {
    const doc = sheetRef.current?.ownerDocument
    if (!doc) return
    const blocksPrompt = (target: EventTarget | null) =>
      target instanceof doc.defaultView!.Element && !sheetRef.current?.contains(target) && target.matches("[data-prompt-input]")
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault()
        event.stopPropagation()
        if (hasSubRef.current) setSubKey(null)
        else onCloseRef.current()
        return
      }
      if (blocksPrompt(event.target)) {
        event.preventDefault()
        event.stopImmediatePropagation()
      }
    }
    const onBeforeInput = (event: Event) => {
      if (blocksPrompt(event.target)) {
        event.preventDefault()
        event.stopImmediatePropagation()
      }
    }
    doc.addEventListener("keydown", onKeyDown, true)
    doc.addEventListener("beforeinput", onBeforeInput, true)
    return () => {
      doc.removeEventListener("keydown", onKeyDown, true)
      doc.removeEventListener("beforeinput", onBeforeInput, true)
    }
  }, [])

  const openSetting = (row: PhoneSheetSettingRow) => {
    if (row.disabled) return
    if (row.onAction) {
      onClose()
      row.onAction()
      return
    }
    row.onOpen?.()
    setSubKey(row.key)
  }

  const target = host ?? (typeof document !== "undefined" ? document.body : null)
  usePhoneOverlay(() => target, Boolean(target), onClose)
  usePhoneScreenBack(activeSetting ? () => setSubKey(null) : onClose)
  useFastTouchTap(sheetRef, Boolean(target), ".phone-model-sheet-row, .phone-model-sheet-close", ".phone-model-sheet-body")
  useLayoutEffect(() => {
    ensureHeadStyle(target?.ownerDocument, "phone-model-sheet", phoneModelSheetStyles)
  }, [target])

  // Before the fit below lets go of the scrim's size: on its way out the sheet keeps the place it had.
  useLayoutEffect(() => {
    const scrim = scrimRef.current, sheet = sheetRef.current
    if (!scrim || !sheet) return
    return () => {
      const place = scrim.getAttribute("style"), body = sheet.querySelector<HTMLElement>(".phone-model-sheet-body")
      if (sheet.dataset.sheetGone !== undefined) { delete sheet.dataset.sheetGone; return }
      leaveMoving(scrim, { ...(body ? { scroller: body } : {}), dress: () => { if (place) scrim.setAttribute("style", place); return () => {} } })
    }
  }, [target])

  // Size the fixed scrim directly to the visual viewport so the bottom-aligned sheet (and its workspace path input) stays above
  // the on-screen keyboard under both resizes-visual and kiosk resizes-content (where .shell has contain: layout and .terminal-os
  // stays locked at its pre-keyboard height). Skip redundant Frame-1 inline writes only when the actual containing block matches
  // the visible area (Row 1394).
  useLayoutEffect(() => {
    const scrim = scrimRef.current
    const view = scrim?.ownerDocument.defaultView, viewport = view?.visualViewport
    if (!scrim || !view || !viewport) return
    const hostEl = scrim.closest<HTMLElement>(".terminal-os")
    const shellEl = scrim.closest<HTMLElement>(".shell")
    const containingBlock = shellEl ?? hostEl
    let baselineWidth = view.innerWidth
    let baselineHeight = view.innerHeight
    let fitted = false
    let lastTop = ""
    let lastHeight = ""
    const clear = () => {
      if (!fitted) return
      fitted = false
      lastTop = ""
      lastHeight = ""
      scrim.style.removeProperty("top")
      scrim.style.removeProperty("bottom")
      scrim.style.removeProperty("height")
    }
    const fit = () => {
      if (scrim.ownerDocument.hidden) return
      if (view.innerWidth !== baselineWidth) {
        baselineWidth = view.innerWidth
        baselineHeight = view.innerHeight
      } else if (view.innerHeight > baselineHeight) {
        baselineHeight = view.innerHeight
      }
      const inlineStatus = hostEl?.style.getPropertyValue("--phone-status-height")
      const status = parseFloat(inlineStatus || (hostEl ? "" : view.getComputedStyle(scrim).getPropertyValue("--phone-status-height"))) || 0
      const top = shellEl ? Math.max(0, viewport.offsetTop - status) : Math.max(status, viewport.offsetTop)
      const height = Math.max(0, viewport.height - Math.max(0, status - viewport.offsetTop))
      const expectedBlockHeight = shellEl ? height : viewport.height
      const heldHostHeight = parseFloat(hostEl?.style.height || "") || 0
      const blockHeight = containingBlock ? containingBlock.getBoundingClientRect().height : 0
      const hostHeldMismatch = heldHostHeight > 0 && Math.abs(heldHostHeight - viewport.height) > 1
      const blockMismatch = blockHeight > 0 && Math.abs(blockHeight - expectedBlockHeight) > 1
      const viewportShrunk = view.innerHeight < baselineHeight - 1
      const statusCoveredByCss = status === 0 || shellEl !== null || hostEl?.getAttribute("data-phone-status-bar") === "true"
      if (
        viewport.offsetTop <= 0
        && Math.abs(viewport.height - view.innerHeight) <= 1
        && !hostHeldMismatch
        && !blockMismatch
        && !viewportShrunk
        && statusCoveredByCss
      ) {
        clear()
        return
      }
      const nextTop = top + "px"
      const nextHeight = height + "px"
      if (!fitted || nextTop !== lastTop) { lastTop = nextTop; scrim.style.top = nextTop }
      if (!fitted) scrim.style.bottom = "auto"
      if (!fitted || nextHeight !== lastHeight) { lastHeight = nextHeight; scrim.style.height = nextHeight }
      fitted = true
    }
    const onVisibilityChange = () => {
      if (!scrim.ownerDocument.hidden) fit()
    }
    fit()
    viewport.addEventListener("resize", fit)
    viewport.addEventListener("scroll", fit, { passive: true })
    view.addEventListener("resize", fit)
    scrim.ownerDocument.addEventListener("visibilitychange", onVisibilityChange)
    return () => {
      viewport.removeEventListener("resize", fit)
      viewport.removeEventListener("scroll", fit)
      view.removeEventListener("resize", fit)
      scrim.ownerDocument.removeEventListener("visibilitychange", onVisibilityChange)
      clear()
    }
  }, [target])

  const backdropDismiss = useBackdropDismiss(onClose)

  if (!target) return null

  return createPortal(
    <div
      ref={scrimRef}
      className="phone-model-sheet-scrim"
      data-phone-model-sheet-scrim
      {...backdropDismiss}
    >
        <div ref={backdropRef} className="phone-model-sheet-backdrop" aria-hidden="true" />
        <div
          ref={sheetRef}
          className="phone-model-sheet"
          role="dialog"
          aria-modal="true"
          aria-label={activeSetting ? activeSetting.label : "Select model"}
          tabIndex={-1}
        >
          <div
            className="phone-model-sheet-grabber"
            aria-hidden="true"
            onPointerDown={dragRef.current.onPointerDown}
            onPointerMove={dragRef.current.onPointerMove}
            onPointerUp={dragRef.current.onPointerUp}
            onPointerCancel={dragRef.current.onPointerCancel}
            onLostPointerCapture={dragRef.current.onLostPointerCapture}
          />
          <div
            className="phone-model-sheet-header"
            onPointerDown={dragRef.current.onPointerDown}
            onPointerMove={dragRef.current.onPointerMove}
            onPointerUp={dragRef.current.onPointerUp}
            onPointerCancel={dragRef.current.onPointerCancel}
            onLostPointerCapture={dragRef.current.onLostPointerCapture}
          >
            {activeSetting ? (
              <ToolbarButton className="phone-model-sheet-close phone-model-sheet-back" data-action="back-phone-model-sheet" label="Back" onClick={() => setSubKey(null)}>
                <Icon name="chevron" />
              </ToolbarButton>
            ) : (
              <ToolbarButton className="phone-model-sheet-close" data-action="close-phone-model-sheet" label="Close" onClick={onClose}>
                <Icon name="close" />
              </ToolbarButton>
            )}
            <span className="phone-model-sheet-title">{activeSetting ? activeSetting.label : "Select model"}</span>
            <span aria-hidden="true" />
          </div>

          <div className="phone-model-sheet-body">
            {activeSetting ? (
              activeSetting.workspaceEditor ? (
                <WorkspaceSubView editor={activeSetting.workspaceEditor} onDone={() => setSubKey(null)} />
              ) : (
                <div className="phone-model-sheet-card" role="menu" aria-label={activeSetting.label}>
                  {!activeSetting.choices?.length && !activeSetting.footerAction ? (
                    <span className="phone-model-sheet-empty">No options available</span>
                  ) : (
                    <>
                      {activeSetting.choices?.map(option => (
                        <SheetRow
                          key={option.value}
                          role="menuitemradio"
                          aria-checked={option.selected}
                          data-sheet-choice={option.value}
                          className={`${option.selected ? " selected" : ""}`}
                          disabled={option.disabled}
                          onClick={() => {
                            activeSetting.onChoose?.(option.value)
                            setSubKey(null)
                          }}
                        >
                          <span className="phone-model-sheet-row-copy">
                            <span className="phone-model-sheet-model-name">
                              {option.kernelId ? <LiveKernelStatus kernelsStore={navigator.kernels} id={option.kernelId} /> : null}
                              {option.icon ? <Icon name={option.icon} /> : null}
                              <strong>{option.label}</strong>
                            </span>
                            {option.caption ? <small className="phone-model-sheet-caption">{option.caption}</small> : null}
                          </span>
                        </SheetRow>
                      ))}
                      {activeSetting.footerAction ? (
                        <SheetRow
                          role="menuitem"
                          data-action={activeSetting.footerAction.action}
                          onClick={activeSetting.footerAction.onClick}
                        >
                          <span className="phone-model-sheet-row-copy">
                            <span className="phone-model-sheet-model-name">
                              {activeSetting.footerAction.icon ? <Icon name={activeSetting.footerAction.icon} /> : null}
                              <strong>{activeSetting.footerAction.label}</strong>
                            </span>
                            {activeSetting.footerAction.caption ? <small className="phone-model-sheet-caption">{activeSetting.footerAction.caption}</small> : null}
                          </span>
                        </SheetRow>
                      ) : null}
                    </>
                  )}
                </div>
              )
            ) : (
              <>
                {groups.length === 0 ? (
                  <div className="phone-model-sheet-card" role="menu" aria-label="Models">
                    {launch.catalog === null ? (
                      catalogFailed || !catalogLoading ? (
                        <span className="phone-model-sheet-empty phone-model-sheet-failed" role="status" data-launch-catalog-failed={catalogFailed ? "true" : undefined} data-launch-catalog-stalled={!catalogFailed ? "true" : undefined}>
                          <span>{catalogFailed ? "Could not load models." : "Models not ready yet."}</span>
                          {onRetry ? <button type="button" className="phone-model-sheet-retry" data-new-room-retry onClick={handleRetry}>Try again</button> : null}
                        </span>
                      ) : (
                        <span className="phone-model-sheet-empty" data-pending="true" aria-busy="true">Loading models…</span>
                      )
                    ) : (
                      <span className="phone-model-sheet-empty">No models available</span>
                    )}
                  </div>
                ) : (
                  <>
                    {groups.map(group => (
                      <div key={group.key} className="phone-model-sheet-group" role="group" aria-label={group.label}>
                        <div className="phone-model-sheet-section-label choice-section-label">{group.label}</div>
                        <div className="phone-model-sheet-card" role="menu" aria-label={`${group.label} models`}>
                          {group.items.map(choice => {
                            const isSelected = choice.provider === selectedBackend && (choice.model === selectedModel || choice.catalogId === selectedModel)
                            const caption = modelCaption(choice)
                            return (
                              <SheetRow
                                key={choice.key}
                                role="menuitemradio"
                                aria-checked={isSelected}
                                data-sheet-model={choice.model}
                                data-provider={choice.provider}
                                data-service={choice.serviceId}
                                data-catalog-id={choice.catalogId}
                                className={`${isSelected ? " selected" : ""}`}
                                onMouseDown={event => event.preventDefault()}
                                onClick={() => {
                                  onChooseModel({ provider: choice.provider, model: choice.model, catalogId: choice.catalogId })
                                  onClose()
                                }}
                              >
                                <span className="phone-model-sheet-row-copy">
                                  <span className="phone-model-sheet-model-name">
                                    <ProviderIcon provider={choice.provider} />
                                    <strong>{choice.label}</strong>
                                  </span>
                                  {caption ? <small className="phone-model-sheet-caption">{caption}</small> : null}
                                </span>
                              </SheetRow>
                            )
                          })}
                        </div>
                      </div>
                    ))}
                    {launch.catalog === null ? (
                      <div className="phone-model-sheet-card">
                        {catalogFailed || !catalogLoading ? (
                          <span className="phone-model-sheet-empty phone-model-sheet-failed" role="status" data-launch-catalog-failed={catalogFailed ? "true" : undefined} data-launch-catalog-stalled={!catalogFailed ? "true" : undefined}>
                            <span>{catalogFailed ? "Could not load models." : "Models not ready yet."}</span>
                            {onRetry ? <button type="button" className="phone-model-sheet-retry" data-new-room-retry onClick={handleRetry}>Try again</button> : null}
                          </span>
                        ) : (
                          <span className="phone-model-sheet-empty" data-pending="true" aria-busy="true">Loading models…</span>
                        )}
                      </div>
                    ) : null}
                  </>
                )}
                {primarySettings.length > 0 ? (
                  <div className="phone-model-sheet-card">
                    {primarySettings.map(row => (
                      <SheetRow key={row.key} data-sheet-setting={row.key} disabled={row.disabled} onClick={() => openSetting(row)}>
                        <span>{row.label}</span>
                        <span className="phone-model-sheet-setting-right"><span className="phone-model-sheet-value">{row.value}</span><Icon name="chevron" /></span>
                      </SheetRow>
                    ))}
                  </div>
                ) : null}
                {contextSettings.length > 0 ? (
                  <div className="phone-model-sheet-card">
                    {contextSettings.map(row => (
                      <SheetRow key={row.key} data-sheet-setting={row.key} disabled={row.disabled} onClick={() => openSetting(row)}>
                        <span>{row.label}</span>
                        <span className="phone-model-sheet-setting-right"><span className="phone-model-sheet-value">{row.value}</span><Icon name="chevron" /></span>
                      </SheetRow>
                    ))}
                  </div>
                ) : null}
              </>
            )}
          </div>
        </div>
      </div>,
    target,
  )
})

const RoomSheet = memo(function RoomSheet(props: Extract<PhoneModelSheetProps, { readonly mode: "room" }>) {
  const { navigator, agent, settings, kernelName, route, workspaceLocation, working, host, onClose } = props
  useProviderRegistry()
  const kernels = useKernelRoster(navigator.kernels)
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), agent.kernelId),
  )
  const config = settings.config
  if (!config) return null
  const executesOn = config.workerKernelId ?? null
  const executionRoute = route ?? (executesOn ? { target: kernels.byId[executesOn]?.name ?? executesOn, target_kernel_id: executesOn, via: kernelName, via_kernel_id: agent.kernelId } : undefined)
  const routeView = executionRouteView(kernels, executionRoute, kernelName, agent.kernelId)
  const move = config.move ?? null
  const kChoices = agentMoveChoices({ kernels, homeKernelId: agent.kernelId, homeName: kernelName, executesOn, provider: config.provider, move })
  const chooseKernel = (value: string) => {
    if (value === cancelMoveChoice) { void navigator.prompts.cancelMove(agent).catch(error => reportUiError("agent-move.cancel", error)); return }
    if (value === kChoices.selected) return
    const destination = value === retryMoveChoice ? move?.destination ?? null : value === agent.kernelId ? null : value as KernelId
    void navigator.prompts.moveAgent(agent, destination).catch(error => reportUiError("agent-move", error))
  }
  const workspace = config.workspaceId ?? (workspaceLocation?.kind === "directory" ? workspaceLocation.label : null)
  const trees = workspace ? launch.workspaceWorktrees?.[workspace] : undefined
  const currentTree = trees?.list.find(tree => tree.path === config.worktree)
  const repository = trees ? trees.list.length > 0 : workspaceLocation?.kind === "branch"
  const branch = !repository ? null : workspaceLocation?.kind === "branch" ? workspaceLocation.label : currentTree?.branch || currentTree?.label || null
  const access = accessModeOf(config.mode, config.permission)

  const rows: PhoneSheetSettingRow[] = []
  if (hasNamedProvider(config.provider)) {
    const effortChoices = profileChoices(settings.launch, config, "effort")
    if (effortChoices.length > 0 || config.effort) {
      rows.push({
        key: "effort",
        group: "primary",
        label: "Effort",
        value: config.effort || "Default",
        choices: effortChoices.map(choice => ({ value: choice.value, label: choice.label, selected: choice.value === config.effort || choice.label === config.effort })),
        onChoose: value => { void settings.chooseField("effort", value) },
      })
    }
    const activeCustomTier = config.serviceTier && config.serviceTier !== "standard" ? config.serviceTier : ""
    const advertisedTiers = settings.supportsServiceTier && config.model
      ? serviceTierChoices(settings.launch, { provider: config.provider, accountProfile: config.accountProfile, model: config.model, workerKernelId: config.workerKernelId })
      : []
    const tiers = activeCustomTier && !advertisedTiers.some(tier => tier.id === activeCustomTier)
      ? [...advertisedTiers, { id: activeCustomTier, name: formatServiceTierLabel(advertisedTiers, activeCustomTier), description: settings.supportsServiceTier ? "" : "This machine needs an update before speed tiers can be set" }]
      : advertisedTiers
    if (tiers.length > 0 || activeCustomTier) {
      rows.push({
        key: "serviceTier",
        group: "primary",
        label: "Speed",
        value: activeCustomTier ? formatServiceTierLabel(tiers, activeCustomTier) : "Standard",
        choices: [
          { value: "standard", label: "Standard", caption: "Standard speed", selected: !activeCustomTier },
          ...tiers.map(tier => ({ value: tier.id, label: tier.name, caption: tier.description || undefined, icon: "bolt", selected: config.serviceTier === tier.id, disabled: !settings.supportsServiceTier })),
        ],
        onChoose: tierId => { void settings.chooseServiceTier(tierId) },
      })
    }
  }
  rows.push({
    key: "access",
    group: "primary",
    label: "Access",
    value: accessModeLabel(access),
    choices: accessModeChoices.map(choice => ({ value: choice.value, label: choice.label, icon: accessModeIcon(choice.value as AccessMode), selected: choice.value === access })),
    onChoose: value => { void settings.chooseField("access", value) },
  })
  rows.push({
    key: "machine",
    group: "context",
    label: "Machine",
    value: routeView.target,
    choices: kChoices.choices.map(choice => ({
      value: choice.value,
      label: choice.label,
      caption: choice.unavailable,
      selected: choice.value === kChoices.selected,
      disabled: Boolean(choice.unavailable),
      kernelId: kernels.byId[choice.value] ? choice.value : undefined,
    })),
    onChoose: chooseKernel,
  })
  if (workspace) {
    rows.push({
      key: "workspace",
      group: "context",
      label: "Workspace",
      value: baseName(workspace),
      disabled: working,
      workspaceEditor: {
        navigator,
        kernelId: agent.kernelId,
        currentPath: workspace,
        onSelect: (to, create) => {
          if (to === workspace && !create) return
          void navigator.prompts.setWorkspace(agent, to, create).catch(error => reportUiError("prompt-workspace.move", error))
        },
      },
    })
  }
  if (branch) {
    const worktreeChoices = profileChoices(settings.launch, config, "worktree")
    rows.push({
      key: "worktree",
      group: "context",
      label: "Worktree",
      value: branch,
      disabled: working || !config.worktree,
      onOpen: () => settings.warm("worktree"),
      choices: worktreeChoices.map(choice => ({ value: choice.value, label: choice.label, selected: choice.value === config.worktree || choice.label === branch })),
      onChoose: value => { void settings.chooseField("worktree", value) },
    })
  }
  if (hasNamedProvider(config.provider)) {
    const accountChoices = profileChoices(settings.launch, config, "account")
    rows.push({
      key: "account",
      group: "context",
      label: "Account",
      value: settings.label("account") ?? config.accountProfile,
      choices: accountChoices.map(choice => ({ value: choice.value, label: choice.label, selected: choice.value === config.accountProfile || choice.label === settings.label("account") })),
      onChoose: value => { void settings.chooseField("account", value) },
    })
    const baseCatalog = config.workerKernelId
      ? settings.launch.accountCatalogs?.[launchCatalogScopeKey({ provider: "", account: "", workerKernelId: config.workerKernelId })]?.catalog ?? null
      : settings.launch.catalog?.catalog ?? null
    const modeOptions = providerExecutionModeOptions(baseCatalog, config.provider)
    if (modeOptions.length > 1) {
      const activeBackend = normalizeBackendProviderId(config.provider)
      const currentMode = modeOptions.find(mode => mode.id === activeBackend) ?? modeOptions[0]!
      rows.push({
        key: "runtime",
        group: "context",
        label: "Execution mode",
        value: currentMode.label,
        choices: modeOptions.map(mode => ({ value: mode.id, label: mode.label, caption: mode.caption, selected: mode.id === activeBackend })),
        onChoose: value => { void settings.chooseExecutionMode(value) },
      })
    }
  }

  return (
    <SheetBody
      host={host}
      navigator={navigator}
      launch={settings.launch}
      selectedProvider={config.provider}
      selectedAccount={config.accountProfile}
      selectedModel={config.model}
      workerKernelId={config.workerKernelId}
      settings={props.assistantMode ? rows.filter(row => row.key === "account" || row.key === "runtime") : rows}
      onChooseModel={choice => { void settings.chooseModel(choice) }}
      onRetry={settings.retryCatalog}
      onClose={onClose}
    />
  )
})

const NewRoomSheet = memo(function NewRoomSheet(props: Extract<PhoneModelSheetProps, { readonly mode: "newRoom" }>) {
  const { navigator, kernel, selection, change, picked, openNewRoom, host, onClose } = props
  const present = useSyncExternalStore(
    navigator.kernels.subscribe,
    () => (kernel ? navigator.kernels.get().byId[kernel] : undefined),
  )
  const launch = useSyncExternalStore(
    navigator.launch.subscribe,
    () => launchOf(navigator.launch.get(), (kernel ?? "") as KernelId),
  )
  const providerRegistry = useProviderRegistry()
  const form = useMemo(() => resolveNewRoom({ kernelId: (kernel ?? "") as KernelId, kernelName: present?.name ?? "", launch, alias: "", picks: selection.picks, now: Date.now() }), [kernel, present?.name, present?.machineName, launch, selection.picks, providerRegistry])
  const provider = form.rows.find(row => row.key === "provider")?.value ?? ""
  const account = form.rows.find(row => row.key === "account")?.value ?? ""
  const modelRow = form.rows.find(row => row.key === "model")!
  const variantRow = form.rows.find(row => row.key === "variant")!
  const modeRow = form.rows.find(row => row.key === "mode")!
  const permissionRow = form.rows.find(row => row.key === "permission")!
  const access = accessModeOf((modeRow.value || "build") as "build" | "plan", (permissionRow.value || "yolo") as "required" | "yolo")
  const supportsServiceTier = kernelEntrySupportsServiceTier(present)
  const activeServiceTier = form.create.ready ? form.create.options.serviceTier ?? "" : selection.picks.serviceTier ?? ""
  const variantOptions = variantRow.options.filter(option => option.value !== "")

  const applyPicks = (picks: NewRoomPicks, field?: "workspace" | "worktree" | "model" | "account" | "variant" | "access" | "serviceTier") => {
    change({ kernel, picks })
    if (kernel) picked(kernel, picks, field)
  }
  const chooseModel = (choice: { readonly provider: BackendProviderId; readonly model: string; readonly catalogId: string }) => {
    const sameProvider = choice.provider === provider
    if (sameProvider && (choice.catalogId === modelRow.value || choice.model === modelRow.value)) return
    applyPicks({ ...selection.picks, provider: choice.provider, account: sameProvider ? selection.picks.account : undefined, model: choice.catalogId, variant: undefined, serviceTier: undefined })
  }
  const chooseServiceTier = (tierId: string) => {
    const nextTier = !supportsServiceTier && tierId === "standard" ? undefined : tierId || undefined
    applyPicks({ ...selection.picks, serviceTier: nextTier }, "serviceTier")
  }

  const rows: PhoneSheetSettingRow[] = []
  if (variantOptions.length > 0 || variantRow.value) {
    rows.push({
      key: "effort",
      group: "primary",
      label: "Effort",
      value: variantRow.value || variantRow.display || "Default",
      choices: variantOptions.map(option => ({ value: option.value, label: option.label, selected: option.value === variantRow.value })),
      onChoose: value => applyPicks(pickNewRoomOption(selection.picks, "variant", value, variantRow.value)),
    })
  }
  const activeCustomTier = activeServiceTier && activeServiceTier !== "standard" ? activeServiceTier : ""
  const advertisedTiers = supportsServiceTier && modelRow.value
    ? serviceTierChoices(launch, { provider, accountProfile: account, model: modelRow.value })
    : []
  const tiers = activeCustomTier && !advertisedTiers.some(tier => tier.id === activeCustomTier)
    ? [...advertisedTiers, { id: activeCustomTier, name: formatServiceTierLabel(advertisedTiers, activeCustomTier), description: supportsServiceTier ? "" : "This machine needs an update before speed tiers can be set" }]
    : advertisedTiers
  const hasServiceTiers = (supportsServiceTier && (tiers.length > 0 || Boolean(activeCustomTier) || Boolean(modelRow.value))) || (!supportsServiceTier && Boolean(activeServiceTier))
  if (hasServiceTiers) {
    rows.push({
      key: "serviceTier",
      group: "primary",
      label: "Speed",
      value: activeServiceTier ? (activeServiceTier === "standard" ? "Standard" : formatServiceTierLabel(tiers, activeServiceTier)) : "Provider default",
      choices: [
        ...(supportsServiceTier ? [{ value: "", label: "Provider default", caption: "Inherit provider default speed", selected: !activeServiceTier }] : []),
        { value: "standard", label: "Standard", caption: "Standard speed", selected: supportsServiceTier ? activeServiceTier === "standard" : !activeCustomTier },
        ...tiers.map(tier => ({ value: tier.id, label: tier.name, caption: tier.description || undefined, icon: "bolt", selected: activeServiceTier === tier.id, disabled: !supportsServiceTier })),
      ],
      onChoose: chooseServiceTier,
    })
  }
  rows.push({
    key: "access",
    group: "primary",
    label: "Access",
    value: accessModeLabel(access),
    choices: accessModeChoices.map(choice => ({ value: choice.value, label: choice.label, icon: accessModeIcon(choice.value as AccessMode), selected: choice.value === access })),
    onChoose: value => { const next = accessModeConfig(value as AccessMode); applyPicks({ ...selection.picks, mode: next.mode, permission: next.permission }) },
  })
  const workspaceRow = form.rows.find(row => row.key === "workspace")!
  rows.push({
    key: "workspace",
    group: "context",
    label: "Workspace",
    value: workspaceRow.display === null ? workspaceRow.label : baseName(workspaceRow.display),
    onAction: openNewRoom,
  })
  const worktreeRow = form.rows.find(row => row.key === "worktree")!
  if (worktreeRow.display === null || worktreeRow.options.length > 0) {
    rows.push({
      key: "worktree",
      group: "context",
      label: "Worktree",
      value: worktreeRow.display === null ? worktreeRow.label : worktreeRow.display,
      disabled: !worktreeRow.options.length,
      choices: worktreeRow.options.map(option => ({ value: option.value, label: option.label, selected: option.value === worktreeRow.value })),
      onChoose: value => applyPicks(pickNewRoomOption(selection.picks, "worktree", value, worktreeRow.value)),
    })
  }
  const accountRow = form.rows.find(row => row.key === "account")!
  if (accountRow.display === null || accountRow.options.length > 0) {
    rows.push({
      key: "account",
      group: "context",
      label: "Account",
      value: accountRow.display === null ? accountRow.label : accountRow.display,
      disabled: !accountRow.options.length,
      choices: accountRow.options.map(option => ({ value: option.value, label: option.label, selected: option.value === accountRow.value })),
      onChoose: value => applyPicks(pickNewRoomOption(selection.picks, "account", value, accountRow.value)),
    })
  }
  const modeOptions = provider ? providerExecutionModeOptions(launch.catalog?.catalog ?? null, provider) : []
  if (modeOptions.length > 1) {
    const activeBackend = normalizeBackendProviderId(provider)
    const currentMode = modeOptions.find(mode => mode.id === activeBackend) ?? modeOptions[0]!
    rows.push({
      key: "runtime",
      group: "context",
      label: "Execution mode",
      value: currentMode.label,
      choices: modeOptions.map(mode => ({ value: mode.id, label: mode.label, caption: mode.caption, selected: mode.id === activeBackend })),
      onChoose: value => {
        if (normalizeBackendProviderId(value) === activeBackend) return
        const scopedCatalog = account ? launch.accountCatalogs?.[launchCatalogScopeKey({ provider: value, account })]?.catalog ?? null : null
        const targetCatalog = scopedCatalog ?? launch.catalog?.catalog ?? null
        const matched = modelRow.value ? selectConfiguredModel(targetCatalog, modelIdForBackend(modelRow.value, provider), value) : null
        applyPicks({ ...selection.picks, provider: value, model: matched?.id, variant: undefined, serviceTier: undefined })
      },
    })
  }

  return (
    <SheetBody
      host={host}
      navigator={navigator}
      launch={launch}
      selectedProvider={provider}
      selectedAccount={account}
      selectedModel={modelRow.value}
      settings={props.assistantMode ? rows.filter(row => row.key === "account" || row.key === "runtime") : rows}
      onChooseModel={chooseModel}
      onRetry={kernel ? () => { navigator.reconnectKernel(kernel); navigator.warmLaunch(kernel, undefined, undefined, { force: true }) } : undefined}
      onClose={onClose}
    />
  )
})

const PhoneModelSheet = memo(function PhoneModelSheet(props: PhoneModelSheetProps) {
  return props.mode === "room" ? <RoomSheet {...props} /> : <NewRoomSheet {...props} />
})

export default PhoneModelSheet

warmHeadStyle("phone-model-sheet", phoneModelSheetStyles)
