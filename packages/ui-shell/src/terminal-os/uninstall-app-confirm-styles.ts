// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Styles for the shared App uninstall confirmation dialog, loaded lazily with the dialog.
// Stacks above overlays (including the Apps launcher and carried panels) using only design tokens.
// On phones it sits as a short bottom sheet hugging its content with no Back row and side-by-side actions.
export const uninstallAppConfirmStyles = `
.terminal-os .uninstall-app-popup-layer { z-index: var(--z-sheet); inset: 0; }
@media (max-width: 700px) { .terminal-os .shell > .shell-overlay.uninstall-app-popup-layer:not([inert]):not([data-under-sheet]) { z-index: var(--z-menu); } }
.terminal-os .uninstall-app-popup { width: min(calc(var(--density-gap) * 52.5), calc(100vw - var(--density-gap) * 4)); }
.terminal-os .uninstall-app-popup .app-popup-body { display: grid; gap: calc(var(--density-gap) * 1.25); padding: calc(var(--density-gap) * 2); }
.terminal-os .uninstall-app-popup .uninstall-app-title { margin: 0; font-weight: 600; }
.terminal-os .uninstall-app-popup .uninstall-app-note { margin: 0; color: var(--muted); }
.terminal-os .uninstall-app-popup .uninstall-app-checkbox { display: flex; align-items: center; gap: var(--density-gap); padding: calc(var(--density-gap) * .75) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .uninstall-app-popup .uninstall-app-checkbox > span { color: var(--ink); }
.terminal-os .uninstall-app-popup .uninstall-app-error { margin: 0; color: var(--danger); }
.terminal-os .uninstall-app-popup .dialog-actions { padding-top: var(--density-pad-block); }
.terminal-os .uninstall-app-popup .dialog-actions > [data-action="confirm-uninstall-app"] { min-width: 15ch; justify-content: center; }
@media (max-width: 700px) {
  .terminal-os .shell-overlay > .uninstall-app-popup[data-phone-sheet] {
    position: fixed;
    inset: auto calc(var(--px) * -1) 0 !important;
    width: calc(100% + var(--px) * 2) !important;
    max-width: none;
    height: fit-content;
    margin: 0;
    border: var(--rule);
    border-bottom-color: transparent !important;
    border-radius: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) 0 0;
    background: var(--panel);
    color: var(--ink);
    box-shadow: var(--window-shadow) !important;
    padding: 0 max(var(--density-pad-inline), env(safe-area-inset-right)) max(var(--density-pad-inline), env(safe-area-inset-bottom)) max(var(--density-pad-inline), env(safe-area-inset-left));
  }
  .terminal-os .uninstall-app-popup[data-phone-sheet] > .phone-sheet-controls { display: none; }
  .terminal-os .uninstall-app-popup[data-phone-sheet] .dialog-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .terminal-os .uninstall-app-popup[data-phone-sheet] .dialog-actions > button { min-height: calc(var(--density-row) + var(--density-gap) + var(--density-pad-block)); }
}
`
