// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// One Assistants window: left list of assistants, right single thread reusing Room's AgentPane directly.
// Clicking any assistant switches the entire window to that assistant's thread (no multiple panels).
import { OpenArea } from "../../design-system/OpenArea.js"
import { SettingButton } from "../../design-system/SettingButton.js"
import { ToolbarButton } from "../../design-system/ToolbarButton.js"
import { ActionButton } from "../../design-system/ActionButton.js"
import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties } from "react"
import {
  assistantKey, assistantStatusDot, defaultAssistantOf, formatElapsed, kernelIsListed, roomsOf,
  type KernelId, type Navigator, type OutlineKernel, type PersonAssistantRow, type RoomSession,
} from "@chariox/terminal-domain"
import { filterAssistants, offeredAssistantMachines } from "@chariox/terminal-domain/assistants/assistant-filters"
import { widthFromDrag, type WindowTab } from "@chariox/terminal-os-model"
import { AgentDot } from "../agent-pane.js"
import { Icon } from "../icon.js"
import { KernelStatus, LiveKernelStatus, rowConnectivity } from "../kernel-status.js"
import { useMinuteNow } from "../minute-tick.js"
import { OptionChooser } from "../option-chooser.js"
import { ProviderIcon } from "../provider-icon.js"
import { panelResizeKey, usePanelResize } from "../use-panel-resize.js"
import { useCompact } from "../use-compact.js"
import type { RoomBrowserHost } from "@chariox/ui-web-platform/room-browser-host"
import { assistantKeyKernelId, pendingAssistantStateFromParts } from "../composer-recipient.js"
import { AssistantThread } from "./assistant-thread.js"
import { ensureAssistantsStyles } from "./assistants-styles.js"

ensureAssistantsStyles()
const noopSubscribe = () => () => {}

export interface AssistantsWindowProps {
  readonly tab: WindowTab
  readonly navigator: Navigator
  readonly kernels: readonly OutlineKernel[]
  readonly assistants: readonly PersonAssistantRow[]
  readonly selectedKey: string | null
  readonly focused: boolean
  readonly deskActive?: boolean
  readonly sidePanelOpen?: boolean
  readonly onSelect: (key: string) => void
  readonly onCreate: (machineId: KernelId | null) => void
  readonly onSetDefault: (key: string) => void
  readonly onClearDefault?: (key: string) => void
  readonly onRename?: (key: string, name: string) => void
  readonly onDelete?: (key: string) => void
  /** Optional session lookup for drills/tests before Row 1134 connects live assistant sessions. */
  readonly sessionFor?: (assistant: PersonAssistantRow) => RoomSession | null
  readonly roomBrowser?: RoomBrowserHost
  readonly onOpenBrowserTab?: (kernelId: KernelId, tabId: string) => void
}

const defaultPanelWidth = 224
const minPanelWidth = 156

export const AssistantsWindow = memo(function AssistantsWindow({
  tab, navigator, kernels, assistants, selectedKey, focused, deskActive = true, sidePanelOpen = false,
  onSelect, onCreate, onSetDefault, onClearDefault, onRename, onDelete, sessionFor, roomBrowser, onOpenBrowserTab,
}: AssistantsWindowProps) {
  const shellRef = useRef<HTMLElement | null>(null)
  const filterTrigger = useRef<HTMLButtonElement | null>(null)
  const compact = useCompact()
  const [panelWidth, setPanelWidth] = useState(defaultPanelWidth)
  const defaultPanelVisible = !compact && !sidePanelOpen
  const [panelOverride, setPanelOverride] = useState<{ readonly forSidePanel: boolean; readonly forCompact: boolean; readonly open: boolean } | null>(null)
  const panelVisible = panelOverride && panelOverride.forSidePanel === sidePanelOpen && panelOverride.forCompact === compact
    ? panelOverride.open
    : defaultPanelVisible
  const togglePanel = () => setPanelOverride({ forSidePanel: sidePanelOpen, forCompact: compact, open: !panelVisible })
  const closePhonePanel = () => { if (compact) setPanelOverride({ forSidePanel: sidePanelOpen, forCompact: compact, open: false }) }
  const [machineFilter, setMachineFilter] = useState<string | null>(null)
  const [filterOpen, setFilterOpen] = useState(false)
  const [renamingKey, setRenamingKey] = useState<string | null>(null)
  const [renameDraft, setRenameDraft] = useState("")
  const resizePanel = usePanelResize()

  useLayoutEffect(() => {
    ensureAssistantsStyles(shellRef.current?.ownerDocument)
  }, [])

  const knownMachines = useMemo(
    () => kernels.map(kernel => ({ id: kernel.id, name: kernel.name })),
    [kernels],
  )
  const machineChoices = useMemo(
    () => offeredAssistantMachines(assistants, knownMachines),
    [assistants, knownMachines],
  )
  const activeMachineFilter = machineFilter && machineChoices.some(choice => choice.value === machineFilter)
    ? machineFilter
    : null
  const activeMachineLabel = activeMachineFilter
    ? machineChoices.find(choice => choice.value === activeMachineFilter)?.label ?? activeMachineFilter
    : null

  const visibleAssistants = useMemo(
    () => filterAssistants(assistants, { machineId: activeMachineFilter, query: "" }),
    [assistants, activeMachineFilter],
  )
  const minuteNow = useMinuteNow(panelVisible && visibleAssistants.length > 0)

  const defaultAssistant = useMemo(() => defaultAssistantOf(assistants), [assistants])
  const defaultKey = defaultAssistant ? assistantKey(defaultAssistant) : null

  // Row 1135: the window shows the assistant the person chose. A chosen one that its machine no longer lists is removed (the
  // Prompt bar says so too); nothing takes its place. Opened without a choice, it shows the default and records that choice.
  const selectedAssistant = useMemo(() => {
    if (selectedKey) return assistants.find(row => assistantKey(row) === selectedKey) ?? null
    return defaultAssistantOf(visibleAssistants) ?? defaultAssistant ?? null
  }, [assistants, visibleAssistants, selectedKey, defaultAssistant])
  // Removed: listed here before and gone now, or a restored key whose machine settled without it.
  // A new assistant not listed yet, or a key whose machine is still loading or offline, is not.
  const listedKeys = useRef(new Set<string>())
  for (const row of assistants) listedKeys.current.add(assistantKey(row))
  const unresolvedKey = selectedKey !== null && selectedAssistant === null && !listedKeys.current.has(selectedKey) ? selectedKey : null
  const unresolvedKernelId = unresolvedKey ? assistantKeyKernelId(unresolvedKey) : null
  const unresolvedDirectoryState = useSyncExternalStore(
    unresolvedKey ? (navigator.directoryPhase?.subscribe ?? noopSubscribe) : noopSubscribe,
    () => unresolvedKey ? (navigator.directoryPhase?.get().state ?? "ready") : "",
  )
  const unresolvedKernelState = useSyncExternalStore<"listed" | "unlisted" | "missing" | "">(
    unresolvedKernelId ? (navigator.kernels?.subscribe ?? noopSubscribe) : noopSubscribe,
    () => {
      if (!unresolvedKernelId || !navigator.kernels) return ""
      const entry = navigator.kernels.get().byId[unresolvedKernelId]
      return !entry ? "missing" : kernelIsListed(entry) ? "listed" : "unlisted"
    },
  )
  const unresolvedRoomsPhase = useSyncExternalStore(
    unresolvedKernelId ? (navigator.rooms?.subscribe ?? noopSubscribe) : noopSubscribe,
    () => unresolvedKernelId && navigator.rooms ? roomsOf(navigator.rooms.get(), unresolvedKernelId).phase.state : "",
  )
  const unresolvedGone = unresolvedKey !== null && (
    !unresolvedKernelId
    || (unresolvedKernelState !== "" && pendingAssistantStateFromParts(unresolvedDirectoryState, unresolvedKernelState, unresolvedRoomsPhase) === "gone")
  )
  const selectedRemoved = selectedKey !== null && selectedAssistant === null && (listedKeys.current.has(selectedKey) || unresolvedGone)
  const shownKey = selectedAssistant ? assistantKey(selectedAssistant) : null
  useEffect(() => { if (selectedKey === null && shownKey !== null) onSelect(shownKey) }, [selectedKey, shownKey])

  const selectedKernel = selectedAssistant
    ? kernels.find(kernel => kernel.id === selectedAssistant.kernel_id) ?? null
    : null

  const showWorkspace = !compact || !panelVisible

  return (
    <section
      ref={shellRef}
      className={`room-shell assistants-window${panelVisible ? "" : " assistants-panel-hidden"}`}
      style={panelVisible && !compact ? {
        gridTemplateColumns: `min(${panelWidth}px, calc(100% - 180px)) minmax(0, 1fr)`,
        "--inner-panel-width": `${panelWidth}px`,
      } as CSSProperties : undefined}
      data-assistants-window
      data-assistants-panel-open={panelVisible ? "true" : "false"}
      data-selected-assistant={selectedAssistant ? assistantKey(selectedAssistant) : ""}
      aria-label="Assistants"
    >
      {panelVisible ? (
        <>
          {!compact ? (
            <div
              className="inner-panel-width-splitter"
              role="separator"
              tabIndex={0}
              aria-label="Resize Assistants panel width"
              aria-orientation="vertical"
              aria-valuemin={minPanelWidth}
              aria-valuenow={Math.round(panelWidth)}
              onPointerDown={event => {
                const startPointer = event.clientX
                const maximum = Math.max(minPanelWidth, (shellRef.current?.getBoundingClientRect().width ?? 640) - 220)
                resizePanel(event, moved => setPanelWidth(widthFromDrag({ startWidth: panelWidth, startPointer, currentPointer: moved.clientX, minimum: minPanelWidth, maximum })))
              }}
              onKeyDown={event => {
                const maximum = Math.max(minPanelWidth, (shellRef.current?.getBoundingClientRect().width ?? 640) - 220)
                setPanelWidth(panelResizeKey(event, panelWidth, minPanelWidth, maximum, 10))
              }}
            />
          ) : null}

          <aside className="inner-panel assistants-panel" aria-label="Assistants list">
            <div className="inner-panel-head assistants-panel-head">
              {machineChoices.length > 1 ? (
                <SettingButton
                  ref={filterTrigger}
                  className={`assistants-machine-chip${activeMachineFilter ? " set" : ""}`}
                  data-assistants-window-machine-filter
                  aria-haspopup="menu"
                  aria-expanded={filterOpen}
                  aria-label={activeMachineLabel ? `Filter assistants by machine: ${activeMachineLabel}` : "Filter assistants by machine"}
                  onClick={() => setFilterOpen(open => !open)}
                >
                  <span className="assistants-machine-chip-value">{activeMachineLabel ?? "All machines"}</span>
                  <Icon name="chevron" />
                </SettingButton>
              ) : null}
              {filterOpen && filterTrigger.current ? (
                <OptionChooser
                  anchor={filterTrigger.current}
                  label="Assistant machine"
                  choices={[{ value: "", label: "All machines" }, ...machineChoices]}
                  selected={activeMachineFilter ?? ""}
                  onChoose={value => {
                    setMachineFilter(value || null)
                    setFilterOpen(false)
                  }}
                  onClose={() => setFilterOpen(false)}
                />
              ) : null}
              <span className="inner-panel-head-actions">
                <ToolbarButton
                  data-action="create-assistant"
                  label="New assistant"
                  data-tooltip="New assistant"
                  onClick={() => {
                    onCreate((activeMachineFilter as KernelId | null) ?? selectedAssistant?.kernel_id ?? kernels[0]?.id ?? null)
                    closePhonePanel()
                  }}
                >
                  <Icon name="plus" />
                </ToolbarButton>
                <ToolbarButton
                  data-action="toggle-assistants-panel"
                  data-phone-service-menu={compact ? "" : undefined}
                  data-phone-page-back={compact ? "" : undefined}
                  label="Hide assistants list"
                  aria-pressed="true"
                  data-tooltip="Hide assistants list"
                  onClick={togglePanel}
                >
                  <Icon name="panel" />
                </ToolbarButton>
              </span>
            </div>

            <div className="assistants-panel-list" role="group" aria-label="Assistants">
              {visibleAssistants.length === 0 ? (
                <p className="assistants-panel-empty">
                  {activeMachineLabel ? `No assistants on ${activeMachineLabel}.` : "No assistants yet."}
                </p>
              ) : (
                visibleAssistants.map(row => {
                  const key = assistantKey(row)
                  const active = selectedAssistant !== null && assistantKey(selectedAssistant) === key
                  const isDefault = defaultKey !== null && key === defaultKey
                  const dot = assistantStatusDot(row)
                  const settled = row.last_active_ms
                  return (
                    <OpenArea
                      key={key}
                      className={`assistant-window-row${active ? " selected" : ""}`}
                      data-assistant-item={key}
                      aria-current={active ? "true" : undefined}
                      aria-label={`${row.name}, ${row.machine}${isDefault ? ", default" : ""}`}
                      onClick={() => {
                        onSelect(key)
                        closePhonePanel()
                      }}
                    >
                      <span className="assistant-window-row-body">
                        <span className="assistant-window-row-top">
                          <span className="assistant-window-row-name">{row.name}</span>
                          {isDefault ? <small className="assistant-window-row-default">Default</small> : null}
                          <span className="assistant-window-row-state">
                            {dot !== "idle" || settled === null || minuteNow - settled < 60_000
                              ? null
                              : <time dateTime={new Date(settled).toISOString()} aria-label={`Updated ${formatElapsed(settled, minuteNow)} ago`}>{formatElapsed(settled, minuteNow)}</time>}
                            <AgentDot status={dot} />
                          </span>
                        </span>
                        <span className="assistant-window-row-bottom">
                          <small className="assistant-window-row-machine">
                            <KernelStatus kernelId={row.kernel_id} name={row.machine} connectivity={rowConnectivity(row)} />
                            <span className="assistant-window-row-machine-name">{row.machine}</span>
                          </small>
                          <span className="room-agent-provider" role="img" aria-label={row.provider}><ProviderIcon provider={row.provider} /></span>
                        </span>
                      </span>
                    </OpenArea>
                  )
                })
              )}
            </div>
          </aside>
        </>
      ) : null}

      {showWorkspace ? (
        <>
          <div className="room-workspace assistants-workspace">
        {selectedAssistant ? (
          <AssistantThread
            key={assistantKey(selectedAssistant)}
            assistant={selectedAssistant}
            navigator={navigator}
            tab={tab}
            focused={focused}
            deskActive={deskActive}
            session={sessionFor?.(selectedAssistant) ?? null}
            roomBrowser={roomBrowser}
            onOpenBrowserTab={onOpenBrowserTab}
          />
        ) : (
          <div className="assistants-empty-canvas" data-assistants-empty data-assistant-removed={selectedRemoved || undefined}>
            <h2>{selectedRemoved ? "This assistant was removed" : "No assistant selected"}</h2>
            <p>{selectedRemoved ? "Choose another assistant in the list, or create one." : "Create an assistant to orchestrate Rooms, machines, and agents from one conversation."}</p>
            <ActionButton
              kind="inverted"
              data-action="create-first-assistant"
              onClick={() => onCreate((activeMachineFilter as KernelId | null) ?? kernels[0]?.id ?? null)}
            >
              <Icon name="plus" />
              <span>New assistant</span>
            </ActionButton>
          </div>
        )}
      </div>

      <footer className="app-kernel-footer room-window-footer" data-assistants-footer aria-label="Assistant status">
        {selectedAssistant ? (
          <>
            <div className="room-footer-context">
              {!panelVisible ? (
                <ToolbarButton
                  className="assistants-footer-icon-button"
                  data-action="toggle-assistants-panel"
                  data-phone-service-menu={compact ? "" : undefined}
                  label="Show assistants list"
                  aria-pressed="false"
                  data-tooltip="Show assistants list"
                  onClick={togglePanel}
                >
                  <Icon name="panel" />
                </ToolbarButton>
              ) : null}
              <div className="assistants-footer-identity">
                <span className="room-footer-field" data-assistant-footer-name>
                  <Icon name="agent" />
                  {renamingKey === assistantKey(selectedAssistant) && onRename ? (
                    <form
                      className="assistants-rename-form"
                      onSubmit={event => {
                        event.preventDefault()
                        const trimmed = renameDraft.trim()
                        if (trimmed && trimmed !== selectedAssistant.name) onRename(assistantKey(selectedAssistant), trimmed)
                        setRenamingKey(null)
                      }}
                    >
                      <input
                        type="text"
                        className="assistants-rename-input"
                        data-assistant-rename-input
                        aria-label="Assistant name"
                        maxLength={80}
                        autoFocus
                        value={renameDraft}
                        onChange={event => setRenameDraft(event.currentTarget.value)}
                        onBlur={() => setRenamingKey(null)}
                        onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); setRenamingKey(null) } }}
                      />
                    </form>
                  ) : (
                    <>
                      <span className="room-footer-value">{selectedAssistant.name}</span>
                      {compact ? <AgentDot status={assistantStatusDot(selectedAssistant)} /> : null}
                    </>
                  )}
                </span>
                <span className="room-footer-field" data-assistant-footer-machine={selectedAssistant.kernel_id}>
                  <LiveKernelStatus
                    kernelsStore={navigator.kernels}
                    id={selectedAssistant.kernel_id}
                    name={selectedKernel?.name ?? selectedAssistant.machine}
                  />
                  <span className="room-footer-value">{selectedKernel?.name ?? selectedAssistant.machine}</span>
                </span>
              </div>
            </div>
            <div className="assistants-footer-meta">
              {defaultKey !== null && assistantKey(selectedAssistant) === defaultKey ? (
                <>
                  <small className="assistants-footer-default-badge" data-assistant-default-badge>Default assistant</small>
                  {onClearDefault ? (
                    <ActionButton
                      kind="secondary" compact
                      data-action="clear-default-assistant"
                      onClick={() => onClearDefault(assistantKey(selectedAssistant))}
                    >
                      Clear default
                    </ActionButton>
                  ) : null}
                </>
              ) : (
                <ActionButton
                  kind="secondary" compact
                  data-action="set-default-assistant"
                  onClick={() => onSetDefault(assistantKey(selectedAssistant))}
                >
                  Set as default
                </ActionButton>
              )}
              {onRename ? (
                <ToolbarButton
                  className="assistants-footer-icon-button"
                  data-action="rename-assistant"
                  label="Rename assistant"
                  data-tooltip="Rename assistant"
                  onClick={() => {
                    setRenamingKey(assistantKey(selectedAssistant))
                    setRenameDraft(selectedAssistant.name)
                  }}
                >
                  <Icon name="edit" />
                </ToolbarButton>
              ) : null}
              {onDelete ? (
                <ToolbarButton
                  className="assistants-footer-icon-button"
                  data-action="delete-assistant"
                  label="Delete assistant"
                  data-tooltip="Delete assistant"
                  onClick={() => onDelete(assistantKey(selectedAssistant))}
                >
                  <Icon name="trash" />
                </ToolbarButton>
              ) : null}
            </div>
          </>
        ) : (
          <div className="room-footer-context">
            {!panelVisible ? (
              <ToolbarButton
                className="assistants-footer-icon-button"
                data-action="toggle-assistants-panel"
                data-phone-service-menu={compact ? "" : undefined}
                label="Show assistants list"
                aria-pressed="false"
                data-tooltip="Show assistants list"
                onClick={togglePanel}
              >
                <Icon name="panel" />
              </ToolbarButton>
            ) : null}
            <span className="room-footer-field">
              <Icon name="agent" />
              <span className="room-footer-value">Assistants</span>
            </span>
          </div>
        )}
      </footer>
        </>
      ) : null}
    </section>
  )
})
