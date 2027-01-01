// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Styles for Settings window content; installed lazily when Settings opens so cold Rooms do not download them.
export const settingsWindowStyles = `
.terminal-os .settings-shell > .room-workspace { background: var(--panel); }
.terminal-os .settings-shell .inner-panel-tabs button { text-transform: none; }
@container (max-width: 480px) { .terminal-os .settings-shell { grid-template-columns: calc(var(--room-panel-w) * 0.72) minmax(0, 1fr); } }
.terminal-os .settings-view { overflow: auto; }
.terminal-os .settings-view .loading-mark { background: transparent; }
.terminal-os .settings-window { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--density-gap); align-content: start; box-sizing: border-box; padding: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) var(--density-row); color: var(--ink); }
.terminal-os .settings-window:only-child { min-height: 100%; }
.terminal-os .settings-window > :not(dialog) { min-width: 0; max-width: calc(var(--room-panel-w) * 4 + var(--density-gap) * 5); }
.terminal-os .settings-window-section { margin: 0; color: var(--ink); font-weight: 600; }
.terminal-os .settings-window > .settings-window-section:not(:first-child) { margin-top: calc(var(--density-gap) + var(--density-pad-block)); }
.terminal-os .settings-window-rule { margin: 0; border: 0; border-top: var(--rule); }
.terminal-os .settings-window > .nav-row-primary .icon:last-child, .terminal-os .settings-window :is(.nav-row-compact, [data-menu-anchor], .settings-account-add) > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .settings-window > .nav-row-primary .icon:last-child { margin-left: auto; }
.terminal-os [data-menu-anchor] { display: inline-flex; align-items: center; color: var(--muted); }
.terminal-os [data-dictation-settings] .nav-row-compact { min-height: var(--density-row); padding-inline: 0; border-radius: 0; border-bottom: var(--rule); }
.terminal-os [data-dictation-settings] .nav-row-compact > .settings-kernel-name { flex: 0 1 auto; }
.terminal-os [data-dictation-settings] .nav-row-compact > .nav-row-count { margin-left: auto; text-align: right; }
.terminal-os [data-dictation-settings] .settings-kernel-management-row { min-height: var(--density-row); padding-inline: 0; border-radius: 0; border-bottom: var(--rule); flex-wrap: nowrap; }
.terminal-os [data-dictation-settings] .settings-kernel-management-row > .settings-kernel-name { flex: 0 0 auto; }
.terminal-os [data-dictation-settings] .settings-kernel-management-row > .nav-row-count { flex: 1 1 auto; min-width: 0; max-width: none; text-align: right; }
.terminal-os .choice-row-split { display: flex; align-items: stretch; width: 100%; min-width: 0; }
.terminal-os .choice-row-split > .nav-row-compact.choice-row-main { flex: 1 1 auto; min-width: 0; width: auto; border-radius: 0; padding-inline-end: var(--density-pad-inline); }
.terminal-os .choice-row-split > .nav-row-compact.choice-row-note-action { flex: 0 0 auto; width: auto; align-self: stretch; justify-content: center; border-radius: 0; border-inline-start: var(--rule); padding-inline: var(--density-pad-inline); background: color-mix(in srgb, var(--accent) 11%, transparent); color: var(--accent); font-weight: 600; white-space: nowrap; }
.terminal-os .choice-row-split > .nav-row-compact.choice-row-note-action:hover { background: color-mix(in srgb, var(--accent) 18%, transparent); color: var(--accent); }
.terminal-os .settings-shell .choice-row-split > .choice-row-note-action > span { white-space: nowrap; overflow-wrap: normal; }
@media (max-width: 700px) {
  .terminal-os .choice-row-split > .nav-row-compact.choice-row-main,
  .terminal-os .choice-row-split > .nav-row-compact.choice-row-note-action,
  .terminal-os [data-dictation-settings] .nav-row-compact,
  .terminal-os [data-dictation-settings] .settings-kernel-management-row { min-height: var(--touch-target); }
}
.terminal-os [data-dictation-settings] .device-switch-row { padding-inline: 0; }
.terminal-os [data-owner-voice] .status-row { min-height: calc(var(--ui-text) * 3 + var(--density-pad-block) * 2); }
.terminal-os [data-dictation-settings] .nav-row-compact > .nav-row-count, .terminal-os [data-empty-apps] { color: var(--muted); }
.terminal-os [data-empty-apps] { text-align: left; }
.terminal-os [data-dictation-settings] [role="status"].nav-row { border-bottom: 0; color: var(--muted); }
.terminal-os [data-dictation-settings] [role="status"].nav-row:hover { background: transparent; }
.terminal-os .settings-kernel-management-row button[aria-label^="Remove "] { color: var(--danger); }
.terminal-os .settings-kernel-program > .vault-design { min-height: 100%; box-sizing: border-box; }
.terminal-os .settings-kernel-program .placeholder-view { min-height: calc(var(--room-panel-w) - var(--density-gap) * 2); border: var(--rule); border-style: dashed; border-radius: var(--density-radius); background: color-mix(in srgb, var(--panel) 55%, transparent); }
.terminal-os .settings-kernels { display: grid; gap: calc(var(--density-pad-block) / 2); }
.terminal-os :is(.settings-kernel-inventory, .settings-terminal-inventory) { display: grid; gap: var(--density-gap); }
.terminal-os :is(.settings-kernel-management-row, .settings-terminal-management-row) { display: flex; align-items: center; gap: var(--density-gap); }
.terminal-os :is(.settings-kernel-management-row, .settings-terminal-management-row) > button { flex: 0 0 auto; }
.terminal-os .settings-terminal-management-row > span { display: grid; min-width: 0; flex: 1; }
.terminal-os .settings-kernel-offline > div { display: grid; gap: var(--density-gap); }
.terminal-os .settings-kernel .nav-row-count { width: auto; flex: 0 0 auto; }
.terminal-os .settings-kernel :is(.nav-row, .status-row) { flex: 1 1 auto; min-width: 0; }
.terminal-os .settings-kernel-name { min-width: 0; flex: 1 1 auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-kernel .nav-row-count { max-width: 60%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-add-kernel { display: grid; gap: calc(var(--density-gap) + var(--density-pad-block) / 2); }
.terminal-os .settings-add-kernel .room-setup-row :is(.ui-input, .ui-textarea) { grid-column: 3 / -1; }
.terminal-os .settings-accounts { max-width: calc(var(--room-panel-w) * 4 - var(--density-gap) * 2.5); gap: var(--text-fade-width); }
.terminal-os .settings-accounts-kernel { border-bottom: var(--rule); }
.terminal-os .settings-account-group { display: grid; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-group-head { display: flex; min-height: var(--density-row-compact); align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .settings-accounts-refresh { justify-self: start; }
.terminal-os .settings-copy-offer { display: flex; }
.terminal-os .settings-copy-offer > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .settings-account-add, .terminal-os [data-action="refresh-copy-logins"] { display: inline-flex; width: auto; justify-self: start; align-items: center; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font-weight: 500; flex: 0 0 auto; }
.terminal-os .settings-account-add:disabled { opacity: .38; }
.terminal-os .settings-account, .terminal-os .settings-account-empty { min-height: calc(var(--density-row) + var(--ui-text)); }
.terminal-os .room-setup-row.settings-accounts-kernel select { grid-area: 1 / 3; width: auto; max-width: 100%; justify-self: end; margin: 0; padding: 0; border: 0; background: transparent; color: var(--muted); font: inherit; text-align: right; text-align-last: right; appearance: none; }
.terminal-os .room-setup-row.settings-accounts-kernel select:disabled { opacity: 1; }
.terminal-os .settings-accounts-kernel > .icon:last-child { grid-area: 1 / 4; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .room-window-settings-menu[data-account-menu] { background: var(--paper); }
.terminal-os .status-row.settings-account-body { min-height: calc(var(--density-row) + var(--density-row-compact)); gap: calc(var(--density-gap) + var(--density-pad-block) / 2); padding-right: calc(var(--top-h) + var(--density-pad-block) / 2); border-bottom: var(--rule); border-radius: 0; }
.terminal-os .settings-account-body .provider-icon { width: calc(var(--density-gap) * 2); height: calc(var(--density-gap) * 2); }
.terminal-os .settings-account-text { display: grid; min-width: 0; flex: 1 1 auto; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-text small { justify-self: start; margin: 0; text-align: left; }
.terminal-os .settings-account-text strong { overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-account-text small, .terminal-os .settings-account-default, .terminal-os .settings-account-hint, .terminal-os .settings-account-empty, .terminal-os .settings-accounts-note { color: var(--muted); }
.terminal-os .settings-account-top-agents { display: grid; gap: calc(var(--density-pad-block) / 2); margin: var(--density-pad-block) 0 0; padding: var(--density-pad-block) 0 0; list-style: none; border-top: var(--rule); }
.terminal-os .settings-account-top-agent { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: baseline; gap: var(--density-gap); }
.terminal-os .settings-account-top-agent-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-account-top-agent-detail { justify-self: end; text-align: right; white-space: nowrap; }
.terminal-os .settings-account-default { flex: 0 0 auto; }
.terminal-os .settings-account-management { flex: 0 0 auto; color: var(--ink); text-decoration: underline; }
.terminal-os .settings-account .nav-row-trailing-action { opacity: 1; pointer-events: auto; }
.terminal-os .settings-account-empty { display: flex; margin: 0; align-items: center; border-bottom: var(--rule); }
.terminal-os .settings-accounts-note { margin: 0; }
.terminal-os .settings-account-placeholder { display: flex; min-height: calc(var(--density-row) + var(--density-gap)); align-items: center; border-bottom: var(--rule); opacity: 0; animation: settings-account-placeholder calc(var(--desk-slide-duration) * 0.6) ease calc(var(--desk-slide-duration) * 0.85) forwards; }
.terminal-os .settings-account-bar { display: block; width: 38%; height: var(--density-gap); border-radius: var(--density-pad-block); background: color-mix(in srgb, var(--ink) 9%, transparent); }
@keyframes settings-account-placeholder { to { opacity: 1; } }
.terminal-os .settings-account-fixed { grid-column: 3 / -1; }
.terminal-os .settings-account-popup .room-setup-row { grid-template-columns: calc(var(--room-panel-w) * 0.6) minmax(0, 1fr); padding-inline: var(--density-pad-inline); }
.terminal-os .settings-account-popup .room-setup-row .settings-account-fixed { grid-column: 2 / -1; }
.terminal-os .settings-account-popup .room-setup-list { margin-bottom: var(--text-fade-width); }
.terminal-os .settings-account-popup p { margin: 0 0 calc(var(--density-gap) + var(--density-pad-block) / 2); }
.terminal-os .settings-account-login-links { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); margin-bottom: calc(var(--density-gap) + var(--density-pad-block) / 2); }
.terminal-os .settings-account-output { max-height: calc(var(--room-panel-w) + var(--density-gap) * 2.5); margin: 0 0 calc(var(--density-gap) + var(--density-pad-block) / 2); padding: var(--density-pad-inline); overflow: auto; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); background: var(--panel); color: var(--ink); white-space: pre-wrap; }
.terminal-os .settings-account-input { display: flex; align-items: center; gap: calc(var(--density-pad-block) * 1.5); margin-bottom: calc(var(--density-gap) + var(--density-pad-block) / 2); }
.terminal-os .settings-account-input :is(.ui-input, .ui-select) { flex: 1 1 auto; }
.terminal-os .settings-kernel .kernel-choice-name { display: grid; gap: calc(var(--density-pad-block) / 2); min-width: 0; flex: 1; text-align: left; }
.terminal-os .settings-kernel > .agent-option-choice { flex: 1; min-width: 0; }
.terminal-os .voice-calls-active-row, .terminal-os [data-calls-number] > .nav-row { padding-inline-end: calc(var(--density-pad-inline) * 4); }
.terminal-os .settings-window-title { margin: 0; color: var(--ink); font-weight: 600; }
.terminal-os .settings-shell .inner-panel-tabs { align-content: start; grid-auto-rows: max-content; overflow-y: auto; }
.terminal-os .settings-shell .inner-panel-tabs .settings-window-rule { margin: var(--density-gap) var(--density-pad-block); }
.terminal-os .settings-window > small.nav-row-count, .terminal-os .settings-kernels > small.nav-row-count { color: var(--muted); }
.terminal-os [data-dictation-settings] .nav-row-compact + .settings-window-rule { display: none; }
.terminal-os [data-dictation-settings] .choice-row-split + .settings-window-rule { display: none; }
.terminal-os .settings-sidebar-group { padding: var(--density-pad-block) var(--density-pad-inline); font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
`
