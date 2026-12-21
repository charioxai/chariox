// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const kernelAccountStyles = `
.account-limits-panel { padding: calc(var(--px)*24); max-width: 32rem; }
.account-limits-form { display: grid; gap: calc(var(--px)*16); justify-items: start; }
.account-limits-form .ds-input { width: 12rem; }
@media (max-width: 700px) {.app-shell .site-header { grid-template-columns: auto minmax(0,1fr) auto; align-items: center; }
.app-shell .site-header > [data-hosted-section] { min-height: var(--touch-target); justify-self: center; }
.app-shell .site-header .top-actions :is(.nav-action,.github-link) { display: none; }
.app-shell .workspace :is(.hero-panel,.terminal-guide,.control-route-panel) { grid-template-columns: minmax(0,1fr); min-width: 0; }
.app-shell .workspace :is(.button-row,.device-consent-actions) { flex-wrap: wrap; }
.app-shell :is(.button,.ds-button,.device-consent button) { min-height: var(--touch-target); }
.app-shell :is(.device-consent,.code-window,.terminal-guide) { min-width: 0; overflow-wrap: anywhere; }
.app-shell .terminal-guide > * { min-width: 0; max-width: 100%; }
.app-shell .workspace { padding-bottom: max(1.5rem,env(safe-area-inset-bottom)); }}`;
