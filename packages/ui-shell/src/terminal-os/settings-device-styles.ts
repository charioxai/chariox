// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const settingsDeviceStyles = `
/* The text-button look is Software Update's own inline "on all machines" action; a setting row's Apply uses the shared secondary button (button-styles.ts). */
.terminal-os .apply-to-all-machines.software-update-inline-all { display: inline-flex; align-items: center; margin: var(--density-pad-block) 0 0; padding: 0; border: 0; background: transparent; color: var(--accent); font: inherit; text-align: left; }
.terminal-os .apply-to-all-machines.software-update-inline-all:hover:not(:disabled) { text-decoration: underline; }
.terminal-os .apply-to-all-machines.software-update-inline-all:disabled { opacity: .45; }
.terminal-os [data-software-update] .nav-row-compact { min-height: var(--density-row); padding-inline: 0; border-radius: 0; border-bottom: var(--rule); }
.terminal-os .software-update-system { box-sizing: border-box; display: grid; gap: var(--density-pad-block); padding: var(--density-pad-inline) calc(var(--density-pad-inline) - var(--px)); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .software-update-system-head { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-gap); }
.terminal-os .software-update-system-title { display: inline-flex; flex-wrap: wrap; align-items: baseline; gap: var(--density-gap); min-width: 0; }
.terminal-os .software-update-system-title .settings-kernel-name { font-weight: 600; flex: 0 1 auto; }
.terminal-os .software-update-link { color: var(--accent); text-decoration: none; white-space: nowrap; }
.terminal-os .software-update-link:hover { text-decoration: underline; }
.terminal-os .software-update-note { margin: 0; color: var(--muted); line-height: 1.4; }
.terminal-os .status-row.software-update-row { box-sizing: border-box; min-height: calc(var(--px) * 36); justify-content: space-between; }
.terminal-os .status-row.software-update-summary { flex-wrap: wrap; row-gap: var(--density-gap); }
.terminal-os .software-update-actions { display: inline-flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--density-gap); flex: 0 0 auto; margin-left: auto; }
.terminal-os .software-update-actions > .window-action { color: var(--muted); opacity: 1; }
.terminal-os .apply-to-all-machines.software-update-inline-all { margin: 0; white-space: nowrap; }
.terminal-os .software-update-error { color: var(--danger); line-height: 1.33; }
.terminal-os .software-update-row[data-update-has-error="true"] .kernel-choice-name > small { white-space: normal; overflow-wrap: anywhere; }
.terminal-os .software-update-row[data-update-has-error="true"] .kernel-choice-name { flex: 1 1 auto; }
.terminal-os .software-update-row[data-update-status="manual"] .kernel-choice-name > small { white-space: normal; overflow-wrap: anywhere; }
.terminal-os .software-update-row[data-update-status="manual"] .kernel-choice-name { flex: 1 1 auto; }
.terminal-os .software-update-manual { color: var(--muted); line-height: 1.35; }
.terminal-os .software-update-manual code { font-family: var(--update-code-font); color: inherit; overflow-wrap: anywhere; }
.terminal-os .software-update-status { flex: 0 0 auto; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.terminal-os .wifi-section-bar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); margin-top: var(--density-gap); }
.terminal-os [data-wifi-settings] .nav-row-compact { min-height: var(--density-row); padding-inline: 0; border-radius: 0; border-bottom: var(--rule); }
.terminal-os .wifi-network-meta { display: grid; min-width: 0; flex: 1 1 auto; gap: calc(var(--px) * 2); }
.terminal-os .wifi-network-meta > .nav-row-count { max-width: 100%; color: var(--muted); font-variant-numeric: tabular-nums; white-space: normal; overflow-wrap: anywhere; }
.terminal-os .wifi-detail-facts { margin: 0; display: grid; gap: var(--density-pad-block); }
.terminal-os .wifi-detail-facts > div { display: flex; justify-content: space-between; gap: var(--density-gap); padding: var(--density-pad-block) 0; border-bottom: var(--rule); }
.terminal-os .wifi-detail-facts dt { color: var(--muted); }
.terminal-os .wifi-detail-facts dd { margin: 0; text-align: right; overflow-wrap: anywhere; }
.terminal-os .wifi-password-field-row { display: flex; align-items: center; gap: var(--density-gap); }
.terminal-os .wifi-password-field-row > .ui-input { flex: 1 1 auto; min-width: 0; }
.terminal-os .wifi-vault-empty { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); flex-wrap: wrap; }
.terminal-os .vault-unlock-form > .wifi-password-notice { min-height: calc(var(--ui-text) * 3); }
`
