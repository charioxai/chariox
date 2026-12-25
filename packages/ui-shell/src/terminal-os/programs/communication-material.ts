// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Both windows load on demand. Incoming conversations can appear before
// either opens, so their full-screen material stays with the shell.
const shell = ".terminal-os[data-look] .shell"
const lockedCall = ".terminal-os[data-look] > dialog.call-layer"

export const communicationMaterial = `
${lockedCall} .phone-window,
${shell} :is(.phone-window,.messages-window) {
  background: var(--body-glass);
  --muted: var(--glass-secondary);
}
${shell} :is(.phone-row-title[data-missed=true],.messages-btn-danger,.messages-failed-row) {
  color: var(--glass-danger);
}
${shell} :is(.phone-tab-badge,.messages-unread-pill) {
  background: var(--action-fill);
  color: var(--action-label);
}
${lockedCall} .phone-control-btn:not(:hover:enabled,:active,[aria-pressed=true]),
${shell} :is(.phone-control-btn,.phone-search,.messages-input,.messages-btn:not(.messages-btn-primary)):not(:hover:enabled,:active,[aria-pressed=true]) {
  background: var(--card-glass);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top) !important;
}
${shell} :is(.phone-dial-input,.phone-search,.messages-input)::placeholder { color: var(--muted); opacity: 1; }
${shell} .messages-bubble {
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
}
${shell} .messages-bubble-wrap[data-direction=inbound] .messages-bubble {
  background: var(--card-glass);
  border-color: var(--edge);
}
${shell} .messages-bubble-wrap[data-direction=outbound]:not([data-state=failed]) .messages-bubble,
${shell} .messages-btn-primary {
  background: var(--action-fill);
  border-color: var(--action-fill);
  color: var(--action-label);
}
${shell} .phone-dial-actions .button-success:disabled { opacity: .63; }
`
