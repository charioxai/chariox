import {
  captureCliDialogFocus,
  restoreCliDialogFocus,
  type CliDialogFocusSnapshot,
  type CliDialogFocusTarget,
} from "./cli-dialog-focus-controller.js"
import type { CliDialogOverlayMode } from "./cli-dialog-overlay.js"
import {
  cliDialogOverlayIsOpen,
  resolveCliDialogOverlayMode,
  type CliDialogOverlayOpenState,
} from "./cli-dialog-overlay-state.js"
import type { FooterFlash } from "./footer-flash-controller.js"
import type { TerminalPairingLinkView } from "./relay-api.js"

type CliDialogOverlayControllerDeps<TFocus extends CliDialogFocusTarget, TBox = unknown> = {
  closeProcesses?: () => void
  closeSubAgents?: () => void
  closeEnvironment?: () => void
  getOpenState: () => CliDialogOverlayOpenState
  getCurrentFocus: () => TFocus | null
  getPromptFocus: () => TFocus | null | undefined
  describeFocus?: (target: TFocus | null | undefined) => CliDialogFocusSnapshot | null
  scheduleFocusRestore: (callback: () => void) => void
  setHotkeysOpen: (open: boolean) => void
  setTerminalPairingOpen: (open: boolean) => void
  setSessionBrowserOpen: (open: boolean) => void
  setManagedMachineOpen?: (open: boolean) => void
  onManagedMachineClosed?: () => void
  setTerminalPairing: (pairing: TerminalPairingLinkView | null) => void
  setTerminalPairingQrLines: (lines: string[]) => void
  loadSessions?: () => Promise<void>
  getSessionCount: () => number
  getWaitingRoomSessionIndex: () => number
  setSessionBrowserIndex: (index: number) => void
  clampSessionBrowserIndex: (index: number, sessionCount: number) => number
  renderOverlay: (mode: CliDialogOverlayMode, onDismiss: () => void, overlayBox: TBox | undefined) => void
  createTerminalPairingLink: () => Promise<TerminalPairingLinkView>
  renderTerminalPairingQr: (pairingLink: string) => Promise<string[]>
  flashFooter: (message: string, tone: FooterFlash["tone"]) => void
  debugHotkey?: (message: string) => void
  logDebug?: (message: string, fields: Record<string, unknown>) => void
  formatError?: (error: unknown) => string
}

export type CliDialogOverlayController<TBox = unknown> = {
  isOpen(): boolean
  savedFocusDebug(): CliDialogFocusSnapshot | null
  assignOverlayBox(value: TBox | undefined): void
  closeActive(): void
  render(): void
  closeHotkeys(): void
  closeTerminalPairing(): void
  closeSessionBrowser(): void
  closeManagedMachine(): void
  openHotkeys(): void
  openTerminalPairing(): Promise<void>
  openSessionBrowser(): void
  openManagedMachine(): void
  toggleHotkeys(): void
}

export function createCliDialogOverlayController<TFocus extends CliDialogFocusTarget, TBox = unknown>(
  deps: CliDialogOverlayControllerDeps<TFocus, TBox>,
): CliDialogOverlayController<TBox> {
  const formatError = deps.formatError ?? ((error: unknown) => error instanceof Error ? error.message : String(error))
  let savedFocus: TFocus | null = null
  let overlayBox: TBox | undefined
  let focusGeneration = 0
  let pairingGeneration = 0
  let sessionBrowserGeneration = 0

  const focusSnapshot = (target: TFocus | null | undefined) => deps.describeFocus?.(target) ?? null
  const focusType = (target: TFocus | null | undefined) => focusSnapshot(target)?.type ?? "none"
  const mode = () => resolveCliDialogOverlayMode(deps.getOpenState())

  const controller: CliDialogOverlayController<TBox> = {
    isOpen() {
      return cliDialogOverlayIsOpen(deps.getOpenState())
    },
    savedFocusDebug() {
      return focusSnapshot(savedFocus)
    },
    assignOverlayBox(value) {
      overlayBox = value
    },
    closeActive() {
      const activeMode = mode()
      if (activeMode === "processes") {
        deps.closeProcesses?.()
      } else if (activeMode === "sub-agents") {
        deps.closeSubAgents?.()
      } else if (activeMode === "environment") {
        deps.closeEnvironment?.()
      } else if (activeMode === "session-browser") {
        controller.closeSessionBrowser()
      } else if (activeMode === "managed-machine") {
        controller.closeManagedMachine()
      } else if (activeMode === "terminal-pairing") {
        controller.closeTerminalPairing()
      } else if (activeMode === "hotkeys") {
        controller.closeHotkeys()
      }
    },
    render() {
      deps.renderOverlay(mode(), controller.closeActive, overlayBox)
    },
    closeHotkeys() {
      if (!deps.getOpenState().hotkeysOpen) {
        return
      }
      const restoreTarget = savedFocus
      deps.debugHotkey?.(`close start open=true saved=${focusType(restoreTarget)} current=${focusType(deps.getCurrentFocus())}`)
      deps.logDebug?.("closing hotkeys overlay", {
        hotkeys_open: true,
        restore_focus: focusSnapshot(restoreTarget),
        current_focus: focusSnapshot(deps.getCurrentFocus()),
      })
      deps.setHotkeysOpen(false)
      controller.render()
      restoreFocusLater(
        restoreTarget,
        () => {
          deps.debugHotkey?.(`close restored saved=${focusType(restoreTarget)} current=${focusType(deps.getCurrentFocus())}`)
          deps.logDebug?.("hotkeys overlay restored focus", {
            restore_focus: focusSnapshot(restoreTarget),
            current_focus: focusSnapshot(deps.getCurrentFocus()),
          })
        },
        () => {
          deps.debugHotkey?.(`close skip-restore saved=${focusType(restoreTarget)}`)
          deps.logDebug?.("hotkeys overlay skipped focus restore", {
            restore_focus: focusSnapshot(restoreTarget),
            current_focus: focusSnapshot(deps.getCurrentFocus()),
          })
        },
      )
    },
    closeTerminalPairing() {
      pairingGeneration += 1
      if (!deps.getOpenState().terminalPairingOpen) {
        return
      }
      const restoreTarget = savedFocus
      deps.setTerminalPairingOpen(false)
      controller.render()
      restoreFocusLater(restoreTarget)
    },
    closeSessionBrowser() {
      sessionBrowserGeneration += 1
      if (!deps.getOpenState().sessionBrowserOpen) {
        return
      }
      const restoreTarget = savedFocus
      deps.setSessionBrowserOpen(false)
      controller.render()
      restoreFocusLater(restoreTarget)
    },
    closeManagedMachine() {
      if (!deps.getOpenState().managedMachineOpen) {
        return
      }
      const restoreTarget = savedFocus
      deps.setManagedMachineOpen?.(false)
      deps.onManagedMachineClosed?.()
      controller.render()
      restoreFocusLater(restoreTarget)
    },
    openHotkeys() {
      if (deps.getOpenState().hotkeysOpen) {
        return
      }
      const focused = captureFocus()
      deps.debugHotkey?.(`open start current=${focusType(focused)} saved=${focusType(savedFocus)}`)
      deps.logDebug?.("opening hotkeys overlay", {
        hotkeys_open: false,
        current_focus: focusSnapshot(focused),
        saved_focus: focusSnapshot(savedFocus),
      })
      deps.debugHotkey?.(`open blurred saved=${focusType(savedFocus)} current=${focusType(deps.getCurrentFocus())}`)
      deps.logDebug?.("hotkeys overlay blurred saved focus", {
        saved_focus: focusSnapshot(savedFocus),
        current_focus: focusSnapshot(deps.getCurrentFocus()),
      })
      deps.setHotkeysOpen(true)
      controller.render()
      deps.debugHotkey?.(`open done open=true saved=${focusType(savedFocus)}`)
      deps.logDebug?.("hotkeys overlay opened", {
        hotkeys_open: true,
        saved_focus: focusSnapshot(savedFocus),
        current_focus: focusSnapshot(deps.getCurrentFocus()),
      })
    },
    async openTerminalPairing() {
      if (deps.getOpenState().terminalPairingOpen) {
        return
      }
      const generation = ++pairingGeneration
      captureFocus()
      deps.setTerminalPairing(null)
      deps.setTerminalPairingQrLines([])
      deps.setHotkeysOpen(false)
      deps.setTerminalPairingOpen(true)
      controller.render()
      try {
        const pairing = await deps.createTerminalPairingLink()
        if (generation !== pairingGeneration || !deps.getOpenState().terminalPairingOpen) {
          return
        }
        const qrLines = await deps.renderTerminalPairingQr(pairing.pairing_link)
        if (generation !== pairingGeneration || !deps.getOpenState().terminalPairingOpen) {
          return
        }
        deps.setTerminalPairing(pairing)
        deps.setTerminalPairingQrLines(qrLines)
        controller.render()
        deps.flashFooter("terminal pairing link created", "info")
      } catch (error) {
        if (generation !== pairingGeneration || !deps.getOpenState().terminalPairingOpen) {
          return
        }
        controller.closeTerminalPairing()
        deps.flashFooter(formatError(error), "error")
      }
    },
    openSessionBrowser() {
      const generation = ++sessionBrowserGeneration
      const show = () => {
        if (generation !== sessionBrowserGeneration) {
          return
        }
        if (deps.getOpenState().sessionBrowserOpen) {
          return
        }
        const sessionCount = deps.getSessionCount()
        if (sessionCount === 0) {
          deps.flashFooter("no sessions available to join", "error")
          return
        }
        captureFocus()
        pairingGeneration += 1
        deps.setHotkeysOpen(false)
        deps.setTerminalPairingOpen(false)
        deps.setSessionBrowserIndex(deps.clampSessionBrowserIndex(deps.getWaitingRoomSessionIndex(), sessionCount))
        deps.setSessionBrowserOpen(true)
        controller.render()
        deps.flashFooter("select a session to open, archive, or delete", "info")
      }
      if (deps.loadSessions) {
        deps.flashFooter("loading sessions…", "info")
        void deps.loadSessions().then(show, (error) => {
          if (generation !== sessionBrowserGeneration) {
            return
          }
          deps.flashFooter(formatError(error), "error")
        })
      } else show()
    },
    openManagedMachine() {
      if (deps.getOpenState().managedMachineOpen) {
        return
      }
      captureFocus()
      pairingGeneration += 1
      sessionBrowserGeneration += 1
      deps.setHotkeysOpen(false)
      deps.setTerminalPairingOpen(false)
      deps.setSessionBrowserOpen(false)
      deps.setManagedMachineOpen?.(true)
      controller.render()
      deps.flashFooter("configure the new Chariox-managed machine", "info")
    },
    toggleHotkeys() {
      deps.debugHotkey?.(`toggle open=${deps.getOpenState().hotkeysOpen} current=${focusType(deps.getCurrentFocus())}`)
      deps.logDebug?.("toggleHotkeys invoked", {
        hotkeys_open: deps.getOpenState().hotkeysOpen,
        saved_focus: focusSnapshot(savedFocus),
        current_focus: focusSnapshot(deps.getCurrentFocus()),
      })
      if (deps.getOpenState().hotkeysOpen) {
        controller.closeHotkeys()
        return
      }
      if (deps.getOpenState().terminalPairingOpen) {
        controller.closeTerminalPairing()
      }
      if (deps.getOpenState().sessionBrowserOpen) {
        controller.closeSessionBrowser()
      }
      if (deps.getOpenState().managedMachineOpen) {
        controller.closeManagedMachine()
      }
      controller.openHotkeys()
    },
  }

  const captureFocus = () => {
    focusGeneration += 1
    const focused = deps.getCurrentFocus()
    savedFocus = captureCliDialogFocus(focused, deps.getPromptFocus())
    return focused
  }

  const restoreFocusLater = (
    restoreTarget: TFocus | null,
    onRestored?: () => void,
    onSkipped?: () => void,
  ) => {
    const generation = ++focusGeneration
    deps.scheduleFocusRestore(() => {
      if (generation !== focusGeneration || controller.isOpen()) {
        onSkipped?.()
        return
      }
      const restored = restoreCliDialogFocus(restoreTarget)
      if (restored) {
        onRestored?.()
      } else {
        onSkipped?.()
      }
      savedFocus = null
    })
  }

  return controller
}
