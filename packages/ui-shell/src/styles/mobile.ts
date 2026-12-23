// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const mobileStyles = `@media (max-width: 699px) {:root {--terminal-mobile-nav-height: calc(var(--prompt-h) + var(--density-gap) * 2);}
body {min-width: 0;}
.site-header {grid-template-columns: auto minmax(0, 1fr) auto;align-items: center;padding: var(--ap-gap) calc(var(--px)*16) 0;}
.brand {min-width: 0;}
.brand-text {max-width: 9ch;overflow: hidden;text-overflow: ellipsis;}
.nav-list {justify-self: stretch;min-width: 0;overflow-x: auto;padding-bottom: var(--density-pad-block);scrollbar-width: none;}
.nav-list::-webkit-scrollbar {display: none;}
.top-actions {position: static;display: flex;width: auto;min-width: 0;justify-content: end;}
.top-actions .nav-action,
.github-link {display: none;}
.workspace,
.landing-hero,
.hero-copy,
.page-intro,
.section-copy {width: 100%;max-width: min(100%, calc(100vw - var(--density-gap) * 4));}
.hero-copy h2,
h2 {font-size: clamp(2rem, 11vw, 2.5rem);line-height: 1.08;}
.operating-strip,
.terminal-grid,
.two-column,
.grid {grid-template-columns: minmax(0, 1fr);}
.terminal-workspace,
.terminal-workspace.drawer-open,
.terminal-app-workspace,
.terminal-workspace.drawer-open.terminal-app-workspace,
.terminal-app-workspace[data-app-sidebar-collapsed="true"],
.terminal-workspace.drawer-open.terminal-app-workspace[data-app-sidebar-collapsed="true"] {position: relative;display: grid;height: 100dvh;min-height: 0;grid-template-columns: minmax(0, 1fr);grid-template-rows: minmax(0, 1fr);overflow: hidden;overflow: clip;padding-bottom: var(--terminal-mobile-nav-height);}
.terminal-main,
.terminal-route-main,
.terminal-workspace > main,
.terminal-app-workspace > main {min-width: 0;min-height: 0;overflow: auto;}
.view-stage {padding-bottom: calc(var(--prompt-h) + var(--density-gap) * 2 + env(safe-area-inset-bottom, 0px));}
.freeform-agent-pane {min-width: 0;min-height: 0;}
.freeform-agent-pane:not(.focused) {display: none;}
.freeform-agent-pane.focused {display: grid;}
.prompt-composer,
.terminal-prompt-composer {min-width: 0;}
.freeform-agent-pane.focused,
.freeform-composer,
.freeform-attachment-tray {box-sizing: border-box;width: 100%;max-width: calc(100vw - var(--density-gap) * 4);}
.prompt-input,
.terminal-prompt-input,
textarea[data-prompt-input]:not(.prompt-composer) {min-height: calc(var(--px) * 46);max-height: 34dvh;}
.workflow-workspace,
.workflow-stage,
.workflow-paper-shell,
.workflow-paper {min-width: 0;min-height: 0;}
.workflow-sidebar-panel,
.workflow-inspector {max-width: none;}
.workflow-inspector {position: fixed;z-index: var(--z-dropdown);top: auto;right: var(--ap-kind);bottom: calc(var(--prompt-h) + var(--density-gap) * 3 + var(--density-row-compact) * 2 + env(safe-area-inset-bottom, 0px));left: var(--ap-kind);width: auto;max-height: min(68dvh, calc(var(--px)*560));border: var(--rule);border-color: color-mix(in srgb, var(--line) 74%, transparent);border-radius: var(--agent-pane-radius);background: color-mix(in srgb, var(--panel) 98%, transparent);box-shadow: var(--window-shadow);}
.workflow-inspector-body {max-height: calc(min(68dvh, (var(--px) * 560)) - var(--ap-kind) * 5);overflow: auto;}
.workflow-console-body {height: min(52dvh, calc(var(--px)*320));min-height: calc(var(--px)*170);max-height: 52dvh;}
.workspace-action-dialog,
.workspace-compare-dialog,
.terminal-modal {width: min(100vw - var(--nav-section-height), calc(var(--px)*520));max-height: calc(100dvh - var(--prompt-h) - var(--density-gap) * 2 - var(--density-row-compact) * 2 - env(safe-area-inset-bottom, 0px) - var(--ap-gap) * 2);}}`
