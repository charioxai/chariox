// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The secondary views' rules, taken from the prototype's styles.css (webterm/os-prototype-spec): headers, tab strips, tiles, drop targets, separators and the full-screen modes.
// Secondary views sit above agent panes (z-index: 2): a Browser capture proves their paint lies below the page from this level.
// A stripe under the terminal (a refusal, an offline kernel, an ended shell) is a grid row of this view: the stack's own 50% limit would cut it to half of that row.
// A terminal tab holds its title and running agent line, so the strip stays tall enough for both without jumping height.
// At phone widths the selected view takes the full workspace beside the Room panel whenever any secondary view is open; fullscreen secondary views keep their own rules.
export const roomViewStyles = `
.terminal-os .workspace-related-header {
display: flex;
min-width: 0;
min-height: var(--nav-section-height);
align-items: center;
justify-content: space-between;
gap: var(--density-gap);
padding: 0 var(--density-pad-inline);
border-bottom: var(--rule);
background: var(--chrome);
color: var(--ink);
}
.terminal-os .workspace-related-title {
display: flex;
min-width: 0;
align-items: center;
gap: var(--density-gap);
}
.terminal-os .workspace-related-title span {
overflow: hidden;
text-overflow: ellipsis;
white-space: nowrap;
}
.terminal-os .workspace-related-title .icon {
width: var(--nav-compact-icon-size);
height: var(--nav-compact-icon-size);
flex: 0 0 auto;
}
.terminal-os .workspace-related-header .pane-action {
min-width: 0;
flex: 0 0 auto;
}
.terminal-os .room-view-surface {
display: grid;
grid-template-rows: minmax(0, 1fr);
background: var(--desktop);
}
.terminal-os .room-view-surface.secondary-view {
grid-template-rows: auto minmax(0, 1fr);
}
.terminal-os .room-view-header {
box-sizing: border-box;
height: calc(var(--density-row) + var(--density-pad-block));
min-height: calc(var(--density-row) + var(--density-pad-block));
gap: var(--density-pad-block);
padding: 0 var(--density-pad-inline);
border-bottom: var(--rule);
background: var(--panel);
cursor: var(--cursor-default);
user-select: none;
touch-action: none;
}
.terminal-os .room-view-header > .workspace-related-title {
flex: 1 1 0;
gap: var(--density-pad-block);
overflow: hidden;
}
.terminal-os .room-view-header > .workspace-related-title > span {
min-width: 0;
}
.terminal-os .room-view-header-actions,
.terminal-os .room-view-tabs {
display: flex;
align-items: center;
gap: var(--density-pad-block);
min-width: 0;
}
.terminal-os .room-view-header-actions {
flex: 0 0 auto;
gap: calc(var(--density-pad-block) / 2);
margin-left: auto;
}
.terminal-os .room-view-header-actions .pane-action {
width: var(--density-row-compact);
height: var(--density-row-compact);
border-radius: var(--density-radius);
color: var(--muted);
}
.terminal-os .room-view-header-actions .pane-action:hover {
background: var(--surface-hover);
color: var(--ink);
}
.terminal-os .room-view-tabs {
overflow-x: auto;
flex: 1;
align-self: stretch;
align-items: stretch;
padding: 0;
scrollbar-width: none;
}
.terminal-os .room-view-tabs::-webkit-scrollbar {
display: none;
}
.terminal-os .room-view-tabs .window-tab {
flex: 0 1 auto;
min-width: calc(var(--px)*72);
gap: var(--density-pad-block);
padding: 0 var(--density-pad-inline);
height: 100%;
border: 0;
border-bottom: calc(var(--px)*2) solid transparent;
margin-bottom: 0;
border-radius: 0;
background: transparent;
color: var(--muted);
font-weight: 500;
cursor: var(--cursor-pointer);
transition: color var(--motion-120) ease, border-color var(--motion-120) ease;
}
.terminal-os .room-view-tabs .window-tab::before,
.terminal-os .room-view-tabs .window-tab::after {
display: none;
}
.terminal-os .room-view-tabs .window-tab:hover {
background: transparent;
color: var(--ink);
}
.terminal-os .room-view-tabs .window-tab.active {
border-color: transparent;
border-bottom-color: var(--ink);
background: transparent;
color: var(--ink);
font-weight: 600;
}
.terminal-os .room-view-tabs .window-tab span {
overflow: hidden;
text-overflow: ellipsis;
white-space: nowrap;
}
.terminal-os .room-view-tabs .window-tab-main {
display: inline-flex;
align-items: center;
gap: var(--density-pad-block);
padding: 0;
cursor: inherit;
}
.terminal-os .room-view-tabs .window-tab-main > .icon {
width: var(--nav-compact-icon-size);
height: var(--nav-compact-icon-size);
flex-shrink: 0;
}
.terminal-os .room-view-tabs .window-tab:not(.active):not(:hover) {
background: transparent;
}
.terminal-os .room-view-surface.view-dragging > .room-view-header {
color: var(--muted);
cursor: var(--cursor-default);
}
.terminal-os [data-view-tile].view-drop-target {
outline: calc(var(--px)*2) solid var(--accent);
outline-offset: -2px;
}
.terminal-os .room-view-surface.view-drop-target > .room-view-header {
background: var(--pane-active-header-surface);
}
.terminal-os [data-view-drop-hint]::after {
content: attr(data-view-drop-hint);
position: absolute;
z-index: var(--z-dropdown);
inset: 0;
display: grid;
place-items: center;
border: calc(var(--px)*2) solid var(--accent);
background: color-mix(in srgb, var(--chrome) 85%, transparent);
color: var(--ink);
pointer-events: none;
}
.terminal-os .view-detach-target[data-view-drop-hint]::after {
inset: 50% 0 0;
}
.terminal-os .room-views-layout,
.terminal-os .room-secondary-views,
.terminal-os .room-secondary-tiles {
display: grid;
grid-template-rows: minmax(0, 1fr);
grid-template-columns: minmax(0, 1fr);
min-width: 0;
min-height: 0;
overflow: hidden;
}
.terminal-os .room-views-layout.has-secondary {
display: flex;
}
.terminal-os .room-views-layout > .main-view,
.terminal-os .room-secondary-views {
flex: var(--view-size, 1) 1 0;
}
.terminal-os .room-view-separator {
position: relative;
flex: 0 0 var(--density-gap);
align-self: stretch;
border: 0;
outline: none;
background: transparent;
cursor: var(--cursor-row-resize);
touch-action: none;
}
.terminal-os .room-view-separator[aria-orientation="vertical"] {
background:
linear-gradient(var(--line), var(--line)) no-repeat 50% 0 / calc(var(--px)*1) 100%,
linear-gradient(var(--line), var(--line)) no-repeat 0 calc(var(--density-row) + var(--density-pad-block) - 1px) / 100% 1px,
var(--panel);
}
.terminal-os .room-view-separator[aria-orientation="vertical"]:hover,
.terminal-os .room-view-separator[aria-orientation="vertical"]:active {
background:
linear-gradient(var(--accent), var(--accent)) no-repeat 50% 0 / calc(var(--px)*2) 100%,
linear-gradient(var(--line), var(--line)) no-repeat 0 calc(var(--density-row) + var(--density-pad-block) - 1px) / 100% 1px,
var(--panel);
}
.terminal-os .shell.headers-hidden .room-view-separator[aria-orientation="vertical"] {
background: linear-gradient(var(--line), var(--line)) no-repeat 50% 0 / calc(var(--px)*1) 100%, var(--panel);
}
.terminal-os .room-view-separator[aria-orientation="horizontal"] {
background: linear-gradient(var(--line), var(--line)) no-repeat 0 50% / 100% calc(var(--px)*1);
}
.terminal-os .room-view-separator[aria-orientation="horizontal"]:hover,
.terminal-os .room-view-separator[aria-orientation="horizontal"]:active {
background: linear-gradient(var(--accent), var(--accent)) no-repeat 0 50% / 100% calc(var(--px)*2);
}
.terminal-os .room-view-separator[data-room-view-split="main"] {
cursor: var(--cursor-col-resize);
}
.terminal-os .views-resizing {
user-select: none;
}
.terminal-os .room-secondary-views {
container: secondary-views / inline-size;
z-index: var(--z-lifted);
}
.terminal-os .room-views-layout.secondary-fullscreen {
grid-template-columns: minmax(0, 1fr);
gap: 0;
}
.terminal-os .room-views-layout.secondary-fullscreen > .main-view {
display: none;
}
.terminal-os .secondary-fullscreen > .room-view-separator {
display: none;
}
.terminal-os .room-secondary-tiles {
display: flex;
flex-direction: column;
gap: 0;
background: var(--desktop);
}
.terminal-os .room-secondary-column {
display: contents;
}
.terminal-os .room-secondary-column > .room-view-surface {
flex: var(--view-size, 1) 1 0;
}
@container secondary-views (min-width: 520px) {.terminal-os .room-secondary-tiles.multi-column {
flex-direction: row;
}.terminal-os .multi-column > .room-secondary-column {
display: flex;
flex-direction: column;
flex: var(--view-size, 1) 1 0;
gap: 0;
min-width: 0;
min-height: 0;
}.terminal-os .multi-column > .room-view-separator {
cursor: var(--cursor-col-resize);
}
}
.terminal-os .inner-panel-tabs .view-visible {
border-left: calc(var(--px)*2) solid var(--accent);
}
.terminal-os .room-collaborators-actions {
display: flex;
justify-content: flex-end;
padding-bottom: var(--density-pad-inline);
}
.terminal-os .room-collaborators-empty {
margin: 0;
color: var(--muted);
}
.terminal-os [data-room-invite] .agent-option-choice {
align-items: start;
}
.terminal-os [data-room-invite] .agent-option-choice > :last-child {
overflow: visible;
text-overflow: clip;
white-space: normal;
}
.terminal-os .room-view-list {
overflow: auto;
padding: var(--density-pad-inline);
}
.terminal-os .room-view-surface > .feature-view {
min-width: 0;
min-height: 0;
overflow: auto;
}
.terminal-os .workspace-terminal {
display: grid;
grid-template-rows: auto minmax(0, 1fr) auto;
height: 100%;
min-height: 0;
}
.terminal-os .workspace-terminal > .agent-work-stack {
max-height: none;
}
.terminal-os .workspace-terminal > .room-view-header {
min-height: var(--top-h);
}
.terminal-os .workspace-terminal .room-view-tabs .window-tab {
height: var(--density-row-compact);
}
.terminal-os .workspace-terminal .room-view-tabs .kernel-browser-tab-text {
line-height: 1.1;
}
.terminal-os .workspace-terminal .room-view-tabs .kernel-browser-tab-agent {
gap: calc(var(--px)*3);
}
@media (max-width: 700px) {
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen)[data-has-terminal="true"][data-terminal-secondary-focused="true"] > :is(.main-view, .room-view-separator),
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen)[data-has-terminal="true"][data-main-focused="true"] > :is(.room-secondary-views, .room-view-separator),
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen):not([data-main-focused="true"]) > :is(.main-view, .room-view-separator),
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen)[data-main-focused="true"] > :is(.room-secondary-views, .room-view-separator),
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen):not([data-main-focused="true"]) .room-view-surface.secondary-view:not(.view-focused),
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen):not([data-main-focused="true"]) .room-secondary-views .room-view-separator {
display: none;
}
.terminal-os .room-views-layout.has-secondary:not(.secondary-fullscreen):not([data-main-focused="true"]) .room-secondary-column {
display: contents;
}
}
.terminal-os .room-terminal-screens {
position: relative;
display: grid;
min-height: 0;
background: var(--pane-terminal-surface);
}
.terminal-os .room-terminal-screens > .agent-work-stack[data-terminal-status-overlay] {
position: absolute;
inset-inline: 0;
bottom: 0;
z-index: 1;
max-height: none;
}
.terminal-os .room-terminal-screens > .terminal-screen {
position: relative;
padding: 0;
overflow: hidden;
font-family: var(--mono-font);
}
.terminal-os .room-terminal-screens > .terminal-screen > .room-terminal-surface {
position: absolute;
inset: var(--density-gap);
}
.terminal-os .room-terminal-screens > .terminal-screen {
grid-area: 1 / 1;
}
.terminal-os .room-terminal-screens > .terminal-screen[hidden] {
display: block;
visibility: hidden;
pointer-events: none;
}
`
