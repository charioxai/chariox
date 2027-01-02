// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Shared rules for Settings switch rows, notification lists, and the Prompt bar's Triggers heading;
// popover rules for notification sources and trigger forms load lazily via notification-menu-styles.ts.
export const notificationStyles = `
.terminal-os .notification-menu-label { min-height: var(--density-row-compact); display: flex; align-items: center; margin-top: var(--density-pad-block); padding: calc(var(--density-pad-block) * 1.5) var(--density-pad-inline) var(--density-pad-block); border-top: var(--rule); color: var(--muted); text-transform: none; }
.terminal-os .notification-list { display: grid; gap: 0; }
.terminal-os .notification-list-row { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; min-height: var(--density-row-compact); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); }
.terminal-os .notification-list-name { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .notification-list-row .nav-row-trailing-action { position: static; opacity: 1; pointer-events: auto; transform: none; width: var(--density-row-compact); height: var(--density-row-compact); padding: var(--density-pad-block); }
.terminal-os .notification-list-row .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .notification-exit-switch { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); }
.terminal-os .notification-exit-switch label { display: flex; align-items: center; flex: 1; gap: var(--density-gap); }
.terminal-os .notification-exit-switch .workflow-settings-button { padding: var(--density-pad-block); min-width: var(--density-row-compact); min-height: var(--density-row-compact); }
.terminal-os .notification-exit-switch .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .workflow-settings-section > header, .terminal-os .workflow-inspector-head-label { text-transform: none; }
@media (max-width: 700px) {
  .terminal-os .notification-source-search { min-height: var(--touch-target); }
  .terminal-os .notification-source-row { min-height: var(--touch-target); height: auto; }
  .terminal-os .notification-list-row .nav-row-trailing-action,
  .terminal-os .notification-exit-switch :is(.workflow-settings-button, button.button-ghost.button-compact.button-compact) {
    width: var(--touch-target);
    height: var(--touch-target);
    min-width: var(--touch-target);
    min-height: var(--touch-target);
  }
  .terminal-os .notification-exit-switch,
  .terminal-os .notification-exit-switch label { min-height: var(--touch-target); }
}
`
