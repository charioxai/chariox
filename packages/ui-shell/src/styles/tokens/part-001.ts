// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { layerDeclarations, neutralPagePalette, structureDeclarations, tokenByName, tokenDeclarations } from "@chariox/terminal-os-model"

/** A token's own default, for the first frame: the rules below give `--desktop`, `--ink` and `--muted` the page's colours. */
const firstColour = (name: string) => tokenByName(name)!.default

export const tokenStylesPart001 = `
:root {
  ${tokenDeclarations()}
  ${layerDeclarations()}
  ${structureDeclarations()}
  color-scheme: dark light;
  --accent-neutral: ${neutralPagePalette.accentNeutral};
  --send-bg: ${neutralPagePalette.sendBg};
  --syntax-keyword: ${neutralPagePalette.syntaxKeyword};
  --font-body: "ABC Diatype", "Suisse Intl", "Helvetica Neue", ui-sans-serif, system-ui, sans-serif;
  --background: var(--page);
  --color-danger: var(--danger);
}

:root,
:root[data-theme="dark"] {
  --page: ${neutralPagePalette.dark.page};
  --page-soft: color-mix(in srgb, var(--page) 97%, var(--text));
  --text: ${neutralPagePalette.dark.text};
  --ink: var(--text);
  --paper: var(--page);
  --desktop: var(--page);
  --muted: ${neutralPagePalette.dark.muted};
  --line: ${neutralPagePalette.dark.line};
  --line-strong: color-mix(in srgb, var(--line) 86%, var(--text));
  --panel: color-mix(in srgb, var(--page) 96%, var(--text));
  --surface-selected: color-mix(in srgb, var(--page) 93%, var(--text));
  --action-fill: var(--text);
  --action-label: var(--page);
  --accent: color-mix(in srgb, var(--text) 88%, var(--page));
  --on-accent: var(--page);
  --surface: var(--panel);
  --surface-raised: var(--surface-selected);
  --surface-2: var(--surface-selected);
  --surface-sunken: color-mix(in srgb, var(--page) 97%, var(--text));
  --grid-main: 16%;
  --grid-cross: 12%;
}

@media (prefers-color-scheme: light) {
  :root:not([data-theme]) {
    --page: ${neutralPagePalette.light.page};
    --page-soft: color-mix(in srgb, var(--page) 95%, var(--text));
    --text: ${neutralPagePalette.light.text};
    --ink: var(--text);
    --paper: var(--page);
    --desktop: var(--page);
    --muted: ${neutralPagePalette.light.muted};
    --line: ${neutralPagePalette.light.line};
    --line-strong: color-mix(in srgb, var(--line) 90%, var(--text));
    --panel: white;
    --surface-selected: color-mix(in srgb, var(--page) 97%, var(--text));
    --action-fill: var(--text);
    --action-label: var(--page);
    --accent: color-mix(in srgb, var(--page) 86%, var(--text));
    --on-accent: var(--text);
    --surface: var(--panel);
    --surface-raised: var(--surface-selected);
    --surface-2: var(--surface-selected);
    --surface-sunken: color-mix(in srgb, var(--page) 95%, var(--text));
    --grid-main: 62%;
    --grid-cross: 44%;
  }
}

:root[data-theme="light"] {
  color-scheme: light;
  --page: ${neutralPagePalette.light.page};
  --page-soft: color-mix(in srgb, var(--page) 95%, var(--text));
  --text: ${neutralPagePalette.light.text};
  --ink: var(--text);
  --paper: var(--page);
  --desktop: var(--page);
  --muted: ${neutralPagePalette.light.muted};
  --line: ${neutralPagePalette.light.line};
  --line-strong: color-mix(in srgb, var(--line) 90%, var(--text));
  --panel: white;
  --surface-selected: color-mix(in srgb, var(--page) 97%, var(--text));
  --action-fill: var(--text);
  --action-label: var(--page);
  --accent: color-mix(in srgb, var(--page) 86%, var(--text));
  --on-accent: var(--text);
  --surface: var(--panel);
  --surface-raised: var(--surface-selected);
  --surface-2: var(--surface-selected);
  --surface-sunken: color-mix(in srgb, var(--page) 97%, var(--text));
  --grid-main: 62%;
  --grid-cross: 44%;
}

* {
  box-sizing: border-box;
}

html {
  min-height: 100%;
  background: var(--page);
}

body {
  min-width: calc(var(--px) * 320);
  min-height: 100vh;
  margin: 0;
  overflow-x: hidden;
  color: var(--text);
  background:
    linear-gradient(90deg, color-mix(in srgb, var(--line) var(--grid-main), transparent) var(--px), transparent var(--px)),
    linear-gradient(0deg, color-mix(in srgb, var(--line) var(--grid-cross), transparent) var(--px), transparent var(--px)),
    radial-gradient(circle at 72% 20%, color-mix(in srgb, var(--accent) 8%, transparent), transparent calc(var(--px) * 448)),
    var(--page);
  background-size: calc(var(--px) * 76) calc(var(--px) * 76), calc(var(--px) * 76) calc(var(--px) * 76), auto, auto;
  font-family: var(--ui-font);
  text-rendering: optimizeLegibility;
}

html[data-route-shell="terminal"] body,
body[data-shell="terminal"] {
  background: var(--page);
}

html[data-route-shell="terminal"],
html[data-route-shell="terminal"] body {
  background: var(--skin-page, ${firstColour("desktop")});
  color-scheme: var(--skin-scheme, light);
}

a {
  color: inherit;
  text-decoration: none;
}

button,
input {
  font: inherit;
}

button {
  appearance: none;
  border: 0;
}

input[type="checkbox"] {
  appearance: none;
  -webkit-appearance: none;
  box-sizing: border-box;
  width: var(--ui-text);
  height: var(--ui-text);
  flex-shrink: 0;
  vertical-align: calc(var(--px) * -2);
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 82%, transparent);
  border-radius: var(--tooltip-radius);
  background: transparent;
  cursor: var(--cursor-pointer);
  transition: background var(--desk-slide-duration), border-color var(--desk-slide-duration);
}

input[type="checkbox"]:checked {
  border-color: var(--accent);
  background:
    url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'%3E%3Cpath d='M2 5l2.5 2.5L8 3' stroke='%23080908' stroke-width='1.8' fill='none' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E")
    center / var(--ap-kind) no-repeat,
    var(--accent);
}

input[type="checkbox"]:focus-visible {
  outline: calc(var(--px) * 2) solid color-mix(in srgb, var(--accent) 72%, transparent);
  outline-offset: calc(var(--px) * 2);
}

:focus-visible {
  outline: calc(var(--px) * 2) solid color-mix(in srgb, var(--accent) 72%, transparent);
  outline-offset: calc(var(--px) * 2);
  border-radius: var(--tooltip-radius);
}

.sr-only {
  position: absolute;
  width: var(--px);
  height: var(--px);
  padding: 0;
  margin: calc(var(--px) * -1);
  overflow: hidden;
  clip: rect(0, 0, 0, 0);
  white-space: nowrap;
  border: 0;
}

.app-shell {
  min-height: 100vh;
}

/* body too: dialogs and popups portaled to body keep the terminal's dark tokens. */
.app-shell[data-shell="terminal"],
body[data-shell="terminal"] {
  color-scheme: dark;
  --page: ${neutralPagePalette.dark.page};
  --page-soft: color-mix(in srgb, var(--page) 97%, var(--text));
  --text: ${neutralPagePalette.dark.text};
  --ink: var(--text);
  --paper: var(--page);
  --desktop: var(--page);
  --muted: ${neutralPagePalette.dark.muted};
  --line: ${neutralPagePalette.dark.line};
  --line-strong: color-mix(in srgb, var(--line) 86%, var(--text));
  --panel: color-mix(in srgb, var(--page) 96%, var(--text));
  --surface-selected: color-mix(in srgb, var(--page) 93%, var(--text));
  --action-fill: var(--text);
  --action-label: var(--page);
  --accent: color-mix(in srgb, var(--text) 88%, var(--page));
  --on-accent: var(--page);
  --surface: var(--panel);
  --surface-raised: var(--surface-selected);
  /* Aliases resolve where they are declared; repeat them so a light-theme root cannot leak into the dark shell. */
  --surface-2: var(--surface-raised);
  --surface-sunken: var(--page-soft);
  background: var(--page);
}

.site-header {
  position: sticky;
  top: 0;
  z-index: var(--z-dropdown);
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  align-items: center;
  gap: calc(var(--px) * 28);
  min-height: calc(var(--px) * 72);
  padding: 0 calc(var(--px) * 32);
  border-bottom: var(--rule);
  border-bottom-color: color-mix(in srgb, var(--line) 78%, transparent);
  background: color-mix(in srgb, var(--page) 82%, transparent);
  backdrop-filter: blur(calc(var(--px) * 18));
}

.brand {
  display: inline-flex;
  align-items: center;
  gap: var(--density-gap);
  font-family: var(--ui-font);
  font-size: var(--ui-text);
  font-weight: 700;
  letter-spacing: 0;
}

.brand-mark {
  color: var(--accent);
}

.brand-text {
  color: var(--text);
}

.nav-list,
.top-actions,
.hero-actions,
.button-row {
  display: flex;
  align-items: center;
  gap: var(--ap-gap);
}

.nav-list {
  justify-content: center;
}

.nav-list a,
.github-link,
.nav-action,
.session-chip,
.status-pill {
  font-family: var(--ui-font);
  font-size: var(--ui-text-small);
  line-height: 1;
}

.nav-list a {
  color: var(--muted);
  transition: color var(--desk-slide-duration), transform var(--desk-slide-duration);
}

.github-link {
  color: var(--muted);
  transition: color var(--desk-slide-duration), transform var(--desk-slide-duration);
}

.nav-list a:hover,
.nav-list a[aria-current="page"],
.github-link:hover {
  color: var(--text);
}

.nav-list a:hover,
.github-link:hover {
  transform: translateY(calc(var(--px) * -1));
}

.top-actions {
  justify-content: flex-end;
}

.nav-action {
  display: inline-flex;
  min-height: var(--top-h);
  align-items: center;
  justify-content: center;
  border: var(--rule);
  border-radius: var(--agent-pane-radius);
  padding: 0 var(--ap-gap);
  color: var(--text);
  background: color-mix(in srgb, var(--panel) 62%, transparent);
  cursor: var(--cursor-pointer);
}

.main-panel {
  min-width: 0;
}

.workspace {
  display: grid;
  gap: calc(var(--px) * 72);
  width: min(100%, calc(var(--px) * 1240));
  margin: 0 auto;
  padding: var(--prompt-h) calc(var(--px) * 32) calc(var(--px) * 96);
}

html[data-route-shell="terminal"] .site-header,
.app-shell[data-shell="terminal"] .site-header {
  display: none;
}

.terminal-document-loading {
  display: none;
}

html[data-route-shell="terminal"] .terminal-document-loading {
  position: fixed;
  inset: 0;
  display: grid;
  place-items: center;
  color: var(--skin-muted, ${firstColour("muted")});
  font-family: var(--ui-font);
}

/* A cold load that finishes quickly shows nothing; the status appears only once the wait is long enough to notice. */
html[data-route-shell="terminal"] .terminal-document-loading[role="status"] {
  animation: terminal-loading-appear var(--motion-0) linear calc(var(--ms) * 700) both;
}

@keyframes terminal-loading-appear {
  from { visibility: hidden; }
  to { visibility: visible; }
}

/* Over whatever had started, in the colours of the page behind it: the shell's own are not loaded when the start fails. */
html[data-route-shell="terminal"] .terminal-document-loading[role="alert"] {
  z-index: var(--z-toast);
  box-sizing: border-box;
  place-content: center;
  gap: var(--density-gap);
  margin: 0;
  padding: calc(var(--density-gap) * 2);
  background: var(--skin-page, ${firstColour("desktop")});
  color: var(--skin-ink, ${firstColour("ink")});
  font-size: var(--ui-text);
  text-align: center;
}

html[data-route-shell="terminal"] .terminal-document-loading[role="alert"] a {
  display: inline-flex;
  align-items: center;
  min-height: var(--touch-target, calc(var(--px) * 44));
  text-decoration: underline;
}

html[data-route-shell="terminal"] .app-shell,
html[data-route-shell="terminal"] .main-panel,
html[data-route-shell="terminal"] .workspace,
.app-shell[data-shell="terminal"],
.app-shell[data-shell="terminal"] .main-panel,
.app-shell[data-shell="terminal"] .workspace {
  height: 100vh;
  min-height: 100dvh;
  overflow: hidden;
}

html[data-route-shell="terminal"],
html[data-route-shell="terminal"] body,
html[data-route-shell="terminal"] #app {
  height: 100%;
  min-height: 100dvh;
  overflow: hidden;
}

html[data-route-shell="terminal"] .workspace,
.app-shell[data-shell="terminal"] .workspace {
  width: 100%;
  min-height: 100vh;
  gap: 0;
  padding: 0;
}

.terminal-workspace {
  display: grid;
  grid-template-columns: calc(var(--px) * 64) minmax(0, 1fr);
  height: 100dvh;
  min-height: 0;
  /* clip, unlike hidden, is not a scroll container: focus() and scrollIntoView() cannot shift the app shell. */
  overflow: hidden;
  overflow: clip;
  background: var(--page);
}

@keyframes sidebarContextIn {
  from {
    opacity: 0;
    transform: translateX(calc(var(--px) * -8));
  }
  to {
    opacity: 1;
    transform: translateX(0);
  }
}

.terminal-app-sidebar-panel {
  display: grid;
  height: 100%;
  min-height: 0;
  grid-template-rows: auto minmax(0, 1fr) auto;
  align-content: stretch;
  gap: var(--density-gap);
  overflow: hidden;
}

.terminal-app-panel-header {
  display: flex;
  min-width: 0;
  align-items: baseline;
  justify-content: space-between;
  gap: var(--ap-gap);
  padding-bottom: var(--density-gap);
  border-bottom: var(--rule);
  border-bottom-color: color-mix(in srgb, var(--line) 48%, transparent);
  margin-bottom: var(--density-pad-block);
  font-family: var(--ui-font);
}

.terminal-app-panel-header a,
.terminal-app-panel-header strong {
  min-width: 0;
  overflow: hidden;
  color: var(--text);
  font-size: var(--ui-text-small);
  font-weight: 700;
  text-decoration: none;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.terminal-app-panel-header a:hover {
  color: var(--accent);
}

.terminal-app-panel-header span {
  flex-shrink: 0;
  display: inline-flex;
  align-items: center;
  overflow: hidden;
  color: var(--muted);
  font-size: var(--ui-text-small);
  text-overflow: ellipsis;
  text-transform: lowercase;
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 62%, transparent);
  border-radius: calc(var(--px) * 594);
  padding: var(--px) var(--tooltip-pad-inline);
  line-height: 1.6;
  white-space: nowrap;
}

`
