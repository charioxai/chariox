// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Areas a person cannot see or reach. An animation that never ends would keep using the CPU there. What still leaves the screen keeps moving. */
export const hiddenAreas = `.terminal-os :is(.desktop[data-desk-active="false"], .desktop-home[inert], :is([hidden], [inert]):not(.ap-leave, [data-leaving]), [data-under-sheet], .shell[data-phone-window="true"] > .dock, .shell[data-phone-switcher="true"] > .desktop, .shell[data-phone-switcher="true"] :is(.prompt-bar, .dock))`

/**
 * Every animation of the shell that never ends, by the element that carries it. They are named one by one, each by a
 * class: with `*` the browser styles everything in an area again each time the area is hidden or shown, and with `svg` every icon.
 */
export const endlessAnimations = [
  ".agent-dot.working",
  ".room-card-state.working",
  ".loading-mark-icon",
  ".kernel-status-dot:is(.connecting, .reconnecting):empty",
  ".kernel-status-dot .kernel-status-spin",
  ".ap-skeleton",
  ".ap-step.live > .ap-step-row .ap-what",
  ".ap-image-loading",
  ".prompt-icon-button",
  ".prompt-icon-button .voice-bar",
  ".phone-folded-voice",
  ".phone-folded-voice .voice-bar",
  ".app-view-progress-bar",
  ".files-transfer-spinner",
  ".store-progress-ring",
  ".react-flow__edge.animated .react-flow__edge-path",
  ".react-flow__connection .animated",
  ".kernel-browser-tab-loading-bar",
  ".kernel-browser-tab-loading-spinner",
  ".ds-badge::before",
  ".ds-skeleton",
  ".extension-row-main .extension-row-name::after",
  ".workspace-panel-button-spinner",
  ".session-working-meter::before",
  ".freeform-blob-title",
  ".phone-control-btn::after",
  ".phone-conversation-actions > button.button-danger::after",
  ".person-call-control::after",
  ".person-call-banner-actions > .button-danger::after",
  ".incoming-call-banners .center-card-actions > .button-danger::after",
  ".incoming-call-banners .call-banner-actions > .button-danger::after",
] as const

export const lateEndlessAnimations = [
  ".carry-token.working::before",
] as const

export const hiddenAnimationStyles = `
${endlessAnimations.map(element => `${hiddenAreas} ${element}`).join(",\n")} { animation-play-state: paused !important; }
`
