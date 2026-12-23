// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
/** Areas a person cannot see or reach. An animation that never ends would keep using the CPU there. */
const hiddenAreas = `.terminal-os :is(.desktop[data-desk-active="false"], .desktop-home[inert], [hidden], [inert], [data-under-sheet], .shell[data-phone-window="true"] > .dock, .shell[data-phone-switcher="true"] > .desktop, .shell[data-phone-switcher="true"] :is(.prompt-bar, .dock))`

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
  ".voice-pill-dot",
  ".carry-token.working::before",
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
] as const

export const hiddenAnimationStyles = `
${endlessAnimations.map(element => `${hiddenAreas} ${element}`).join(",\n")} { animation-play-state: paused !important; }
`
