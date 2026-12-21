import { isSelectionCopyKey } from "./selection-copy-key.js"
import { isApprovalShortcut } from "./approval-shortcuts.js"
import { shouldCycleFocusOnTabEvent } from "./hotkeys.js"
import type { ParsedShortcut } from "./keybind.js"

export type CliStdinKeyEvent = ParsedShortcut & {
  alt?: boolean
}

export type CliStdinInputEvent = { type: string; key?: CliStdinKeyEvent }

// OpenTUI's StdinParser: buffers sequences split across stdin chunks and
// flushes a lone ESC after its timeout.
export type CliStdinParser = {
  push(data: Uint8Array): void
  drain(onEvent: (event: CliStdinInputEvent) => void): void
}

export type CliStdinKeyControllerDeps = {
  roomWorkflowsOwnsInput?: () => boolean
  createStdinParser?: (onTimeoutFlush: () => void) => CliStdinParser
  kernelApprovalOwnsInput?: () => boolean
  providerAccountRecoveryOwnsInput?: (() => boolean) | undefined
  dialogOverlayOpen: () => boolean
  closeActiveDialogOverlay: () => void
  handleSessionProcessesKey?: (event: CliStdinKeyEvent) => boolean
  handleProjectEnvironmentKey?: (event: CliStdinKeyEvent) => boolean
  handleSubAgentsKey?: (event: CliStdinKeyEvent) => boolean
  handleManagedMachineDialogKey?: (event: CliStdinKeyEvent) => boolean
  handleSessionBrowserKey: (event: CliStdinKeyEvent) => boolean
  requestExit: () => void
  focusedInteractionActive: () => boolean
  focusedInteractionTaskOwned: () => boolean
  handleFocusedInteractionKey: (event: CliStdinKeyEvent) => boolean
  handleQueuedPromptKey: (event: CliStdinKeyEvent) => boolean
  promptFocused: () => boolean
  commandCenterOpen: () => boolean
  commandCenterQuery: () => string
  clearCommandCenter: () => void
  toggleWorkspaceScreen: () => void
  toggleTranscriptDetails: () => void
  isAttached: () => boolean
  workflowScreenActive: () => boolean
  cycleWorkflowCanvasNode: () => void
  handleWorkflowDetailPaneKey: (event: CliStdinKeyEvent) => boolean
  cycleAgentFocus: () => void
  copyPromptSelection: () => boolean
  replayCopyKey?: (event: CliStdinKeyEvent) => void
  flushTextSelectionRebuild?: () => void
  hasPromptSelection?: () => boolean
  hasActiveTurnWork: () => boolean
  requestPromptStop: () => void
  removePromptAttachmentsForEdit: (edit: "backspace" | "delete") => boolean
  currentPromptText: () => string
  pendingAttachmentCount: () => number
  removeLastPendingPromptAttachment: () => void
  handlePromptTurnNavigationKey: (event: CliStdinKeyEvent) => boolean
  handleWaitingRoomKey: (event: CliStdinKeyEvent) => boolean
}

export type CliStdinKeyController = {
  handleData(chunk: Buffer | string): boolean
  handleEvent(event: CliStdinInputEvent): boolean
}

export function createCliStdinKeyController(
  deps: CliStdinKeyControllerDeps,
): CliStdinKeyController {
  // The renderer owns production framing. An optional byte source exercises the same routing in parser regressions.
  const parser = deps.createStdinParser?.(() => { drain() })
  const flushSelectionRebuild = () => {
    if (!deps.hasPromptSelection?.()) deps.flushTextSelectionRebuild?.()
  }
  const drain = () => {
    let handled = false
    parser?.drain(event => { handled = handleEvent(event) || handled })
    return handled
  }
  const handleEvent = (event: CliStdinInputEvent): boolean => {
    if (event.type === "paste") flushSelectionRebuild()
    return event.type === "key" && event.key ? handleKey(event.key) : false
  }
  const handleKey = (event: CliStdinKeyEvent): boolean => {
    deps.replayCopyKey?.(event)
    if (!event.name) return false
    const copyKey = isSelectionCopyKey(event)
    if (event.eventType !== "release" && !copyKey) flushSelectionRebuild()
    // OpenTUI's global key handler owns this dialog. Do not also dispatch
    // its terminal bytes into focused-agent or workflow shortcuts.
    if (deps.kernelApprovalOwnsInput?.() || isApprovalShortcut(event)) return true
    if (deps.providerAccountRecoveryOwnsInput?.()) return true
    if (event.eventType !== "release" && deps.dialogOverlayOpen() && event.name === "escape") {
      deps.closeActiveDialogOverlay()
      return true
    }
    if (deps.handleSessionProcessesKey?.(event)) return true
    if (deps.handleProjectEnvironmentKey?.(event)) return true
    if (deps.handleSubAgentsKey?.(event)) return true
    if (deps.handleManagedMachineDialogKey?.(event)) {
      return true
    }
    if (deps.handleSessionBrowserKey(event)) {
      return true
    }
    if (event.eventType !== "release" && event.ctrl && event.name === "e") {
      deps.requestExit()
      return true
    }
    // Meta+C shares Alt+C with queued-prompt cancel; a selection wins.
    if (event.eventType !== "release" && copyKey && deps.copyPromptSelection()) {
      return true
    }
    // A task-owned question must not hide the running agent's stop shortcut.
    if (event.eventType !== "release" && event.ctrl && event.name === "c"
      && deps.focusedInteractionTaskOwned() && deps.hasActiveTurnWork()) {
      deps.requestPromptStop()
      return true
    }
    // The focused textarea receives the same terminal key through its
    // onKeyDown handler. Let it exclusively own an active interaction so a
    // printable key is not appended once here and once by the textarea.
    const queuedPromptKeyEvent = queuedPromptKeyEventFromStdin(event)
    if (deps.promptFocused() && deps.focusedInteractionActive()) {
      // Only this raw path carries the queued-prompt Alt keys. The strip must
      // stay usable beside an approval; Alt+Up/Down still cycle its choices.
      if (queuedPromptKeyEvent && queuedPromptKeyEvent.name !== "up" && queuedPromptKeyEvent.name !== "down") {
        deps.handleQueuedPromptKey(queuedPromptKeyEvent)
      }
      return true
    }
    if (deps.handleFocusedInteractionKey(event)) {
      return true
    }
    if (queuedPromptKeyEvent && deps.handleQueuedPromptKey(queuedPromptKeyEvent)) {
      return true
    }
    if (deps.promptFocused() && deps.commandCenterOpen()) {
      if (event.eventType !== "release" && event.name === "escape") {
        deps.clearCommandCenter()
      }
      return true
    }
    // Nothing selected: still never fall through to Ctrl+C stop/exit.
    if (event.eventType !== "release" && copyKey) {
      return true
    }
    if (event.ctrl && event.name === "c") {
      if (event.eventType === "release") {
        return true
      }
      if (deps.hasActiveTurnWork()) {
        deps.requestPromptStop()
      } else {
        deps.requestExit()
      }
      return true
    }
    if (deps.roomWorkflowsOwnsInput?.()) return true
    if (event.eventType !== "release" && event.ctrl && event.name === "p") {
      if (deps.dialogOverlayOpen()) {
        return true
      }
      deps.toggleWorkspaceScreen()
      return true
    }
    if (event.eventType !== "release" && event.ctrl && event.name === "o" && deps.isAttached()) {
      if (!deps.dialogOverlayOpen()) {
        deps.toggleTranscriptDetails()
      }
      return true
    }
    if (shouldCycleFocusOnTabEvent(event, {
      attached: deps.isAttached(),
      hotkeysOpen: deps.dialogOverlayOpen(),
      promptFocused: deps.promptFocused(),
      commandCenterOpen: deps.commandCenterOpen(),
      commandCenterQuery: deps.commandCenterQuery(),
    })) {
      if (deps.workflowScreenActive()) {
        deps.cycleWorkflowCanvasNode()
      } else {
        deps.cycleAgentFocus()
      }
      return true
    }
    if (deps.dialogOverlayOpen()) {
      return true
    }
    if (deps.workflowScreenActive() && deps.handleWorkflowDetailPaneKey(event)) {
      return true
    }
    if (event.eventType !== "release" && deps.promptFocused()) {
      if (event.name === "backspace" && deps.removePromptAttachmentsForEdit("backspace")) {
        return true
      }
      if (event.name === "delete" && deps.removePromptAttachmentsForEdit("delete")) {
        return true
      }
    }
    if (
      event.eventType !== "release"
      && event.name === "backspace"
      && deps.isAttached()
      && !deps.currentPromptText()
      && deps.pendingAttachmentCount() > 0
    ) {
      deps.removeLastPendingPromptAttachment()
      return true
    }
    if (deps.handlePromptTurnNavigationKey(event)) {
      return true
    }
    if (deps.handleWaitingRoomKey(event)) {
      return true
    }
    return false
  }
  return {
    handleEvent,
    handleData(chunk) {
      parser?.push(typeof chunk === "string" ? Buffer.from(chunk) : chunk)
      return drain()
    },
  }
}

function queuedPromptKeyEventFromStdin(event: CliStdinKeyEvent): CliStdinKeyEvent | null {
  if (
    event.ctrl
    || event.shift
  ) {
    return null
  }
  if (
    event.name !== "s"
    && event.name !== "c"
    && event.name !== "j"
    && event.name !== "k"
    && event.name !== "up"
    && event.name !== "down"
  ) {
    return null
  }
  if (event.alt) {
    return event
  }
  if (!event.meta) {
    return null
  }
  return {
    ...event,
    alt: true,
    meta: false,
  }
}
