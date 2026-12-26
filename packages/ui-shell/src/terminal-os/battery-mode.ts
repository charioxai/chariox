// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Row 1394: the one switch for how much a movement may cost. `<html data-battery-mode="saving">` is the battery saving mode, anything else the
 * normal mode: every movement at the screen's own rate, over its whole length. It is the mode of the device this page is shown on, not of the
 * machine it looks at. No part decides for itself: whatever is coarser or shorter in the saving mode stands in this file. */
export type BatteryMode = "normal" | "saving"

export function setBatteryMode(doc: Document, mode: BatteryMode): void {
  doc.documentElement.dataset.batteryMode = mode
}

export function batteryMode(doc: Document): BatteryMode {
  return doc.documentElement.dataset.batteryMode === "saving" ? "saving" : "normal"
}

// A dialog can stand beside the interface, on the page itself (the picture editor), and the keyboard goes into it.
const root = ':root[data-battery-mode="saving"]', saving = `${root} .terminal-os`

export const batteryModeStyles = `
.terminal-os { --move-duration: var(--desk-slide-duration); }
${saving} .kernel-status-dot:is(.connecting, .reconnecting):empty, ${saving} .kernel-status-dot svg { animation-timing-function: steps(8, end); }
@media (max-width: 700px) {
  ${saving}, ${root} dialog { --move-duration: calc(var(--desk-slide-duration) * 0.18); }
  ${saving} :is(
    .room-card-state.working, .agent-dot.working,
    .files-transfer-spinner, .store-progress-ring[data-indeterminate="true"], .workspace-panel-button-spinner,
    .kernel-browser-tab-loading-spinner
  ), ${saving} .extension-row[aria-busy="true"] .extension-row-main strong::after,
  ${saving} .phone-control-btn[aria-busy="true"]::after,
  ${saving} :is(.shell, .call-layer) .phone-conversation-actions > button.button-danger[data-solid=true][data-action="phone-hangup"][aria-busy="true"]::after,
  ${saving} .person-call-banner-actions > .person-call-control[aria-busy="true"]::after,
  ${saving} .person-call-banner-actions > .button-danger[data-action="phone-hangup"][aria-busy="true"]::after,
  ${saving} .center-view.incoming-call-banners .center-card-actions > .button-danger[aria-busy="true"]::after,
  ${saving} .center-view.incoming-call-banners .call-banner-actions > .button-danger[aria-busy="true"]::after { animation-timing-function: steps(8, end); }
  ${saving} :is(
    .ap-step.live > .ap-step-row .ap-what, .freeform-blob-title[data-running="true"], .ap-skeleton, .ap-image-loading, .loading-mark-icon,
    .app-view-progress.is-indeterminate .app-view-progress-bar, .kernel-browser-tab-loading-bar,
    .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state],
    .prompt-icon-button[data-action="toggle-voice-conversation"][data-voice-state="speaking"] .voice-bar
  ), ${saving} .ds-badge[data-animated="true"][data-tone="working"]::before, ${saving} .session-working-meter::before { animation-timing-function: steps(4, end); }
  ${root} .phone-inapp-kbd, ${root} .phone-inapp-kbd[hidden], ${saving} .shell > .prompt-bar[data-phone-typing="true"] { transition: none; }
}
`

export const carryBatteryModeStyles = `
@media (max-width: 700px) {
  ${saving} .carry-token.working::before { animation-timing-function: steps(8, end); }
}
`
