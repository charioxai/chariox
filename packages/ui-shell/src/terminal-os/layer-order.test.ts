// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The stacking ladder read directly from the shell's sheets: every z-index uses one bare layer token from the registry,
// so windows, chrome (dock, bars, panels), dialogs, sheets, menus over dialogs, toasts, tooltips in dialogs, drag ghosts,
// and topmost approvals/lock screens stay in strict order.
import assert from "node:assert/strict"
import test from "node:test"
import { layers } from "@chariox/terminal-os-model"

import { agentInstructionsStyles } from "./agent-instructions-styles.js"
import { agentPickerStyles } from "./agents-panel/agent-picker.js"
import { appearanceStyles } from "./appearance/appearance-styles.js"
import { customizeStyles } from "./appearance/customize-styles.js"
import { carryStyles } from "./carry-styles.js"
import { deleteAgentConfirmStyles } from "./delete-agent-confirm-styles.js"
import { dockStyles } from "./dock-styles.js"
import { lockScreenStyles } from "./lock-screen-styles.js"
import { notificationBannerStyles } from "./notification-banner-styles.js"
import { paneStripStyles } from "./pane-strip-styles.js"
import { fieldDictationStyles } from "./phone-field-dictation.js"
import { phoneFloatingStyles } from "./phone-floating-styles.js"
import { phoneKeyboardStyles } from "./phone-keyboard/keyboard-styles.js"
import { phoneQuickStyles } from "./phone-quick-styles.js"
import { phoneShellStyles } from "./phone-shell-styles.js"
import { phoneWorkSheetStyles } from "./phone-work-sheet-styles.js"
import { appViewStyles } from "./programs/app-view-styles.js"
import { incomingCallStyles } from "./programs/phone/incoming-call-surface.js"
import { personCallBannerStyles } from "./programs/phone/person-call-banner.js"
import { prototypeStyles } from "./prototype-styles.js"
import { terminalOsStyles } from "./styles.js"
import { tabArrangementStyles } from "./tab-arrangement-styles.js"
import { agentPresenceStyles } from "./ui-actions/agent-presence-styles.js"
import { uninstallAppConfirmStyles } from "./uninstall-app-confirm-styles.js"
import { workflowWorkbenchStyles } from "./workflows/workflow-workbench-styles.js"
import { captureStyles, screenshotStyles } from "../styles/screenshot.js"

/** The z-index a rule declares, resolved from a single bare layer token in `layers`. */
function zIndexOf(sheet: string, selector: string): number {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&").replace(/ \\\{$/, "\\s*\\{")
  let value: string | undefined
  for (const match of sheet.matchAll(new RegExp(escaped, "g"))) {
    const at = match.index
    const block = sheet.slice(at, sheet.indexOf("}", at))
    const found = /z-index:\s*([^;]+);/.exec(block)?.[1]?.trim()
    if (found) value = found
  }
  assert.ok(value, `${selector} declares a z-index`)
  const bare = /^var\(--([\w-]+)\)(?:\s*!important)?$/.exec(value)
  assert.ok(bare, `${selector} must use a bare layer token, got: ${value}`)
  const resolved = (layers as Record<string, number>)[bare[1]!]
  assert.ok(typeof resolved === "number", `${selector} references unknown layer ${bare[1]}`)
  return resolved
}

test("the named layer ladder keeps windows, chrome, dialogs, sheets, menus, toasts, tooltips, drag ghosts and topmost overlays in strict order", () => {
  const windows = zIndexOf(prototypeStyles, ".terminal-os .window-layer {")
  const dock = zIndexOf(dockStyles, ".terminal-os .dock {")
  const dockEdge = zIndexOf(dockStyles, ".terminal-os .dock-edge {")
  const panel = zIndexOf(dockStyles, ".terminal-os .agents-panel {")
  const promptBar = zIndexOf(prototypeStyles, ".terminal-os .prompt-bar {")
  const carry = zIndexOf(carryStyles, ".terminal-os .carry-layer {")
  const handle = zIndexOf(carryStyles, ".terminal-os .carry-resize-handle {")
  const dialog = zIndexOf(prototypeStyles, ".shell-overlay {")
  const confirmDialog = zIndexOf(deleteAgentConfirmStyles, ".terminal-os .delete-agent-popup-layer {")
  const arrangement = zIndexOf(tabArrangementStyles, ".terminal-os .desk-arrangement-popover {")
  const menu = zIndexOf(prototypeStyles, ".terminal-os .agent-row-options-menu {")
  const toast = zIndexOf(prototypeStyles, ".terminal-os .shell > .toast {")
  const banner = zIndexOf(notificationBannerStyles, ".terminal-os .notification-banner-layer {")
  const tooltip = zIndexOf(prototypeStyles, ".terminal-os .app-tooltip {")
  const dragWindow = zIndexOf(prototypeStyles, ".terminal-os .window-drag-ghost {")
  const dragTab = zIndexOf(terminalOsStyles, ".terminal-os .window-tab.tab-drag-ghost {")
  const approval = zIndexOf(terminalOsStyles, ".terminal-os .passkey-popup-layer {")
  const lockScreen = zIndexOf(lockScreenStyles, ".terminal-os .device-lock-screen {")

  assert.ok(dock > windows && panel > windows && promptBar > windows, "chrome and panels sit above the desktop window layer")
  assert.ok(dock > promptBar && dockEdge > promptBar && panel > promptBar, `dock (${dock}), dock edge (${dockEdge}) and unpinned agents panel (${panel}) stack above prompt bar (${promptBar})`)
  assert.ok(carry > dock && carry > dockEdge && carry > panel, `carry (${carry}) over dock (${dock}), dock edge (${dockEdge}) and agents panel (${panel})`)
  assert.equal(handle, layers["z-dropdown"], "the resize handle sits at the local dropdown layer inside the carried panel")
  assert.ok(confirmDialog > carry && confirmDialog > dialog, "confirm sheets stack above carried panels and base dialogs")
  assert.ok(menu > dialog && menu > confirmDialog && arrangement > dock && arrangement > panel, "menus and popovers stack above dialogs, sheets, dock, and panels")
  assert.ok(toast > menu && toast > promptBar && banner > menu, "toasts and notification banners stack above menus and chrome")
  assert.ok(tooltip > dialog && tooltip > confirmDialog && tooltip > menu && tooltip > toast, "tooltips inside dialogs stack above dialogs, menus, and toasts")
  assert.ok(dragWindow > tooltip && dragTab > tooltip && dragWindow > toast, "dragged window and tab ghosts stack above tooltips, toasts, and dialogs")
  assert.ok(approval > banner && lockScreen > banner, "security approvals and lock screen stack above notification banners")
})

test("every overlapping layer pair keeps strict ordering (no collapsed or inverted levels)", () => {
  const dock = zIndexOf(dockStyles, ".terminal-os .dock{")
  const dockEdge = zIndexOf(dockStyles, ".terminal-os .dock-edge{")
  const panel = zIndexOf(dockStyles, ".terminal-os .agents-panel {")
  const promptBar = zIndexOf(prototypeStyles, ".terminal-os .prompt-bar {")
  const systemBar = zIndexOf(prototypeStyles, ".terminal-os .system-bar {")
  const transientReveal = zIndexOf(prototypeStyles, ".terminal-os .topbar-auto-hide .transient-chrome-reveal {")
  const dialog = zIndexOf(prototypeStyles, ".shell-overlay {")
  const phoneFloatingPrompt = zIndexOf(phoneFloatingStyles, '.terminal-os .shell[data-phone-floating-full="true"] > .prompt-bar {')
  const phoneShellOverlayFallback = zIndexOf(phoneFloatingStyles, '.terminal-os .shell > .shell-overlay:not(.phone-switcher-layer):not([data-has-phone-sheet="true"]) {')
  const phoneAgentsBackdrop = zIndexOf(phoneShellStyles, ".terminal-os .phone-agents-backdrop {")
  const phoneStartPanel = zIndexOf(phoneShellStyles, ".terminal-os .shell.variant-a .agents-panel[data-phone-start-panel] {")
  const phoneSheetOverlay = zIndexOf(phoneWorkSheetStyles, '.terminal-os .shell-overlay[data-has-phone-sheet="true"] {')
  const phoneMenuScrim = zIndexOf(phoneWorkSheetStyles, ".terminal-os .shell .phone-menu-scrim {")
  const phoneMenu = zIndexOf(phoneWorkSheetStyles, ".terminal-os .shell :is(.provider-menu,.session-flyout-panel)[role=menu][data-phone-sheet]:not([inert], [data-under-sheet]) {")
  const deleteConfirmPhone = zIndexOf(deleteAgentConfirmStyles, ".terminal-os .shell > .shell-overlay.delete-agent-popup-layer:not([inert]):not([data-under-sheet]) {")
  const uninstallConfirmPhone = zIndexOf(uninstallAppConfirmStyles, ".terminal-os .shell > .shell-overlay.uninstall-app-popup-layer:not([inert]):not([data-under-sheet]) {")
  const instructionsConfirmPhone = zIndexOf(agentInstructionsStyles, ".terminal-os .shell > .shell-overlay.agent-instructions-layer:not([inert]):not([data-under-sheet]) {")
  const appearanceScrim = zIndexOf(appearanceStyles, ".terminal-os .appearance-phone-scrim {")
  const appearanceMenu = zIndexOf(appearanceStyles, ".terminal-os .shell > .provider-menu:is([data-import-menu], [data-colour-picker], [data-own-theme-menu]) {")
  const phoneModelSheet = zIndexOf(phoneFloatingStyles, ".terminal-os .shell > .phone-model-sheet-scrim {")
  const phoneHomeEdge = zIndexOf(phoneQuickStyles, '.terminal-os[data-phone-overlay="true"] > .phone-home-edge:not([data-field-focused="true"]):not([data-phone-typing="true"]) {')
  const toast = zIndexOf(prototypeStyles, ".terminal-os .shell > .toast {")
  const notifBanner = zIndexOf(notificationBannerStyles, ".terminal-os .notification-banner-layer {")
  const callDock = zIndexOf(personCallBannerStyles, ".terminal-os .person-call-dock-layer {")
  const callBanners = zIndexOf(incomingCallStyles, ".terminal-os .center-view.incoming-call-banners {")
  const lockedCallBanners = zIndexOf(incomingCallStyles, ".terminal-os .device-lock-screen ~ .center-view.incoming-call-banners {")
  const customizePickLayer = zIndexOf(customizeStyles, ".terminal-os .customize-pick-layer {")
  const customizePickOutline = zIndexOf(customizeStyles, ".terminal-os .customize-pick-outline {")
  const customizePickBar = zIndexOf(customizeStyles, ".terminal-os .customize-pick-bar {")
  const dragWindow = zIndexOf(prototypeStyles, ".terminal-os .window-drag-ghost {")
  const approval = zIndexOf(terminalOsStyles, ".terminal-os .passkey-popup-layer {")
  const lockScreen = zIndexOf(lockScreenStyles, ".terminal-os .device-lock-screen {")
  const lockWait = zIndexOf(terminalOsStyles, ".terminal-os > .device-lock-wait {")
  const phoneKbd = zIndexOf(phoneKeyboardStyles, ".phone-inapp-kbd:popover-open {")
  const phoneDictation = zIndexOf(fieldDictationStyles, ".terminal-os .phone-field-dictation {")
  const agentLayer = zIndexOf(agentPresenceStyles, ".ui-agent-layer {")
  const captureOverlay = zIndexOf(captureStyles, ".screenshot-capture-overlay {")

  // In-window overlapping pairs
  const innerPanel = zIndexOf(prototypeStyles, ".terminal-os .inner-panel {")
  const innerSplitter = zIndexOf(prototypeStyles, ".terminal-os .inner-panel-width-splitter {")
  const colHandle = zIndexOf(paneStripStyles, ".terminal-os .col-handle {")
  const rowHandle = zIndexOf(paneStripStyles, ".terminal-os .row-handle {")
  const dropInd = zIndexOf(paneStripStyles, ".terminal-os .drop-ind {")
  const appAgentFloating = zIndexOf(appViewStyles, ".terminal-os .app-view-agent-pane.placement-floating {")
  const appDevMode = zIndexOf(appViewStyles, ".terminal-os .app-dev-mode-panel {")
  const agentPickerScrim = zIndexOf(agentPickerStyles, ".terminal-os .agent-picker-scrim {")
  const agentPickerPanel = zIndexOf(agentPickerStyles, ".terminal-os .shell .workspace-app-view .agents-panel.agent-picker {")
  const browserPopup = zIndexOf(screenshotStyles, ".kernel-browser-popup {")
  const browserPointer = zIndexOf(screenshotStyles, ".kernel-browser-page-pointer {")
  const browserDialog = zIndexOf(screenshotStyles, ".kernel-browser-page > .kernel-browser-dialog-layer,")
  const rfRenderer = zIndexOf(workflowWorkbenchStyles, ".terminal-os .react-flow__renderer {")
  const rfPanel = zIndexOf(workflowWorkbenchStyles, ".terminal-os .react-flow__panel {")
  const wfControls = zIndexOf(workflowWorkbenchStyles, ".terminal-os .workflow-canvas-controls {")

  const strictPairs: ReadonlyArray<readonly [string, number, string, number]> = [
    ["dock", dock, "agents-panel", panel],
    ["dock-edge", dockEdge, "agents-panel", panel],
    ["agents-panel", panel, "prompt-bar", promptBar],
    ["agents-panel", panel, "system-bar", systemBar],
    ["shell-overlay", dialog, "transient-chrome-reveal", transientReveal],
    ["agents-panel[data-phone-start-panel]", phoneStartPanel, "phone-agents-backdrop", phoneAgentsBackdrop],
    ["phone-agents-backdrop", phoneAgentsBackdrop, "dock", dock],
    ["phone-sheet-overlay", phoneSheetOverlay, "phone-floating-full prompt-bar", phoneFloatingPrompt],
    ["phone-menu-scrim", phoneMenuScrim, "phone-floating-full prompt-bar", phoneFloatingPrompt],
    ["phone-menu", phoneMenu, "phone-menu-scrim", phoneMenuScrim],
    ["delete-agent-popup-layer (phone)", deleteConfirmPhone, "phone shell-overlay fallback", phoneShellOverlayFallback],
    ["uninstall-app-popup-layer (phone)", uninstallConfirmPhone, "phone shell-overlay fallback", phoneShellOverlayFallback],
    ["agent-instructions-layer (phone)", instructionsConfirmPhone, "phone shell-overlay fallback", phoneShellOverlayFallback],
    ["appearance-menu", appearanceMenu, "appearance-phone-scrim", appearanceScrim],
    ["phone-home-edge (overlay)", phoneHomeEdge, "phone-menu", phoneMenu],
    ["phone-home-edge (overlay)", phoneHomeEdge, "phone-model-sheet-scrim", phoneModelSheet],
    ["phone-home-edge (overlay)", phoneHomeEdge, "toast", toast],
    ["phone-home-edge (overlay)", phoneHomeEdge, "notification-banner-layer", notifBanner],
    ["person-call-dock-layer", callDock, "toast", toast],
    ["person-call-dock-layer", callDock, "notification-banner-layer", notifBanner],
    ["incoming-call-banners", callBanners, "toast", toast],
    ["incoming-call-banners", callBanners, "notification-banner-layer", notifBanner],
    ["customize-pick-outline", customizePickOutline, "customize-pick-layer", customizePickLayer],
    ["customize-pick-bar", customizePickBar, "customize-pick-outline", customizePickOutline],
    ["passkey-popup-layer", approval, "person-call-dock-layer", callDock],
    ["passkey-popup-layer", approval, "notification-banner-layer", notifBanner],
    ["passkey-popup-layer", approval, "window-drag-ghost", dragWindow],
    ["phone-field-dictation", phoneDictation, "phone-inapp-kbd", phoneKbd],
    // The lock screen sits above everything a stranger could see or interact with; only locked-phone call banners (Row 2279) sit above it.
    ["device-lock-screen", lockScreen, "passkey-popup-layer", approval],
    ["device-lock-wait", lockWait, "passkey-popup-layer", approval],
    ["device-lock-screen", lockScreen, "phone-inapp-kbd", phoneKbd],
    ["device-lock-screen", lockScreen, "phone-field-dictation", phoneDictation],
    ["device-lock-screen", lockScreen, "ui-agent-layer", agentLayer],
    ["device-lock-screen", lockScreen, "screenshot-capture-overlay", captureOverlay],
    ["locked incoming-call-banners", lockedCallBanners, "device-lock-screen", lockScreen],
    ["inner-panel-width-splitter", innerSplitter, "inner-panel", innerPanel],
    ["drop-ind", dropInd, "col-handle", colHandle],
    ["drop-ind", dropInd, "row-handle", rowHandle],
    ["app-dev-mode-panel", appDevMode, "app-view-agent-pane.placement-floating", appAgentFloating],
    ["agents-panel.agent-picker", agentPickerPanel, "agent-picker-scrim", agentPickerScrim],
    ["kernel-browser-dialog-layer", browserDialog, "kernel-browser-page-pointer", browserPointer],
    ["kernel-browser-page-pointer", browserPointer, "kernel-browser-popup", browserPopup],
    ["react-flow__panel", rfPanel, "react-flow__renderer", rfRenderer],
    ["workflow-canvas-controls", wfControls, "react-flow__renderer", rfRenderer],
  ]

  const failures = strictPairs
    .filter(([, above, , below]) => !(above > below))
    .map(([aName, above, bName, below]) => `${aName} (${above}) must be strictly above ${bName} (${below})`)
  assert.deepEqual(failures, [], `overlapping layers must never share or invert levels:\n${failures.join("\n")}`)
})
