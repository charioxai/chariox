// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy styles for Settings → Accounts (only loaded when Settings → Accounts mounts).
export const settingsAccountsStyles = `
.terminal-os .settings-accounts { gap: calc(var(--density-gap) + var(--density-pad-block)); width: 100%; min-width: 0; box-sizing: border-box; }
.terminal-os .settings-account-group { display: grid; grid-template-columns: minmax(0, 1fr); min-width: 0; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-group-head { display: flex; flex-wrap: wrap; min-height: var(--density-row-compact); align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .settings-accounts-refresh { justify-self: start; }
.terminal-os .settings-copy-offer { display: flex; }
.terminal-os .settings-copy-offer > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .settings-account-add, .terminal-os .settings-account-signin, .terminal-os [data-action="refresh-copy-logins"] { display: inline-flex; width: auto; justify-self: start; align-items: center; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font-weight: 500; flex: 0 0 auto; }
.terminal-os .settings-account-add.settings-account-add:disabled, .terminal-os .settings-account-signin.settings-account-signin:disabled { background: color-mix(in srgb, var(--ink) 4%, transparent); color: var(--muted); opacity: 1; }
.terminal-os .settings-account, .terminal-os .settings-account-empty { min-height: calc(var(--density-row) + var(--ui-text)); }
.terminal-os .settings-account { border-bottom: var(--rule); container-type: inline-size; min-width: 0; }
.terminal-os .settings-account-head { position: relative; min-width: 0; }
.terminal-os .settings-account .status-row.settings-account-body { box-sizing: border-box; max-width: 100%; border-bottom: 0; }
.terminal-os .room-window-settings-menu[data-account-menu] { width: var(--panel-compact); background: var(--paper); }
.terminal-os .settings-account-body { align-items: flex-start; padding-block: var(--density-gap); }
.terminal-os .settings-account-body .provider-icon { width: calc(var(--density-gap) * 2); height: calc(var(--density-gap) * 2); flex: 0 0 auto; margin-top: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-main { display: flex; flex: 1 1 0; min-width: 0; flex-wrap: wrap; align-items: center; justify-content: space-between; column-gap: var(--density-gap); row-gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .settings-account-text { display: grid; grid-template-columns: minmax(0, 1fr); min-width: 0; flex: 1 1 var(--room-panel-w); gap: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-meta { display: inline-flex; flex: 0 0 auto; flex-wrap: wrap; align-items: center; gap: var(--density-gap); }
.terminal-os .settings-account-text > small { justify-self: start; max-width: 100%; margin: 0; text-align: left; }
.terminal-os .settings-account-text strong { overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .settings-account-text small, .terminal-os .settings-account-top-agents small, .terminal-os .settings-account-default, .terminal-os .settings-account-hint, .terminal-os .settings-account-empty { color: var(--muted); }
.terminal-os .settings-account-usage-stale { display: inline-flex; align-items: center; margin-inline-start: var(--density-pad-block); padding: 0 var(--density-pad-block); border: var(--rule); border-color: color-mix(in srgb, var(--line) 72%, var(--ink)); border-radius: var(--density-radius); color: var(--ink); font-weight: 500; }
.terminal-os .settings-account-top-agents { display: grid; grid-template-columns: minmax(0, 1fr); align-content: start; gap: calc(var(--density-pad-block) * 1.25); min-width: 0; max-height: calc(var(--room-panel-w) + var(--density-row)); overflow-y: auto; overscroll-behavior: contain; margin: 0; padding: var(--density-pad-block) var(--density-pad-inline) calc(var(--density-pad-block) * 2) calc(var(--density-pad-inline) + var(--density-gap) * 3 + var(--px) * 2); list-style: none; border-top: var(--rule); }
.terminal-os .settings-account-top-agent { display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between; column-gap: var(--density-gap); row-gap: calc(var(--px) * 2); min-width: 0; }
.terminal-os .settings-account-top-agent-name { flex: 1 1 12rem; min-width: 0; max-width: 100%; margin: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; text-align: left; }
.terminal-os .settings-account-top-agent-detail { flex: 0 1 auto; min-width: 0; max-width: 100%; margin: 0 0 0 auto; text-align: right; white-space: normal; overflow-wrap: anywhere; }
@container (max-width: 28rem) {
  .terminal-os .settings-account-top-agents { padding-left: var(--density-pad-inline); }
  .terminal-os .settings-account-top-agent-name { flex-basis: 100%; white-space: normal; overflow-wrap: anywhere; }
  .terminal-os .settings-account-top-agent-detail { margin-left: 0; text-align: left; }
}
@container (max-width: 18rem) {
  .terminal-os .settings-account .status-row.settings-account-body { flex-wrap: wrap; }
}
.terminal-os .settings-account-default { flex: 0 0 auto; }
.terminal-os .settings-account-management { flex: 0 0 auto; color: var(--ink); text-decoration: underline; }
.terminal-os .settings-account .nav-row-trailing-action { opacity: 1; pointer-events: auto; }
.terminal-os .settings-account-empty { display: flex; margin: 0; align-items: center; border-bottom: var(--rule); }
.terminal-os .settings-account-placeholder { display: flex; min-height: calc(var(--density-row) + var(--density-gap)); align-items: center; border-bottom: var(--rule); opacity: 0; animation: settings-account-placeholder var(--desk-slide-duration) ease var(--desk-slide-duration) forwards; }
.terminal-os .settings-account-bar { display: block; width: 38%; height: var(--density-gap); border-radius: var(--density-pad-block); background: color-mix(in srgb, var(--ink) 9%, transparent); }
@keyframes settings-account-placeholder { to { opacity: 1; } }
.terminal-os .settings-account-fixed { grid-column: 3 / -1; }
.terminal-os .settings-account-popup .room-setup-row { grid-template-columns: minmax(4.5rem, auto) minmax(0, 1fr); padding-inline: var(--density-pad-inline); }
.terminal-os .settings-account-popup .room-setup-row .settings-account-fixed { grid-column: 2 / -1; }
.terminal-os .settings-account-popup .room-setup-list { margin-bottom: var(--ap-gap); }
.terminal-os .settings-account-popup p { margin: 0 0 var(--ap-kind); }
.terminal-os .settings-account-login-links { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); margin-bottom: var(--ap-kind); }
.terminal-os .settings-account-code { font-weight: 600; letter-spacing: 0.08em; white-space: nowrap; }
@media (max-width: 700px) { .terminal-os [data-cloud-account] :is(.settings-account-login-links > *, .settings-accounts-refresh), .terminal-os .settings-account-join-line :is(.button-secondary, .button-inverted):is(button, a) { min-height: var(--touch-target); } }
.terminal-os .settings-account-join-list { display: grid; grid-template-columns: minmax(0, 1fr); margin: 0; padding: 0; list-style: none; border-top: var(--rule); }
.terminal-os .settings-account-join-line { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--density-pad-block); padding-block: var(--density-gap); border-bottom: var(--rule); }
.terminal-os .settings-account-join-line p { margin: 0; overflow-wrap: anywhere; }
.terminal-os .settings-account-app-choice { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--density-pad-block); min-width: 0; margin: 0; padding: var(--density-gap) 0; border: 0; border-bottom: var(--rule); }
.terminal-os .settings-account-app-choice label { display: flex; align-items: center; min-height: var(--density-row-compact); gap: var(--density-gap); overflow-wrap: anywhere; }
.terminal-os .settings-account-join-line .settings-account-login-links { margin: 0; }
.terminal-os .settings-account-join-line .settings-account-text :is(strong, small) { white-space: normal; overflow-wrap: anywhere; }
.terminal-os .settings-account-waiting { display: flex; align-items: flex-start; gap: var(--density-gap); margin: var(--density-gap) 0 0; }
.terminal-os .settings-account-waiting > .agent-dot { margin-top: var(--density-pad-block); }
.terminal-os .settings-account-waiting-text { display: grid; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-waiting p { margin: 0; }
.terminal-os .settings-account-output { max-height: calc(var(--room-panel-w) + var(--ap-kind) * 2); margin: 0 0 var(--ap-kind); padding: var(--density-pad-inline); overflow: auto; border: var(--rule); border-radius: calc(var(--density-pad-block) * 1.5); background: var(--panel); color: var(--ink); white-space: pre-wrap; }
.terminal-os .settings-account-input { display: flex; align-items: center; gap: calc(var(--density-pad-block) * 1.5); margin-bottom: var(--ap-kind); }
.terminal-os .settings-account-input :is(.ui-input, .ui-select) { flex: 1 1 auto; }
.terminal-os .account-alert-form { display: grid; gap: var(--density-pad-block); padding: var(--density-pad-block); }
.terminal-os .account-alert-row { display: flex; align-items: center; gap: var(--density-pad-block); }
.terminal-os .account-alert-input { width: 5.5em; min-width: 0; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .account-alert-btn { padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); }
.terminal-os .account-alert-btn:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .account-alert-error { color: var(--danger); margin: 0; }
.terminal-os .account-rename-form { display: grid; gap: var(--density-pad-block); padding: var(--density-pad-block); }
.terminal-os .account-rename-form .device-switch-row { padding-inline: 0; }
.terminal-os .account-rename-form .device-switch-row label { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); min-height: var(--density-row-compact); cursor: var(--cursor-pointer); }
.terminal-os .account-rename-actions { display: flex; justify-content: flex-end; }
.terminal-os .settings-account-send { display: inline-flex; align-items: center; gap: var(--density-pad-block); }
.terminal-os .settings-account-claude-mode { display: flex; flex-wrap: wrap; align-items: center; column-gap: calc(var(--density-gap) * 2); row-gap: var(--density-pad-block); padding: 0 var(--density-pad-inline) var(--density-gap) calc(var(--density-pad-inline) + var(--density-gap) * 3 + var(--px) * 2); }
.terminal-os .settings-account-claude-option { display: inline-flex; align-items: center; gap: calc(var(--density-pad-block) / 2); }
.terminal-os .settings-account-claude-choice { display: inline-flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row-compact); margin: 0; color: var(--ink); cursor: var(--cursor-pointer); }
.terminal-os .settings-account-claude-choice input[type="radio"] { accent-color: var(--accent); margin: 0; cursor: var(--cursor-pointer); }
.terminal-os .settings-account-nowrap { white-space: nowrap; }
@container (max-width: 28rem) {
  .terminal-os .settings-account-claude-mode { padding-left: var(--density-pad-inline); }
}
@media (max-width: 700px) {
  .terminal-os .settings-account-claude-choice { min-height: var(--touch-target); }
}
`

export function ensureSettingsAccountsStyles() {
  if (typeof document === "undefined" || document.getElementById("chariox-settings-accounts-styles")) return
  const style = document.createElement("style")
  style.id = "chariox-settings-accounts-styles"
  style.textContent = settingsAccountsStyles
  document.head.append(style)
}
