// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell's rules, taken from the prototype's styles.css (webterm/os-prototype-spec) for the classes the shell uses.
// Collapsed system-window-strip stays positioned so it keeps measuring and expands again as soon as it fits.
// pane-transcript-progress[data-link-down] sits above the scrolling transcript so scrolling to latest never hides it.
// prompt-box.keyboard-focus shows the shell's focus ring only when keyboard brought focus there, never after a click.
// prompt-settings-new-room scrolls sideways when needed (no folded menu); compact media keeps the dock's column.
// Two type sizes: every text is MAIN (--ui-text); sub text (secondary lines, captions, metadata, timestamps, hints, counts) is SMALL (--ui-text-small).
// The phone caller uses twice MAIN and shrinks to fit long names. The AGENT PANE (.agent-pane, .carry-panel, .center-talk) keeps its own sizes (--ap-* in pane-styles.ts, --ap-chrome, --ap-chrome-small, --ap-meta, --ap-kind).
import { layerDeclarations, structureDeclarations, tokenDeclarations } from "@chariox/terminal-os-model"
export const prototypeStyles = `
.terminal-os .window-drag-ghost { position: fixed !important; z-index: var(--z-drag) !important; top: 0 !important; left: 0 !important; margin: 0 !important; opacity: 0.58; pointer-events: none; }
.terminal-os .desktop-favorite-tile > :is(.desktop-icon-bubble, .desktop-tile-caption) { position: relative; z-index: var(--z-raised); pointer-events: none; }
.terminal-os .desktop-favorite-tile .desktop-tile-caption { justify-content: center; padding-inline: calc(var(--px) * 19); }
.terminal-os .desktop-favorite-tile .desktop-tile-caption > strong { width: 100%; text-align: center; }
.terminal-os .desktop-tile-star { position: absolute; top: 0; right: var(--size-1); display: grid; width: calc(var(--px) * 17); height: calc(var(--px) * 17); place-items: center; padding: 0; border: 0; border-radius: var(--radius-5); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); pointer-events: auto; }
.terminal-os .desktop-tile-star:hover, .terminal-os .desktop-tile-star:focus-visible { background: var(--surface-hover); color: var(--ink); outline: 0; }
.terminal-os .desktop-tile-open { position: absolute; z-index: var(--z-base); inset: 0; padding: 0; border: 0; border-radius: inherit; background: transparent; cursor: var(--cursor-pointer); }
.terminal-os .desktop-favorite-tile .desktop-tile-star { z-index: var(--z-lifted); }
.terminal-os .desktop-favorite-tile > .desktop-tile-open:focus-visible { background: color-mix(in srgb, var(--panel) 48%, transparent); }
.terminal-os .desktop-tile-star .icon { width: var(--size-12); height: var(--size-12); fill: currentColor; }
.terminal-os .inner-panel-head-actions, .terminal-os .inner-panel-layout-actions { display: flex; align-items: center; gap: var(--size-1); }
.terminal-os .inner-panel-head-actions { margin-left: auto; }
.terminal-os .inner-panel-layout-actions { padding-right: var(--size-3); margin-right: var(--size-2); border-right: var(--rule); }
.terminal-os .inner-panel-head button { display: grid; width: var(--size-24); height: var(--size-24); padding: 0; place-items: center; border: 0; border-radius: var(--radius-6); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .inner-panel-collapsed .inner-panel-head { justify-content: center; padding: 0; }
.terminal-os .inner-panel-collapsed .inner-panel-head strong, .terminal-os .inner-panel-collapsed .inner-panel-layout-actions, .terminal-os .inner-panel-collapsed .inner-panel-content:not(.room-section-items) { display: none; }
.terminal-os .inner-panel-collapsed .inner-panel-width-splitter { display: none; }
/* A narrow list is one icon wide: a row's own button (create, close) would lie over that icon and take its press. */
.terminal-os .inner-panel-collapsed .inner-panel-tabs .nav-row-trailing-action { display: none; }
.terminal-os .command-search { display: flex; height: calc(var(--density-row) + var(--density-gap)); align-items: center; gap: var(--density-gap); margin: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) var(--density-gap); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .command-search:focus-within { border-color: var(--accent); outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: -1px; }
.terminal-os .command-search:focus-within > .icon { color: var(--ink); }
.terminal-os .command-search input::-webkit-search-cancel-button { appearance: none; }
.terminal-os .command-search input { border-radius: 0; min-width: 0; flex: 1; height: 100%; border: 0; outline: 0; background: transparent; color: var(--ink); }
.terminal-os .inner-panel-width-splitter { position: absolute; z-index: var(--z-sidebar); top: 0; bottom: 0; left: calc(min(var(--inner-panel-width), calc(100% - calc(var(--px) * 120))) - var(--size-3)); width: var(--size-7); cursor: var(--cursor-ew-resize); touch-action: none; }

.terminal-os .project-view { min-height: 100%; padding: var(--size-7); background: color-mix(in srgb, var(--desktop) 40%, var(--paper)); }
.terminal-os .project-room-grid { display: grid; grid-template-columns: repeat(auto-fill, calc(var(--px) * 116)); grid-auto-rows: calc(var(--px) * 126); align-content: start; gap: var(--size-18) var(--size-12); }
.terminal-os .project-room-tile { font-family: var(--ui-font); }
.terminal-os { position: fixed; inset: 0; color-scheme: light; ${tokenDeclarations()} ${layerDeclarations()} ${structureDeclarations()} }
.terminal-os * { box-sizing: border-box; }
.terminal-os *, .terminal-os *::before, .terminal-os *::after { box-shadow: none !important; text-shadow: none !important; }
.terminal-os :focus-visible { outline: var(--line-2) solid var(--accent); outline-offset: var(--line-2); }
.terminal-os :is(.desktop, .window-frame):focus-visible { outline: 0; }
.terminal-os :focus-visible:where(input:not([type="checkbox"], [type="radio"], [type="range"]), select, textarea) { outline-offset: -1px; border-color: var(--accent); }
.terminal-os button, .terminal-os input, .terminal-os textarea { font: inherit; }
.terminal-os button { color: inherit; }
.terminal-os .icon { width: calc(var(--px) * 19); height: calc(var(--px) * 19); flex: 0 0 auto; }
.terminal-os .icon:not(.app-icon-monochrome) { fill: none; stroke: currentColor; stroke-width: 1.65; stroke-linecap: round; stroke-linejoin: round; }
.terminal-os .kernel-status-dot { display: inline-block; width: var(--size-7); height: var(--size-7); flex: 0 0 var(--size-7); border-radius: 50%; background: var(--status-idle); }
.terminal-os .kernel-status-dot.unreachable { background: var(--muted); }
.terminal-os .kernel-status-dot.waiting { background: var(--status-waiting); }
.terminal-os .kernel-status-dot.checking { background: color-mix(in srgb, var(--muted) 45%, transparent); }
.terminal-os .loading-mark { flex: 1 1 auto; display: flex; align-items: center; justify-content: center; min-height: 0; min-width: 0; height: 100%; background: var(--panel); pointer-events: none; animation: deferred-placeholder-reveal calc(var(--ms) * 120) ease-out calc(var(--ms) * 300) both; }
.terminal-os [data-deferred-loading="true"] { animation: deferred-placeholder-reveal calc(var(--ms) * 120) ease-out calc(var(--ms) * 300) both; }
.terminal-os .loading-mark[data-loading-revealed="true"] { animation: none; }
.terminal-os .loading-mark-icon { display: block; width: calc(var(--px) * 56); height: calc(var(--px) * 56); opacity: .78; background: url(/assets/cx-monogram.a10c95a59e390da6.svg) center / contain no-repeat; animation: loading-mark-shine calc(var(--ms) * 1800) ease-in-out calc(var(--ms) * 300) infinite; }
@keyframes deferred-placeholder-reveal { from { opacity: 0; } to { opacity: 1; } }
@keyframes loading-mark-shine { 0%, 100% { opacity: .42; transform: scale(.985); } 50% { opacity: .88; transform: scale(1); } }
@media (prefers-reduced-motion: reduce) { .terminal-os .loading-mark { animation: deferred-placeholder-reveal calc(var(--ms) * 1) linear calc(var(--ms) * 300) both; } .terminal-os [data-deferred-loading="true"] { animation: deferred-placeholder-reveal calc(var(--ms) * 1) linear calc(var(--ms) * 300) both; } .terminal-os .loading-mark[data-loading-revealed="true"] { animation: none; } .terminal-os .loading-mark-icon { animation: none; } }
.shell { position: relative; display: grid; width: 100%; height: 100%; color: var(--ink); background: var(--desktop); isolation: isolate; }
/* The Prompt box's growth, written on .shell at every new line. Not inherited: an inherited variable there restyles every element of the page. Unset, the theme's value applies. */
@property --prompt-grown { syntax: "*"; inherits: false; }
.variant-a { grid-template: "system system" var(--system-row-h) "dock desktop" minmax(0, 1fr) "dock prompt" calc(var(--prompt-h) + var(--prompt-grown, var(--prompt-overlay-extra))) / var(--dock-column) minmax(0, 1fr); }
.terminal-os .system-bar { grid-area: system; z-index: var(--z-chrome); display: flex; align-items: center; gap: var(--size-2); min-width: 0; padding: 0 var(--size-5); border-bottom: var(--rule); background: var(--chrome); backdrop-filter: blur(var(--size-18)); }
.terminal-os .bar-button { display: inline-flex; align-items: center; justify-content: center; gap: var(--size-4); height: var(--size-26); padding: 0 var(--size-5); border: var(--line-1) solid transparent; border-radius: var(--density-radius); background: transparent; cursor: var(--cursor-pointer); white-space: nowrap; }
.terminal-os .bar-button { width: var(--size-26); padding: 0; color: color-mix(in srgb, var(--ink) 88%, var(--muted)); }
.terminal-os .bar-button:hover { color: var(--ink); border-color: transparent; background: var(--surface-hover); }
.terminal-os .bar-button.active { color: var(--ink); background: var(--surface-selected); }
.terminal-os :is(.bar-button, .system-window-reference):focus-visible { outline-offset: -1px; }
.terminal-os .system-window-area { position: relative; display: flex; min-width: 0; align-items: center; flex: 1 1 0; }
.terminal-os .system-window-strip { display: flex; min-width: 0; align-items: center; width: 100%; flex: 0 0 auto; gap: var(--size-2); overflow: hidden; scrollbar-width: none; }
.terminal-os .system-window-strip::-webkit-scrollbar { display: none; }
.terminal-os .system-window-reference { display: inline-flex; min-width: var(--size-32); max-width: calc(var(--px) * 180); height: calc(var(--density-row-compact) - var(--size-2)); align-items: center; flex: 0 1 auto; gap: var(--density-pad-block); padding: 0 calc(var(--density-pad-inline) + var(--size-2)); overflow: hidden; border: var(--rule); border-color: transparent; border-radius: calc(var(--density-radius) - calc(var(--px) * 2)); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .system-window-area.collapsed { min-width: var(--density-row-compact); }
.terminal-os .system-window-area.collapsed .system-window-strip { position: absolute; width: 100%; visibility: hidden; pointer-events: none; }
.terminal-os .system-window-reference:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .system-window-reference.active { border-color: var(--line); background: var(--pane-active-header-surface); color: var(--ink); }
.terminal-os .system-window-reference.minimized:not(.active) { border-style: dashed; border-color: var(--line); }
.terminal-os .system-window-reference.minimized:not(.active) .icon { opacity: 0.62; }
.terminal-os .system-window-reference .icon { width: var(--size-13); height: var(--size-13); flex: 0 0 var(--size-13); }
.terminal-os .system-window-reference span { min-width: 0; overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .steady-title::before { content: attr(data-width-of); display: block; height: 0; overflow: hidden; visibility: hidden; }
.terminal-os .steady-title > span { display: block; width: 0; min-width: 100%; text-align: start; }
.terminal-os .provider-icon { display: inline-block; width: var(--size-16); height: var(--size-16); flex: 0 0 auto; fill: currentColor; }
.terminal-os .provider-menu { position: absolute; top: calc(100% + var(--tooltip-offset)); right: 0; z-index: var(--z-menu); width: calc(var(--px) * 224); overflow: hidden; border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: calc(var(--density-radius) + var(--size-2)); background: var(--panel); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .tree, .terminal-os .tree ul { margin: 0; padding: 0; list-style: none; }
.terminal-os .nav-row { width: 100%; min-width: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: color-mix(in srgb, var(--ink) 88%, var(--muted)); text-align: left; text-decoration: none; cursor: var(--cursor-pointer); }
.terminal-os .nav-row:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .nav-row.active, .terminal-os .nav-row.active:hover { background: var(--surface-selected); color: var(--ink); }
.terminal-os .nav-row-primary { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row); padding: var(--density-pad-block) var(--density-pad-inline); }
.terminal-os .nav-row-compact { align-items: center; gap: var(--size-5); min-height: var(--density-row-compact); padding: var(--size-1) calc(var(--density-pad-inline) - var(--size-1)); }
.terminal-os .nav-row-primary > .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
.terminal-os .project-tree-item + .project-tree-item { margin-top: var(--size-1); }
.terminal-os .project-tree-row { display: grid; min-height: var(--density-row); grid-template-columns: minmax(0, 1fr) auto; align-items: center; padding: 0 var(--size-5) 0 0; color: var(--muted); }
.terminal-os .project-tree-open { display: flex; min-width: 0; align-items: center; gap: var(--size-6); padding: var(--size-2) var(--size-7); border: 0; background: transparent; color: inherit; text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .project-tree-open { min-height: var(--density-row); }
.terminal-os .project-tree-open .icon { width: calc(var(--px) * 15); height: calc(var(--px) * 15); flex: 0 0 auto; }
.terminal-os .project-tree-row .tree-name { color: color-mix(in srgb, var(--ink) 78%, var(--muted)); font-weight: 400; }
.terminal-os .project-session-count { min-width: var(--size-18); color: var(--muted); text-align: right; }
.terminal-os .project-tree-actions { display: flex; align-items: center; }
.terminal-os .project-tree-actions { gap: var(--size-1); }
.terminal-os .project-tree-actions .project-disclosure { width: var(--size-30); }
.terminal-os .project-disclosure { display: grid; width: var(--size-24); height: var(--size-24); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .project-disclosure:hover, .terminal-os .project-disclosure:focus-visible { background: var(--surface-selected); color: var(--ink); }
.terminal-os .project-disclosure { position: relative; }
.terminal-os .project-disclosure > span, .terminal-os .project-disclosure > .icon { grid-area: 1 / 1; transition: opacity calc(var(--ms) * 90) ease, transform var(--motion-120) ease; }
.terminal-os .project-disclosure > .icon { width: var(--size-13); height: var(--size-13); opacity: 0; transform: rotate(180deg); }
.terminal-os .project-disclosure.expanded > .icon { transform: rotate(90deg); }
.terminal-os .project-tree-row:hover .project-disclosure > span, .terminal-os .project-tree-row:focus-within .project-disclosure > span { opacity: 0; }
.terminal-os .project-tree-row:hover .project-disclosure > .icon, .terminal-os .project-tree-row:focus-within .project-disclosure > .icon { opacity: 1; }
.terminal-os .project-session-list { margin: 0 0 0 var(--size-12) !important; padding: 0 0 var(--size-1) var(--size-5) !important; border-left: var(--rule); list-style: none; }
.terminal-os .project-tree-row[data-dimmed] .tree-name, .terminal-os .project-tree-row[data-dimmed] .project-session-count { opacity: .55; }
.terminal-os .project-session-list.collapsed { display: none; }
.terminal-os .tree-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .avatar { display: grid; width: var(--size-30); height: var(--size-30); flex: 0 0 auto; place-items: center; border-radius: var(--size-9); background: var(--ink); color: var(--paper); font-family: var(--serif-font); }
.terminal-os .desktop { grid-area: desktop; position: relative; min-width: 0; min-height: 0; overflow: hidden; background: var(--desktop); }
.variant-a .desktop::before { display: none; }
.terminal-os .desktop-home { position: absolute; inset: 0; z-index: var(--z-raised); padding: var(--size-24); overflow: auto; font-family: var(--ui-font); pointer-events: auto; }
.terminal-os .desktop-home[inert] { visibility: hidden; }
.terminal-os .desktop-icon-grid { display: grid; grid-template-columns: repeat(auto-fill, calc(var(--px) * 116)); grid-auto-rows: calc(var(--px) * 126); align-content: start; gap: var(--size-18) var(--size-12); }
.terminal-os .desktop-tile { position: relative; display: grid; width: calc(var(--px) * 116); min-width: 0; height: calc(var(--px) * 126); grid-template-rows: calc(var(--px) * 86) minmax(0, 1fr); align-items: start; justify-items: center; padding: var(--size-4) var(--size-3) var(--size-2); border: 0; border-radius: var(--radius-12); background: transparent; color: var(--ink); cursor: var(--cursor-pointer); text-align: center; }
@media (hover: hover) { .terminal-os .desktop-tile:hover { background: color-mix(in srgb, var(--panel) 48%, transparent); } }
.terminal-os .desktop-tile:focus-visible, .terminal-os .desktop-tile[data-tile-menu-open="true"] { background: color-mix(in srgb, var(--panel) 48%, transparent); }
.terminal-os .desktop-icon-bubble { position: relative; display: grid; width: calc(var(--px) * 76); height: calc(var(--px) * 76); align-self: center; place-items: center; overflow: hidden; border: var(--rule); border-radius: var(--size-20); background: linear-gradient(160deg, color-mix(in srgb, var(--panel) 84%, var(--accent-soft)), color-mix(in srgb, var(--panel) 94%, var(--surface-selected))); }
.terminal-os .desktop-icon-bubble > .icon { z-index: var(--z-raised); width: var(--size-32); height: var(--size-32); color: color-mix(in srgb, var(--accent) 78%, var(--ink)); stroke-width: 1.7; }
.terminal-os .desktop-app-icon > img { z-index: var(--z-raised); width: 70%; height: 70%; min-width: 0; min-height: 0; object-fit: contain; }
.terminal-os .desktop-app-icon > :is(.app-icon-monochrome, .app-icon-monochrome-raster) { z-index: var(--z-raised); width: var(--size-32); height: var(--size-32); min-width: 0; min-height: 0; color: color-mix(in srgb, var(--accent) 78%, var(--ink)); display: block; }
.terminal-os .settings-app-icon { width: var(--size-32); height: var(--size-32); border-radius: var(--size-9); flex: 0 0 auto; box-shadow: none; }
.terminal-os .settings-app-icon::after { display: none; }
.terminal-os .settings-app-icon > :is(.icon, .app-icon-monochrome, .app-icon-monochrome-raster) { width: var(--size-18); height: var(--size-18); }
.terminal-os .settings-app-identity { display: grid; flex: 1 1 auto; min-width: 0; gap: var(--size-1); text-align: left; }
.terminal-os [data-settings-installed-app] { flex-wrap: wrap; }
.terminal-os [data-settings-installed-app] > .settings-app-identity { flex-basis: calc(var(--px) * 120); }
.terminal-os .settings-app-meta { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .desktop-add-icon { border-style: dashed; background: color-mix(in srgb, var(--panel) 88%, var(--accent-soft)); }
.terminal-os .desktop-add-icon > .icon { width: calc(var(--px) * 35); height: calc(var(--px) * 35); }
.terminal-os .desktop-tile-caption { position: relative; display: flex; width: 100%; min-width: 0; align-items: center; justify-content: center; gap: var(--size-4); padding: var(--size-1) var(--size-2) 0; }
.terminal-os .desktop-tile-caption > strong { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; min-width: 0; max-width: 100%; overflow: hidden; font-weight: 500; line-height: 1.35; white-space: normal; overflow-wrap: normal; word-break: normal; text-overflow: ellipsis; }
.terminal-os .eyebrow { margin: 0; color: var(--muted); font-weight: 600; letter-spacing: 0.12em; text-transform: uppercase; }
.terminal-os .room-setup-list { display: grid; }
.terminal-os .room-setup-row { width: 100%; min-width: 0; align-items: center; border: 0; border-bottom: var(--rule); background: transparent; color: var(--ink); text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .room-setup-row:hover { background: var(--surface-hover); }
.terminal-os .room-setup-row { min-height: var(--density-row); display: grid; grid-template-columns: calc(var(--px) * 17) calc(var(--px) * 108) minmax(0, 1fr) var(--size-14); gap: var(--density-gap); padding: var(--size-2); }
.terminal-os .room-setup-row > .icon { width: var(--size-14); height: var(--size-14); color: var(--muted); }
.terminal-os .room-setup-row > .kernel-status-dot { justify-self: center; }
.terminal-os .room-setup-label { color: var(--ink); font-weight: 500; }
.terminal-os .room-setup-row strong { overflow: hidden; color: var(--muted); font-weight: 400; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-setup-row > .icon:last-child:not(:first-child) { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .create-room-button { display: flex; width: 100%; height: calc(var(--px) * 36); align-items: center; justify-content: center; gap: var(--size-7); margin-top: 0; border: 0; border-radius: var(--density-radius); background: var(--action-fill); color: var(--action-label); font-weight: 600; cursor: var(--cursor-pointer); }
.terminal-os .create-room-button:hover:not(:disabled) { background: color-mix(in srgb, var(--action-fill) 92%, var(--action-label)); }
.terminal-os .create-room-button:disabled { opacity: .5; cursor: var(--cursor-default); }
.terminal-os .create-room-button .icon { width: var(--size-14); height: var(--size-14); }
.terminal-os .window-layer { --desktop-tile-gap: var(--size-4); position: absolute; inset: 0; z-index: var(--z-sidebar); overflow: hidden; pointer-events: none; }
.terminal-os .desktop-tile-separator { position: absolute; z-index: var(--z-dropdown); padding: 0; outline: none; border: 0; background: transparent; pointer-events: auto; touch-action: none; cursor: var(--cursor-col-resize); }
.terminal-os .desktop-tile-separator[aria-orientation="horizontal"] { cursor: var(--cursor-row-resize); }
.terminal-os .desktop-tile-separator[aria-disabled="true"] { cursor: var(--cursor-default); }
.terminal-os .window-frame { position: absolute; display: flex; min-width: calc(var(--px) * 310); min-height: calc(var(--px) * 245); flex-direction: column; overflow: hidden; resize: none; border: var(--rule); border-radius: var(--radius-10); background: var(--frame-surface); pointer-events: auto; container-type: size; }
.terminal-os .window-frame.focused:not(.tiled-window) { box-shadow: var(--window-shadow) !important; }
.terminal-os .window-header { display: flex; align-items: center; gap: var(--size-3); min-height: var(--density-row); padding: var(--size-2) var(--size-4); border-bottom: var(--rule); background: var(--window-header-surface); cursor: var(--cursor-default); user-select: none; }
.terminal-os .window-header:active { cursor: var(--cursor-default); }
.terminal-os .window-frame.tiled-window { min-width: 0; min-height: 0; }
.terminal-os .window-kind { display: grid; width: calc(var(--px) * 19); height: calc(var(--px) * 19); place-items: center; border-radius: var(--density-radius); background: var(--accent-soft); color: color-mix(in srgb, var(--accent) 78%, var(--ink)); }
.terminal-os .window-kind .icon { width: var(--size-12); height: var(--size-12); }
.terminal-os .window-title { min-width: 0; }
.terminal-os .window-title strong { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-single-title { display: flex; min-width: 0; align-items: center; flex: 1 1 auto; gap: var(--size-6); overflow: hidden; }
.terminal-os .window-single-title .window-tab-action { margin-left: var(--size-1); }
.terminal-os .window-tabs { display: flex; min-width: 0; align-items: center; flex: 1 1 auto; gap: var(--size-1); overflow-x: auto; overflow-y: hidden; scrollbar-width: none; container-name: window-tabs; container-type: inline-size; }
@container window-tabs (max-width: 240px) { .terminal-os .window-tab:not(.active) .window-tab-action { display: none; } .terminal-os .window-tab:not(.active) { min-width: 0; width: var(--density-row-compact); flex: 0 0 auto; } .terminal-os .window-tab:not(.active) .window-tab-main { position: relative; justify-content: center; gap: 0; padding: 0; } .terminal-os .window-tab:not(.active) .window-tab-main > .agent-dot { position: absolute; top: calc(var(--density-pad-block) / 2); right: calc(var(--density-pad-block) / 2); margin: 0; } .terminal-os .window-tab:not(.active) .window-tab-label { width: 0; overflow: hidden; } .terminal-os .window-tab.active { min-width: calc(var(--density-row) * 2 + var(--density-gap)); flex: 1 1 auto; } }
.terminal-os .window-tab { position: relative; display: flex; min-width: calc(var(--px) * 37); max-width: calc(var(--px) * 245); height: calc(var(--px) * 25); align-items: center; flex: 0 1 auto; overflow: hidden; border: var(--line-1) solid transparent; border-radius: var(--radius-6); color: var(--muted); }
.terminal-os .window-tab:not(.active) + .window-tab:not(.active)::before, .terminal-os .window-tab:last-child:not(.active)::after { position: absolute; z-index: var(--z-lifted); top: var(--size-3); bottom: var(--size-3); width: var(--size-1); background: var(--line); content: ""; pointer-events: none; }
.terminal-os .window-tab:not(.active) + .window-tab:not(.active)::before { left: 0; }
.terminal-os .window-tab:last-child:not(.active)::after { right: 0; }
.terminal-os .window-tab:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .window-tab.active { border-color: var(--line); background: var(--pane-active-header-surface); color: var(--ink); }
.terminal-os .window-tab-main { display: flex; min-width: var(--size-18); height: 100%; align-items: center; flex: 1 1 auto; gap: var(--size-2); padding: 0 var(--size-2); overflow: hidden; border: 0; background: transparent; color: inherit; cursor: var(--cursor-pointer); }
.terminal-os .window-tab-icon { display: grid; width: var(--size-14); height: var(--size-16); flex: 0 0 var(--size-14); place-items: center; border-radius: var(--radius-4); background: var(--accent-soft); color: var(--accent); }
.terminal-os .window-tab-icon .icon { width: var(--size-10); height: var(--size-10); }
/* An App's own icon is a whole picture: it fills the badge and needs no tint behind it. */
.terminal-os .window-app-icon { border-radius: 22%; object-fit: contain; }
.terminal-os :is(.window-tab-icon, .window-kind):has(> .window-app-icon) { background: none; }
.terminal-os .window-tab-icon > .window-app-icon { width: var(--size-14); height: var(--size-14); }
.terminal-os .window-kind > .window-app-icon { width: var(--size-20); height: var(--size-20); }
.terminal-os .window-tab-label { min-width: 0; overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-tab-action { display: grid; width: var(--size-24); height: var(--size-24); flex: 0 0 var(--size-24); padding: 0; place-items: center; border: 0; border-radius: var(--radius-5); background: transparent; color: inherit; cursor: var(--cursor-pointer); }
.terminal-os .window-tab-action:hover, .terminal-os .window-tab-action.active { background: var(--surface-selected); color: var(--ink); }
.terminal-os .window-tab-action .icon { width: calc(var(--px) * 11); height: calc(var(--px) * 11); }
.terminal-os .window-actions { display: flex; align-items: center; gap: var(--size-2); margin-left: auto; padding-left: var(--size-3); }
.terminal-os .window-action { display: grid; width: calc(var(--px) * 23); height: calc(var(--px) * 23); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .window-action:hover { color: var(--ink); background: var(--surface-hover); }
.terminal-os .window-action.active { color: var(--ink); background: var(--surface-selected); }
.terminal-os .window-action .icon { width: var(--size-13); height: var(--size-13); }
.terminal-os .window-body { position: relative; min-width: 0; min-height: 0; flex: 1; overflow: auto; }
.terminal-os .room-canvas { position: relative; display: grid; grid-auto-columns: var(--canvas-column-width, 100%); grid-auto-flow: column dense; grid-auto-rows: minmax(calc(var(--px) * 126), 1fr); grid-template-rows: repeat(var(--canvas-rows, 1), minmax(calc(var(--px) * 126), 1fr)); gap: var(--size-5); min-height: 0; padding: var(--size-6); overflow: auto; background: var(--desktop); overscroll-behavior: contain; }
.terminal-os .agent-pane { position: relative; display: flex; min-width: 0; min-height: calc(var(--px) * 118); flex-direction: column; overflow: hidden; border: var(--rule); border-radius: var(--agent-pane-radius); background: var(--pane-surface); color: var(--ink); box-shadow: var(--window-shadow) !important; transition: opacity var(--motion-140) ease, transform var(--motion-140) ease, box-shadow var(--motion-140) ease, background var(--motion-140) ease; container-name: agent-pane; container-type: inline-size; }
.terminal-os .agent-pane.pane-active { --pane-active-shadow: inset 0 var(--size-8) var(--size-18) color-mix(in srgb, var(--ink) var(--pane-active-shadow-deep), transparent), inset var(--size-6) 0 var(--size-13) color-mix(in srgb, var(--ink) var(--pane-active-shadow-side), transparent), inset calc(var(--px) * -3) calc(var(--px) * -3) var(--size-6) color-mix(in srgb, var(--paper) var(--pane-active-shadow-lift), transparent), inset 0 0 0 var(--px) color-mix(in srgb, var(--ink) var(--pane-active-shadow-edge), transparent); z-index: var(--z-raised); border: var(--rule); border-color: var(--pane-focus-border); border-width: var(--line-2); margin: -1px; background: var(--pane-active-surface); box-shadow: var(--pane-active-shadow) !important; transform: translateY(var(--size-1)); }
.terminal-os .window-frame:not(.focused) .agent-pane.pane-active { border: var(--rule); margin: 0; transform: none; box-shadow: none !important; }
.terminal-os .agent-pane.pane-active .agent-head { background: var(--pane-active-header-surface); }
.terminal-os .agent-pane.pane-active .agent-terminal { background: var(--pane-active-surface); }
.terminal-os .agent-pane.drop-target { border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
.terminal-os .agent-head { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; height: calc(var(--density-row) + var(--density-pad-block)); min-height: calc(var(--density-row) + var(--density-pad-block)); padding: var(--density-pad-block) var(--density-pad-inline); border-bottom: var(--rule); cursor: var(--cursor-default); user-select: none; }
.terminal-os .agent-head > strong { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-head:active { cursor: var(--cursor-default); }
.terminal-os .agent-dot { width: var(--size-7); height: var(--size-7); flex: 0 0 auto; border-radius: 50%; background: transparent; }
.terminal-os .agent-dot.idle { display: none; }
.terminal-os .project-session-count .agent-dot { display: inline-block; vertical-align: middle; }
.terminal-os .agent-dot.unread { background: var(--status-unread); }
.terminal-os .agent-dot.unreachable { border: calc(var(--px) * 1.5) solid var(--muted); background: transparent; }
.terminal-os .agent-dot.waiting { background: var(--status-waiting); }
.terminal-os .agent-dot.error { background: var(--danger); }
.terminal-os .agent-dot.error.agent-dot-labeled { display: inline-flex; width: auto; height: auto; align-items: center; gap: var(--density-pad-block); border-radius: 0; background: transparent; color: var(--danger); font-weight: 500; line-height: 1; white-space: nowrap; }
.terminal-os .agent-dot.error.agent-dot-labeled::before { content: ""; width: var(--size-7); height: var(--size-7); flex: 0 0 auto; border-radius: 50%; background: var(--danger); }
.terminal-os .agent-dot.working { display: inline-block; width: var(--size-9); height: var(--size-9); border: calc(var(--px) * 1.5) solid color-mix(in srgb, var(--ink) 22%, transparent); border-top-color: var(--ink); background: transparent; animation: room-card-spin calc(var(--ms) * 720) linear infinite; }
.terminal-os .agent-head strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-config { position: static; display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-gap); margin-left: auto; color: var(--muted); }
.terminal-os .agent-option-choices { display: grid; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block); }
.terminal-os .agent-option-submenu { position: fixed; top: 0; right: auto; z-index: var(--z-menu); max-height: calc(100vh - (var(--tooltip-offset) * 2)); overflow-y: auto; }
.terminal-os .agent-option-choice { display: flex; min-height: var(--density-row-compact); align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; color: var(--ink); cursor: var(--cursor-pointer); text-align: left; }
.terminal-os .agent-option-choice > span { display: flex; min-width: 0; align-items: center; gap: var(--density-gap); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-option-choice:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agent-option-choice:is(:disabled, [aria-disabled="true"]) { color: color-mix(in srgb, var(--muted) 72%, var(--panel)); cursor: var(--cursor-default); }
.terminal-os .agent-option-choice:is(:disabled, [aria-disabled="true"]):hover { background: transparent; color: color-mix(in srgb, var(--muted) 72%, var(--panel)); }
.terminal-os .agent-option-choice.selected { font-weight: 600 !important; background: var(--surface-selected); color: var(--ink); }
.terminal-os .agent-option-choice .icon, .terminal-os .agent-option-row strong .icon, .terminal-os .room-setup-row strong .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); margin-right: var(--density-gap); vertical-align: middle; }
.terminal-os .agent-option-choice .provider-icon, .terminal-os .agent-option-row strong .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; margin-right: var(--density-gap); vertical-align: middle; }
.terminal-os .model-chooser-menu { width: calc(280 * var(--px)); display: flex; flex-direction: column; overflow: hidden; }
.terminal-os .model-chooser-search { display: flex; align-items: center; gap: var(--size-6); padding: var(--size-6) var(--size-8); border-bottom: var(--rule); color: var(--muted); flex: 0 0 auto; }
.terminal-os .model-chooser-search .icon { width: var(--size-13); height: var(--size-13); flex: 0 0 auto; }
.terminal-os .model-chooser-input { width: 100%; min-width: 0; border: 0; outline: 0; background: transparent; color: var(--ink); font: inherit; }
.terminal-os .model-chooser-input::placeholder { color: color-mix(in srgb, var(--muted) 74%, transparent); }
.terminal-os .model-chooser-list { overflow-y: auto; flex: 1 1 auto; max-height: calc(var(--px) * 320); padding-top: 0; }
.terminal-os .model-chooser-list:not([data-has-sections="true"]) { padding-top: var(--density-pad-block); }
.terminal-os .model-chooser-section, .terminal-os .variant-chooser-section { display: grid; gap: var(--density-pad-block); }
.terminal-os .model-chooser-section + .model-chooser-section, .terminal-os .variant-chooser-section-divided { margin-top: var(--size-4); padding-top: var(--size-5); border-top: var(--rule); }
.terminal-os .choice-section-label { padding: var(--size-2) var(--density-pad-inline); color: var(--muted); letter-spacing: 0.02em; }
.terminal-os .model-chooser-list .choice-section-label { position: sticky; top: 0; z-index: var(--z-raised); background: var(--panel); margin-inline: calc(var(--density-pad-block) * -1); padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-pad-inline) + var(--density-pad-block)) calc(var(--density-pad-block) * 1.25); }
.terminal-os .model-chooser-service { margin-left: auto; flex: 0 1 auto; max-width: 44%; overflow: hidden; color: var(--muted); font-weight: 400; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .model-chooser-empty { padding: var(--size-6) var(--density-pad-inline); color: var(--muted); }
.terminal-os .model-chooser-mode-bar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border-top: var(--rule); background: var(--chrome); }
.terminal-os .model-chooser-mode-label { color: var(--muted); white-space: nowrap; }
.terminal-os .model-chooser-mode-choices { display: inline-flex; gap: var(--density-pad-block); }
.terminal-os .model-chooser-mode-btn { min-height: var(--density-row-compact); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--panel); color: var(--muted); font: inherit; }
.terminal-os .model-chooser-mode-btn.selected { border-color: var(--accent); background: var(--surface-selected); color: var(--ink); font-weight: 500; }
.terminal-os .prompt-speed-bolt { color: var(--accent); }
.terminal-os .pane-status { display: inline-flex; min-width: calc(var(--px) * 15); height: calc(var(--px) * 21); flex: 0 0 auto; align-items: center; justify-content: center; }
.terminal-os .pane-status[data-idle="true"] { display: none; }
.terminal-os .agent-terminal { flex: 1; min-height: 0; padding: var(--size-8); overflow-x: hidden; overflow-y: auto; overscroll-behavior: contain; background: var(--pane-terminal-surface); color: var(--ink); font-family: var(--pane-font); font-weight: 400; line-height: 1.42; cursor: var(--cursor-text); user-select: text; }
.terminal-os .pane-transcript-progress { margin: 0 0 var(--size-6); color: var(--muted); }
.terminal-os .pane-transcript-progress[data-link-down] { margin: 0; padding: var(--density-pad-block) calc(var(--density-pad-inline) + var(--density-pad-block) / 2); border-bottom: var(--rule); background: color-mix(in srgb, var(--status-waiting) 9%, var(--panel)); color: color-mix(in srgb, var(--status-waiting) 32%, var(--ink)); }
.terminal-os .new-room-popup .machine-setup-error { margin: 0; padding: 0 var(--size-8); color: var(--danger); }
.terminal-os .new-room-popup .new-room-status { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); margin: 0; padding: 0 var(--density-gap); color: var(--muted); }
.terminal-os .new-room-popup .new-room-status > span { flex: 1 1 auto; min-width: 0; }
.terminal-os .new-room-popup .new-room-retry { flex: 0 0 auto; padding: 0; border: 0; background: transparent; color: var(--accent); font: inherit; font-weight: 600; white-space: nowrap; cursor: var(--cursor-pointer); }
.terminal-os .app-kernel-footer { display: flex; min-width: 0; min-height: var(--size-26); align-items: center; gap: var(--density-gap); padding: 0 var(--density-pad-inline); border-top: var(--rule); background: var(--chrome); color: var(--muted); }
.terminal-os .app-kernel-footer .kernel-status-dot { flex-shrink: 0; }
/* As high as with its pane overview, which comes and goes with the agents shown: the Room above it keeps its size. */
.terminal-os .room-window-footer { container: room-footer / inline-size; min-height: calc(var(--density-row-compact) + var(--px)); gap: var(--density-gap); flex-wrap: nowrap; overflow: hidden; }
.terminal-os .room-footer-context { display: flex; flex: 1 1 0; min-width: 0; align-items: center; gap: var(--density-gap); overflow: hidden; }
.terminal-os .room-footer-field { display: flex; flex: 0 1 auto; min-width: 0; align-items: center; gap: var(--density-pad-block); padding: var(--size-2) 0; overflow: hidden; border: 0; background: transparent; color: var(--muted); font: inherit; white-space: nowrap; text-overflow: ellipsis; cursor: var(--cursor-default); }
.terminal-os .room-footer-field > .icon, .terminal-os .room-agent-summary > .icon { width: var(--size-12); height: var(--size-12); flex: 0 0 auto; }
.terminal-os .room-footer-view-summary { display: inline-flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); color: var(--muted); white-space: nowrap; }
.terminal-os .room-footer-view-summary > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; }
.terminal-os .room-window-footer .pane-action:focus-visible { outline-offset: calc(var(--density-pad-block) * -0.5); }
.terminal-os .room-footer-field > span:not(.kernel-status-dot) { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-footer-value { min-width: 0; overflow: hidden; color: var(--ink); text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-footer-settings { flex: 0 0 auto; margin-left: auto; }
.terminal-os .session-flyout-panel[hidden] {display: none;}
.terminal-os .session-flyout-panel { position: fixed; z-index: var(--z-menu); width: calc(var(--px) * 236); max-width: calc(100vw - var(--size-16)); max-height: calc(100vh - var(--size-16)); overflow: auto; border: var(--rule); border-radius: var(--size-9); background: color-mix(in srgb, var(--paper) 96%, transparent); color: var(--ink); pointer-events: auto; }
.terminal-os .room-window-settings-menu { inset: auto; width: calc(var(--px) * 176); margin: 0; padding: var(--size-5); font: inherit; }
/* Wide whenever the Room has its Remote jobs row, also while the name is edited or the policy is read: the menu never resizes (UI rule 5). */
.terminal-os .room-window-settings-menu[data-remote-jobs] { width: var(--panel-compact); }
.terminal-os .room-settings-section { padding-block: var(--density-pad-block); margin-block: var(--density-pad-block); border-top: var(--rule); border-bottom: var(--rule); }
.terminal-os .room-settings-section:empty { display: none; }
.terminal-os .room-window-settings-menu .nav-row, .terminal-os .room-window-settings-menu .agent-option-row { width: 100%; }
.terminal-os .room-window-settings-menu .danger, .terminal-os .room-window-settings-menu .danger > .icon { color: var(--danger); }
.terminal-os .room-name-form input { width: 100%; box-sizing: border-box; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .prompt-bar { grid-area: prompt; z-index: var(--z-chrome); display: flex; flex-direction: column; justify-content: flex-end; gap: calc(var(--density-pad-block) / 2); min-width: 0; padding: var(--size-7) var(--size-9); border-top: var(--rule); background: var(--chrome); backdrop-filter: blur(var(--size-20)); }
.terminal-os .prompt-bar[data-phone-folded="true"] > :not(.phone-show-prompt, .phone-folded-voice, style) { display: none; }
.terminal-os .agent-work-stack { container-type: inline-size; display: grid; min-width: 0; min-height: 0; max-height: 50%; flex: 0 1 auto; grid-auto-rows: minmax(var(--size-30), auto); gap: 0; overflow-x: hidden; overflow-y: auto; overscroll-behavior: contain; padding: 0; border-top: var(--rule); scrollbar-color: color-mix(in srgb, var(--muted) 45%, transparent) transparent; scrollbar-width: thin; }
.terminal-os .agent-work-stack[data-has-work-choice="true"] { grid-auto-rows: max-content; align-content: start; max-height: 65%; }
.terminal-os .agent-pane.pane-active .agent-work-stack { background: var(--pane-active-surface); }
.terminal-os :is(.agent-work-item, .pane-work-status) { display: grid; min-width: 0; align-items: center; grid-template-columns: auto minmax(0, 1fr) auto; gap: var(--density-gap); overflow: hidden; border: 0; border-bottom: var(--rule); border-bottom-color: color-mix(in srgb, var(--line) 65%, transparent); border-radius: 0; padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-pad-inline) + var(--density-pad-block)); background: var(--panel); color: var(--ink); }
.terminal-os :is(.agent-work-item, .pane-work-status):last-child { border-bottom: 0; }
.terminal-os .agent-work-item[data-work-choice="true"] { min-height: max-content; border-left: var(--line-2) solid var(--accent); padding-left: calc(var(--density-pad-inline) + var(--density-pad-block) / 2); background: color-mix(in srgb, var(--accent) 5%, var(--panel)); }
.terminal-os .agent-work-item.paused { color: var(--muted); }
.terminal-os .work-copy { display: grid; min-width: 0; flex: 1; gap: var(--size-1); padding: var(--density-pad-block); overflow: hidden; border: 0; border-radius: var(--density-pad-block); background: transparent; color: inherit; cursor: var(--cursor-pointer); font: inherit; line-height: 1; white-space: nowrap; text-align: left; }
.terminal-os :is(.agent-work-item, .pane-work-status) .work-copy { display: flex; height: 100%; align-items: center; padding: 0 var(--density-pad-block) 0 0; }
.terminal-os :is(.agent-work-item, .pane-work-status) .work-kind { overflow: hidden; color: var(--muted); font-weight: 400; line-height: 1.35; text-overflow: ellipsis; white-space: nowrap; }
/* What the person has to do about a trigger, whole and on its own line however narrow the row is. */
.terminal-os .pane-work-status .work-notice { grid-column: 1 / -1; min-width: 0; color: var(--ink); line-height: 1.35; white-space: normal; overflow-wrap: anywhere; }
/* A trigger has up to five actions. In a narrow row they go below its text and wrap, so none is cut off and the sentence stays first. */
@container (max-width: 520px) {
.terminal-os .pane-work-status[data-trigger-row] { grid-template-columns: auto minmax(0, 1fr); }
.terminal-os .pane-work-status[data-trigger-row] .work-notice { order: 1; }
.terminal-os .pane-work-status[data-trigger-row] .work-actions { order: 2; grid-column: 1 / -1; min-width: 0; flex-wrap: wrap; }
}
.terminal-os .work-copy:hover, .terminal-os .work-copy:focus-visible { background: var(--surface-hover); outline: 0; }
.terminal-os .work-copy span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: inherit; overflow-wrap: inherit; color: var(--ink); font-weight: 400; line-height: inherit; }
.terminal-os .work-actions { display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); padding-right: 0; }
/* A phone row has no room beside the text for what a queued prompt waits for: it says so on a second line, in full. */
.terminal-os .pane-work-status .work-wait { grid-column: 1 / -1; color: var(--muted); line-height: 1.35; overflow-wrap: anywhere; }
/* While a queued prompt is sending or explaining a refused steer, omit the "Queued" column so one state shows at a time. */
.terminal-os .pane-work-status[data-sending="true"] { grid-template-columns: minmax(0, 1fr) auto; }
.terminal-os .pane-work-status[data-sending="true"] .work-actions { min-height: calc(var(--density-row-compact) - var(--density-pad-block) / 2); }
.terminal-os .pane-work-status[data-sending="true"] > .work-copy { cursor: var(--cursor-default); }
.terminal-os .pane-work-status[data-sending="true"] > .work-copy:hover { background: transparent; }
.terminal-os .pane-work-status[data-steer-refused="true"] { grid-template-columns: minmax(0, 1fr); }
.terminal-os .pane-work-status > .work-copy.work-steer-refusal { display: flex; flex-direction: column; align-items: flex-start; justify-content: center; gap: var(--size-2); padding: var(--density-pad-block) 0; white-space: normal; cursor: var(--cursor-default); }
.terminal-os .pane-work-status > .work-copy.work-steer-refusal:hover { background: transparent; }
.terminal-os .pane-work-status .work-copy.work-steer-refusal .work-steer-prompt { width: 100%; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.terminal-os .pane-work-status .work-copy.work-steer-refusal .work-steer-note { color: var(--muted); line-height: 1.35; white-space: normal; }
.terminal-os .work-icon-action { display: grid; width: calc(var(--density-row-compact) - var(--density-pad-block)); height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0; place-items: center; border: 0; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; color: color-mix(in srgb, var(--ink) 74%, var(--muted)); cursor: var(--cursor-pointer); }
.terminal-os .work-icon-action:hover:not(:disabled), .terminal-os .work-icon-action:focus-visible:not(:disabled) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .work-icon-action:disabled { opacity: .45; cursor: var(--cursor-default); }
.terminal-os .work-icon-action .icon { width: calc(var(--nav-compact-icon-size) - var(--density-pad-block) / 2); height: calc(var(--nav-compact-icon-size) - var(--density-pad-block) / 2); }
.terminal-os .work-icon-action.work-delete:hover:not(:disabled) { color: var(--danger); }
.terminal-os .work-editor-popup { width: min(calc(var(--px) * 560), calc(100vw - var(--size-28))); }
.terminal-os .work-editor-field { display: grid; gap: var(--density-pad-block); margin-bottom: calc(var(--density-gap) + var(--density-pad-block)); color: var(--muted); }
.terminal-os .work-editor-field input, .terminal-os .work-editor-field textarea { width: 100%; border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-gap) var(--density-pad-inline); outline: 0; background: var(--panel); color: var(--ink); font: inherit; resize: none; }
.terminal-os .work-editor-field input:focus, .terminal-os .work-editor-field textarea:focus { border-color: var(--accent); }
.terminal-os .work-editor-field :is(input, textarea)[aria-invalid="true"], .terminal-os .vault-unlock-form[data-has-alert="true"] .work-editor-field .ui-input { border-color: color-mix(in srgb, var(--danger) 76%, var(--line)); }
.terminal-os :where(input:not([type="checkbox"], [type="radio"], [type="search"]), textarea:not(.prompt-composer)):is(:disabled:not([data-setting-loading]), [readonly]:not(:focus)) { background: color-mix(in srgb, var(--ink) 4%, var(--panel)); border-color: color-mix(in srgb, var(--line) 74%, transparent); color: var(--muted); cursor: var(--cursor-default); }
.terminal-os .work-editor-actions { display: flex; justify-content: flex-end; gap: var(--density-gap); padding-top: calc(var(--density-gap) + var(--density-pad-block)); border-top: var(--rule); }
.terminal-os .work-editor-actions button { display: inline-flex; min-height: var(--density-row); align-items: center; gap: var(--density-gap); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-pad-block) calc(var(--density-gap) + var(--density-pad-block)); background: var(--panel); color: var(--ink); font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .work-editor-actions button:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .work-editor-actions .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .work-editor-actions .work-editor-delete { margin-right: auto; color: var(--danger); }
.terminal-os .work-editor-actions .work-editor-save { border-color: transparent; background: var(--action-fill); color: var(--action-label); }
.terminal-os .work-editor-actions .work-editor-save:disabled { background: color-mix(in srgb, var(--ink) 12%, var(--panel)); color: var(--muted); cursor: var(--cursor-default); }
.terminal-os .prompt-box { display: grid; min-width: 0; width: 100%; height: calc(var(--px) * 42); flex: none; grid-template-columns: minmax(0, 1fr) auto; grid-template-rows: minmax(0, 1fr); column-gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--agent-pane-radius); background: var(--panel); box-shadow: var(--window-shadow) !important; }
.terminal-os .prompt-box.keyboard-focus { outline: var(--line-2) solid var(--accent); outline-offset: -1px; border-color: var(--accent); }
.terminal-os .prompt-composer { grid-column: 1; grid-row: 1; align-self: center; width: 100%; min-width: 0; height: var(--prompt-composer-line-height); padding: 0; resize: none; overflow: hidden; border: 0; outline: 0; background: transparent; color: var(--ink); line-height: var(--prompt-composer-line-height); overflow-wrap: anywhere; }
.terminal-os .prompt-composer.scrollable { overflow-y: auto; scrollbar-width: thin; scrollbar-color: color-mix(in srgb, var(--muted) 55%, transparent) transparent; }
.terminal-os .prompt-composer.scrollable::-webkit-scrollbar { width: var(--size-8); }
.terminal-os .prompt-composer.scrollable::-webkit-scrollbar-track { background: transparent; }
.terminal-os .prompt-composer.scrollable::-webkit-scrollbar-thumb { border: var(--line-2) solid transparent; border-radius: var(--radius-999); background: color-mix(in srgb, var(--muted) 55%, transparent); background-clip: padding-box; }
.terminal-os .prompt-toolbar { display: flex; grid-column: 2; grid-row: 1; align-self: center; align-items: center; gap: var(--size-1); }
.terminal-os .prompt-icon-button { display: grid; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .prompt-icon-button:hover, .terminal-os .prompt-icon-button:focus-visible, .terminal-os .prompt-icon-button.active { background: var(--surface-hover); color: var(--ink); }
.terminal-os .prompt-icon-button .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
.terminal-os .prompt-settings { position: relative; display: flex; width: 100%; min-width: 0; min-height: var(--density-row-compact); flex: none; align-items: center; overflow: hidden; }
.terminal-os .prompt-settings-full { display: flex; width: max-content; align-items: center; gap: var(--size-1); }
.terminal-os .prompt-settings-new-room { overflow-x: auto; }
.terminal-os .prompt-settings.collapsed .prompt-settings-full { position: absolute; visibility: hidden; pointer-events: none; }
.terminal-os .prompt-setting { display: flex; min-width: 0; height: var(--density-row-compact); flex: 0 0 auto; align-items: center; gap: var(--density-gap); padding: 0 var(--density-pad-inline); border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); white-space: nowrap; }
.terminal-os .prompt-setting:hover, .terminal-os .prompt-setting:focus-visible, .terminal-os .prompt-setting[aria-expanded="true"] { background: var(--surface-hover); color: var(--ink); }
.terminal-os .prompt-setting span { overflow: hidden; text-overflow: ellipsis; }
.terminal-os .prompt-setting .icon, .terminal-os .prompt-setting .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .prompt-setting .provider-icon:empty { display: none; }
.terminal-os .prompt-setting .kernel-status-dot { margin-inline: var(--size-4); }
.terminal-os .prompt-file-input { display: none; }
.terminal-os .prompt-composer::placeholder { color: color-mix(in srgb, var(--muted) 74%, transparent); }
.terminal-os .send-button { display: grid; width: var(--size-32); height: var(--size-32); place-items: center; border: 0; border-radius: calc(var(--px) * 9); background: var(--pink); color: var(--on-accent); cursor: var(--cursor-pointer); }
.terminal-os .send-button:disabled { background: var(--surface-selected); color: var(--ink); opacity: .5; cursor: var(--cursor-default); }
.terminal-os .prompt-bar:not([data-has-prompt-settings="true"]) .prompt-box { background: color-mix(in srgb, var(--paper) 68%, var(--panel)); box-shadow: none !important; }
.terminal-os .prompt-bar:not([data-has-prompt-settings="true"]) .prompt-icon-button { opacity: .55; }
.terminal-os .prompt-option-submenu { min-width: calc(var(--px) * 190); }
.terminal-os .send-button .icon { width: var(--size-16); }
/* A message lies over the windows (message-place.ts finds the free place): a row of its own would push every window down when it comes and up again when it goes. */
.terminal-os .toast { position: relative; padding: var(--size-9) var(--size-12); border-bottom: var(--rule); background: var(--ink); color: var(--paper); }
.terminal-os .shell > .toast { position: absolute; z-index: var(--z-toast); width: max-content; max-width: min(calc(var(--px) * 560), calc(100% - calc(var(--px) * 24))); border: var(--rule); border-radius: var(--density-radius); box-shadow: var(--window-shadow); }
.terminal-os .variant-a[data-local-restarted="true"] { grid-template: "system system" var(--system-row-h) "dock notice" auto "dock desktop" minmax(0, 1fr) "dock prompt" calc(var(--prompt-h) + var(--prompt-grown, var(--prompt-overlay-extra))) / var(--dock-column) minmax(0, 1fr); }
@media (max-width: 920px){ .variant-a { --prompt-h: calc(var(--px) * 76); grid-template: "system system" var(--top-h) "dock desktop" minmax(0, 1fr) "dock prompt" calc(var(--prompt-h) + var(--prompt-grown, var(--prompt-overlay-extra))) / var(--dock-column) minmax(0, 1fr); } }
@media (max-width: 920px){ .terminal-os .desktop-home { padding: var(--size-22); } }
.terminal-os .room-shell { position: relative; display: grid; width: 100%; height: 100%; min-width: 0; min-height: 0; }
.terminal-os .room-shell { grid-template-columns: min(var(--inner-panel-width, var(--room-panel-w)), calc(100% - calc(var(--px) * 120))) minmax(0, 1fr); }
.terminal-os .room-workspace { position: relative; display: grid; min-width: 0; min-height: 0; grid-template-rows: minmax(0, 1fr); overflow: hidden; background: var(--desktop); }
.terminal-os .inner-panel { position: relative; z-index: var(--z-overlay); min-width: 0; min-height: 0; overflow: hidden; border-right: var(--rule); background: var(--chrome); }
.terminal-os .room-panel { display: grid; grid-template-rows: auto auto minmax(0, 1fr); }
.terminal-os .workspace-surface { position: relative; min-width: 0; min-height: 0; overflow: hidden; }
.terminal-os .workspace-agents { display: grid; grid-template-rows: minmax(0, 1fr); }
.terminal-os .workspace-surface > .room-canvas { width: 100%; height: 100%; }
.terminal-os .room-pane-overview { position: absolute; z-index: var(--z-sidebar); inset: 0; display: grid; min-width: 0; min-height: 0; overflow: hidden; background: color-mix(in srgb, var(--desktop) 90%, transparent); }
.terminal-os .room-pane-overview-scroll { display: flex; min-width: 0; min-height: 0; align-items: center; padding: var(--size-12); overflow-x: auto; overflow-y: hidden; }
.terminal-os .room-pane-overview-stage { position: relative; flex: 0 0 auto; margin-inline: auto; }
.terminal-os .pane-miniature { position: absolute; display: flex; padding: 0; overflow: hidden; flex-direction: column; border: var(--rule); border-radius: var(--radius-7); background: var(--frame-surface); color: var(--ink); box-shadow: var(--window-shadow) !important; cursor: var(--cursor-pointer); text-align: left; transition: border-color var(--motion-120) ease, transform var(--motion-120) ease; }
.terminal-os .pane-miniature:hover, .terminal-os .pane-miniature:focus-visible { border-color: color-mix(in srgb, var(--ink) 38%, var(--line)); transform: translateY(-2px); }
.terminal-os .pane-miniature-head { display: flex; min-width: 0; min-height: calc(var(--px) * 17); align-items: center; gap: var(--size-4); padding: var(--size-3) var(--size-5); border-bottom: var(--rule); }
.terminal-os .pane-miniature-head .agent-dot { width: var(--size-5); height: var(--size-5); margin-left: auto; }
.terminal-os .pane-miniature-head .agent-dot.working { width: var(--size-7); height: var(--size-7); border-width: var(--line-1); }
.terminal-os .pane-miniature-head strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .pane-miniature-body { display: flex; min-height: 0; flex: 1; flex-direction: column; gap: var(--size-2); padding: var(--size-4) var(--size-5); overflow: hidden; font-family: var(--mono-font); line-height: 1.35; }
.terminal-os .pane-miniature-body span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .pane-miniature-body .icon { width: 1em; height: 1em; vertical-align: middle; }
.terminal-os .pane-miniature-body .dim { color: var(--muted); }
.terminal-os .pane-miniature-body b { color: var(--terminal-prompt); font-weight: 500; }
.terminal-os .window-room { border-color: var(--line); background: var(--frame-surface); }
.terminal-os .window-room.focused { border-color: var(--line); }
.terminal-os .window-frame, .terminal-os .window-frame.focused, .terminal-os .window-room, .terminal-os .window-room.focused { border: var(--rule); }
.terminal-os .window-frame:not(.focused) { border-color: color-mix(in srgb, var(--line) 72%, transparent); }
.terminal-os .window-frame.focused { border-color: color-mix(in srgb, var(--accent) 26%, var(--line)); }
.terminal-os .window-room .window-header { border-color: var(--line); background: var(--window-header-surface); color: var(--ink); }
.terminal-os .window-room .window-kind { background: var(--accent-soft); color: var(--accent); }
.terminal-os .window-room .window-title small, .terminal-os .window-room .window-action { color: var(--muted); }
.terminal-os .window-room .window-action:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .window-room .inner-panel { border-color: var(--line); background: var(--chrome); color: var(--ink); }
.terminal-os .window-room .inner-panel-head, .terminal-os .window-room .inner-panel-content { border-color: var(--line); }
.terminal-os .window-room .inner-panel-head button { color: var(--muted); }
.terminal-os .inner-panel-head { display: flex; height: var(--nav-section-height); align-items: center; justify-content: space-between; padding: 0 var(--density-pad-inline); border-bottom: var(--rule); color: var(--muted); }
.terminal-os .inner-panel-head strong { font-weight: 600; letter-spacing: .06em; text-transform: uppercase; }
.terminal-os .inner-panel-head button { display: grid; width: var(--size-24); height: var(--size-24); padding: 0; place-items: center; border: 0; border-radius: var(--radius-6); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os .inner-panel-head button.active, .terminal-os .inner-panel-head button[aria-pressed="true"] { background: var(--surface-selected); color: var(--ink); }
.terminal-os .inner-panel-head .icon { width: var(--size-13); }
.terminal-os .inner-panel-tabs { display: grid; padding: var(--size-3) var(--size-4); }
.terminal-os .nav-row-action { position: relative; min-width: 0; }
.terminal-os .nav-row-action .nav-row-count { width: calc(var(--px) * 21); flex: 0 0 calc(var(--px) * 21); text-align: center; pointer-events: none; transition: opacity var(--motion-100) ease; }
.terminal-os .nav-row-action:hover > .nav-row-primary:not(.active) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .nav-row-trailing-action { position: absolute; z-index: var(--z-raised); top: 50%; right: var(--density-pad-inline); display: grid; width: var(--size-22); height: var(--size-22); padding: 0; place-items: center; border: 0; border-radius: calc(var(--density-radius) - var(--size-1)); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); opacity: 0; pointer-events: none; transform: translateY(-50%); transition: opacity var(--motion-100) ease, background var(--motion-100) ease, color var(--motion-100) ease; }
.terminal-os .nav-row-trailing-action .icon { width: var(--size-13); height: var(--size-13); }
.terminal-os .nav-row-action:hover .nav-row-count, .terminal-os .nav-row-action:focus-within .nav-row-count { opacity: 0; }
.terminal-os .nav-row-action:hover .nav-row-trailing-action, .terminal-os .nav-row-action:focus-within .nav-row-trailing-action, .terminal-os .nav-row-trailing-action:focus-visible { opacity: 1; pointer-events: auto; }
.terminal-os .inner-panel-collapsed .inner-panel-tabs .nav-row-action .nav-row-trailing-action { visibility: hidden; }
.terminal-os .nav-row-trailing-action:hover { background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); }
.terminal-os .inner-panel-tabs button { text-transform: capitalize; }
.terminal-os .inner-panel-tabs .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
.terminal-os .inner-panel-tabs span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .inner-panel-tabs small { margin-left: auto; }
.terminal-os .inner-panel-content { padding: var(--size-3) var(--size-4); border-top: var(--rule); }
.terminal-os .room-section-items { padding: var(--density-pad-block) 0 var(--density-gap); margin-top: var(--density-pad-block); border-top: var(--rule); flex: 1 1 auto; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
.terminal-os .room-panel-regions { display: flex; width: 100%; min-width: 0; min-height: 0; flex-direction: column; overflow: hidden; }
.terminal-os .room-agent-summary { display: flex; flex: 0 0 auto; min-width: 0; align-items: center; gap: var(--size-5); color: var(--muted); }
.terminal-os .room-agent-summary > .icon { width: var(--size-13); height: var(--size-13); }
.terminal-os .room-agent-summary-items { display: flex; min-width: 0; align-items: center; gap: var(--size-2) var(--size-7); }
.terminal-os .room-agent-summary-item { display: inline-flex; align-items: center; gap: var(--size-3); color: var(--muted); line-height: normal; white-space: nowrap; }
.terminal-os .room-agent-summary-item strong { color: var(--ink); font-weight: 500; }
.terminal-os .room-agent-summary-dot { width: var(--size-7); height: var(--size-7); flex: 0 0 auto; border-radius: 50%; }
.terminal-os .room-agent-summary-dot.idle { background: var(--status-idle); }
.terminal-os .room-agent-summary-dot.done { background: var(--status-unread); }
.terminal-os .room-agent-summary-dot.waiting { background: var(--status-waiting); }
.terminal-os .room-agent-summary-dot.error { background: var(--danger); }
.terminal-os .room-agent-summary-dot.unreachable { border: calc(var(--px) * 1.5) solid var(--muted); background: transparent; }
.terminal-os .inner-list-row { display: flex; }
.terminal-os .inner-list-row strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .inner-list-row small:where(:not(.settings-app-meta)) { margin-left: auto; }
.terminal-os .room-agent-row strong { min-width: 0; }
.terminal-os .room-agent-row { display: grid; min-height: calc(var(--px) * 43); grid-template-columns: minmax(0, 1fr); align-items: stretch; gap: 0; padding-block: var(--size-3); padding-inline: var(--density-pad-inline); }
.terminal-os .room-agent-content { display: grid; min-width: 0; gap: var(--size-1); }
.terminal-os .room-agent-primary, .terminal-os .room-agent-secondary { display: grid; min-width: 0; align-items: center; }
.terminal-os .room-agent-primary { grid-template-columns: minmax(0, 1fr) auto; gap: var(--size-5); }
.terminal-os .room-agent-primary > strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-secondary { grid-template-columns: minmax(0, 1fr) var(--size-20); gap: var(--size-3); color: var(--muted); }
.terminal-os .room-agent-secondary .room-agent-provider { justify-self: end; }
.terminal-os .room-agent-worktree { color: var(--ink); display: grid; min-width: 0; grid-template-columns: var(--nav-compact-icon-size) minmax(0, 1fr); align-items: center; gap: var(--density-pad-block); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-worktree .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .room-agent-worktree > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-route { grid-template-columns: var(--size-7) minmax(0, auto) minmax(0, 1fr); justify-content: start; gap: var(--density-pad-block); color: var(--muted); }
.terminal-os .room-agent-route > span:not(.kernel-status-dot) { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-route > small { margin: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-provider { display: grid; width: var(--size-20); height: var(--size-20); flex: 0 0 var(--size-20); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); }
.terminal-os .room-agent-provider .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .room-agent-state { display: grid; width: var(--size-48); height: var(--size-20); flex: 0 0 var(--size-48); grid-template-columns: minmax(0, 1fr) var(--size-20); align-items: center; color: var(--muted); }
.terminal-os :where(.room-agent-primary[data-active-dot="true"]) > .room-agent-state { width: var(--size-20); flex: 0 0 var(--size-20); }
.terminal-os .room-agent-state > * { grid-area: 1 / 1 / 2 / 3; }
.terminal-os .room-agent-state time { justify-self: end; overflow: hidden; max-width: 100%; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-state .agent-dot { grid-area: 1 / 2; justify-self: center; }
.terminal-os .compact-item-initial { display: none; font-weight: 700; }
.shell-overlay { position: fixed; z-index: var(--z-modal); inset: 0; box-sizing: border-box; display: grid; grid-template-columns: minmax(0, 1fr); padding: calc(var(--px) * 38); place-items: center; background: var(--sheet-shade); backdrop-filter: blur(var(--size-5)); animation: overlay-in var(--motion-160) ease both; }
.terminal-os .app-popup-layer { background: color-mix(in srgb, var(--chrome) 52%, transparent); backdrop-filter: blur(var(--size-8)) saturate(.9); }
@media (min-width: 701px) { .shell-overlay { contain: strict; will-change: transform; backdrop-filter: none; animation: none; } .terminal-os .app-popup-layer { background: color-mix(in srgb, var(--chrome) 72%, transparent); backdrop-filter: none; } }
.terminal-os .app-popup { width: min(calc(var(--px) * 530), calc(100vw - var(--size-32))); max-height: min(calc(var(--px) * 700), calc(100vh - var(--top-h) - var(--prompt-h) - var(--size-32))); overflow: auto; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .app-popup-body { display: grid; gap: var(--density-gap); padding: calc(var(--density-gap) + var(--density-pad-block)); }
.terminal-os .new-room-popup { display: flex; flex-direction: column; overflow: hidden; }
.terminal-os .new-room-popup > [data-new-room] { display: flex; flex-direction: column; flex: 1 1 auto; min-height: 0; gap: 0; padding: 0; overflow: hidden; }
.terminal-os .new-room-popup .new-room-scroll { display: grid; align-content: start; gap: var(--density-gap); flex: 1 1 auto; min-height: 0; overflow: auto; overscroll-behavior: contain; padding: calc(var(--density-gap) + var(--density-pad-block)); }
.terminal-os .new-room-popup .new-room-actions { display: grid; gap: var(--density-gap); flex: 0 0 auto; padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block)) calc(var(--density-gap) + var(--density-pad-block)); border-top: var(--rule); }
.terminal-os .new-room-popup .room-setup-list { border: var(--rule); border-radius: var(--radius-10); background: color-mix(in srgb, var(--panel) 72%, transparent); }
.terminal-os .new-room-popup .room-setup-row { padding-inline: var(--density-pad-inline); padding-block: var(--density-pad-block); border-bottom-color: color-mix(in srgb, var(--line) 55%, transparent); }
.terminal-os .new-room-popup .room-setup-row[data-invalid="true"] { background: color-mix(in srgb, var(--danger) 6%, transparent); }
.terminal-os .new-room-popup .room-setup-row[data-invalid="true"] > .room-setup-label { color: var(--danger); }
.terminal-os .new-room-popup .room-setup-row .room-setup-error { grid-column: 2 / -1; grid-row: 2; padding-bottom: var(--size-2); color: var(--danger); white-space: normal; overflow-wrap: anywhere; text-align: left; }
.terminal-os .new-room-popup .room-setup-row input:not([type="checkbox"]) { min-width: 0; width: 100%; height: var(--size-22); padding: 0; border: 0; background: transparent; color: var(--ink); font: inherit; }
.terminal-os .new-room-popup .room-setup-row .new-room-check { grid-column: 3 / -1; display: inline-flex; align-items: center; cursor: var(--cursor-pointer); }
.terminal-os .new-room-popup .room-setup-row .new-room-check input { margin: 0; }
.terminal-os .new-room-popup .room-setup-row strong > .provider-icon { width: var(--size-14); height: var(--size-14); margin-right: var(--size-6); vertical-align: middle; }
.terminal-os .new-room-popup [data-row="machine"] { cursor: var(--cursor-default); }
.terminal-os .new-room-popup .room-setup-row strong { white-space: normal; overflow-wrap: anywhere; }
/* On a phone every New Room value stands beside its label when it fits, and on its own line under it when it does not. */
@media (max-width: 680px) {
.terminal-os .new-room-popup .room-setup-row:not([data-row="publish"]):not(:has(> input)) { position: relative; display: flex; flex-wrap: wrap; align-content: center; column-gap: calc(var(--density-gap) * 1.5); padding-left: calc(var(--density-pad-inline) + var(--nav-compact-icon-size) + var(--density-pad-block) / 2 + var(--density-gap) * 1.5); padding-right: calc(var(--density-pad-inline) + var(--nav-compact-icon-size) + var(--density-gap) * 1.5); }
.terminal-os .new-room-popup .room-setup-row:not([data-row="publish"]):not(:has(> input)) > :first-child { position: absolute; left: calc(var(--density-pad-inline) + var(--nav-compact-icon-size) / 2); top: 50%; translate: -50% -50%; }
.terminal-os .new-room-popup .room-setup-row:not([data-row="publish"]):not(:has(> input)) > span:nth-child(2) { flex: 0 0 calc(var(--density-row) * 3.6); }
.terminal-os .new-room-popup .room-setup-row:not([data-row="publish"]):not(:has(> input)) > strong { max-width: 100%; }
.terminal-os .new-room-popup .room-setup-row:not([data-row="publish"]):not(:has(> input)) > .icon:last-child:not(:first-child) { position: absolute; right: var(--density-pad-inline); top: 50%; translate: 0 -50%; }
.terminal-os .new-room-popup .room-setup-row:not([data-row="publish"]):not(:has(> input)) > .room-setup-error { flex: 1 0 100%; }
}
.terminal-os .new-room-popup .room-setup-row:last-child { border-bottom: 0; }
.terminal-os .shortcut-sheet { width: min(calc(var(--px) * 850), 100%); max-height: min(calc(var(--px) * 640), 84vh); overflow: auto; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .desks-button { flex: 0 0 auto; }
.terminal-os .system-bar > .machine-chip { margin: 0; width: auto; flex: 0 1 auto; min-width: 0; }
.terminal-os .system-bar:has(> .system-window-area > .system-window-strip > *) > .machine-chip { max-width: calc(192 * var(--px) + var(--machine-name-room, 0px)); }
.terminal-os .machine-chip > span:not(.kernel-status-dot) { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .machine-chip > .machine-chip-warning { flex: 0 0 auto; display: inline-flex; align-items: center; color: var(--status-waiting); }
.terminal-os .room-view-open-menu { position: fixed; z-index: var(--z-menu); top: 0; right: auto; max-height: calc(100vh - var(--size-16)); overflow: auto; }
.terminal-os .room-view-open-menu { width: min(calc(var(--px) * 230), calc(100vw - var(--size-16))); padding: var(--density-pad-inline); }
.terminal-os .room-view-open-menu .nav-row { width: 100%; }
.terminal-os .room-view-open-menu small { margin-left: auto; color: var(--muted); }
.terminal-os .room-view-open-menu .nav-row > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .inner-panel-tabs { max-height: 50%; overflow-y: auto; }
.terminal-os .room-panel .inner-panel-tabs { max-height: none; }
.terminal-os .inner-panel-tabs .room-hidden-trigger { text-transform: none; }
.terminal-os .inner-panel-tabs [data-room-panel="subagents"] { text-transform: none; }
.terminal-os .room-hidden-menu .room-hidden-empty { margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); color: var(--muted); }
.terminal-os .room-hidden .room-hidden-refusal { margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); color: var(--muted); }
.terminal-os .room-hidden-row > .nav-row-primary { cursor: var(--cursor-default); padding-right: calc(var(--density-pad-inline) + calc(var(--px) * 25)); }
.terminal-os .room-hidden-row > .nav-row-primary > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-hidden-row .nav-row-trailing-action { opacity: 1; pointer-events: auto; }
.terminal-os .room-panel { grid-template-rows: auto minmax(0, max-content) minmax(calc(var(--px) * 100), 1fr) auto; }
.terminal-os .room-open-view .room-open-label { flex: 1; }
.terminal-os .room-view-closable > .nav-row-primary { padding-right: calc(var(--density-pad-inline) + calc(var(--px) * 25)); }
.terminal-os .room-card-state { width: var(--size-7); height: var(--size-7); flex: 0 0 auto; border-radius: 50%; background: var(--status-idle); }
.terminal-os .room-card-state.unread { background: var(--status-unread); }
.terminal-os .room-card-state.waiting { background: var(--status-waiting); }
.terminal-os .room-card-state.working { display: inline-block; width: var(--size-9); height: var(--size-9); border: calc(var(--px) * 1.5) solid color-mix(in srgb, var(--ink) 22%, transparent); border-top-color: var(--ink); background: transparent; will-change: transform; animation: room-card-spin calc(var(--ms) * 720) linear infinite; }
.terminal-os .room-agent-summary-item.zero strong { color: var(--muted); }
.terminal-os .room-agent-summary-item.zero .room-card-state.working { border-color: color-mix(in srgb, var(--muted) 48%, transparent); animation: none; will-change: auto; }
.terminal-os .room-card-time { grid-area: 1 / 1; }
.terminal-os .room-card-time { color: var(--muted); white-space: nowrap; }
@media (prefers-reduced-motion: reduce){ .terminal-os .room-card-state.working, .terminal-os .agent-dot.working { animation: none; will-change: auto; } }
.terminal-os .overview-sheet .new-window-card { min-height: calc(var(--px) * 157); place-content: center; justify-items: center; border: var(--rule); border-style: dashed; border-color: color-mix(in srgb, var(--line) 75%, var(--ink)); background: color-mix(in srgb, var(--panel) 74%, transparent); background-clip: padding-box; color: var(--ink); text-align: center; box-shadow: none !important; }
.terminal-os .overview-sheet .new-window-card .icon { color: var(--muted); }
.terminal-os .overview-sheet .new-window-card:hover { border-color: var(--ink); background: var(--frame-surface); color: var(--ink); }
.terminal-os .shortcut-sheet { display: flex; flex-direction: column; width: min(calc(var(--px) * 620), 100%); overflow: hidden; }
.terminal-os .shortcut-sheet > .command-search { flex: none; }
.terminal-os .shortcut-list::after { position: sticky; bottom: 0; display: block; height: calc(var(--density-gap) * 2); margin-top: calc(var(--density-gap) * -1); background: linear-gradient(transparent, var(--paper)); pointer-events: none; content: ""; }
.terminal-os .shortcut-row:hover { background: var(--surface-hover); }
.terminal-os .shortcut-row:last-child { border-bottom: 0; }
.terminal-os .system-providers:empty, .terminal-os .system-providers:empty + .system-divider, .terminal-os .system-accounts > .system-divider:first-child, .terminal-os .system-divider + .system-divider, .terminal-os .system-accounts:empty + .system-divider { display: none; }
@media (max-width: 680px){ .terminal-os { --density-row: var(--top-h); --density-row-compact: var(--top-h); } .terminal-os .bar-button { width: var(--top-h); height: var(--top-h); } .terminal-os .room-setup-row { grid-template-columns: calc(var(--nav-compact-icon-size) + var(--density-pad-block) / 2) calc(var(--density-row) * 3) minmax(0, 1fr) var(--nav-compact-icon-size); } .terminal-os .new-room-popup .room-setup-row { min-height: var(--touch-target); grid-template-columns: calc(var(--nav-compact-icon-size) + var(--density-pad-block) / 2) minmax(calc(var(--density-row) * 3.6), max-content) minmax(0, 1fr) var(--nav-compact-icon-size); column-gap: calc(var(--density-gap) * 1.5); } .terminal-os .new-room-popup .room-setup-row[data-row="publish"] > span { grid-column: 2 / 4; white-space: normal; } .terminal-os .new-room-popup .room-setup-row[data-row="publish"] .new-room-check { grid-column: 4; justify-self: end; } .terminal-os .system-bar { padding-inline: var(--size-10); } .shell-overlay { padding: var(--size-10); } .terminal-os .desktop-home { padding: var(--size-18); } .terminal-os .overview-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } .terminal-os .app-popup-body { padding: calc(var(--density-gap) * 2); gap: calc(var(--density-gap) * 1.25); } .terminal-os .work-editor-field { gap: calc(var(--density-pad-block) * 1.5); margin-bottom: calc(var(--density-gap) * 1.5); } .terminal-os .work-editor-field input { min-height: calc(var(--density-row) + var(--density-gap)); padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)); } .terminal-os .work-editor-field textarea { padding: calc(var(--density-gap) * 1.25) calc(var(--density-pad-inline) + var(--density-pad-block)); } .terminal-os .work-editor-field select { padding-left: calc(var(--density-pad-inline) + var(--density-pad-block)); } .terminal-os .vault-unlock-form .work-editor-field:last-of-type { margin-bottom: var(--density-pad-block); } .terminal-os .vault-unlock-form > .workflow-settings-notice { margin: 0 0 var(--density-gap); min-height: 1.25em; line-height: 1.35; } .terminal-os .work-editor-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--density-gap); padding-top: calc(var(--density-gap) * 1.5); } .terminal-os .work-editor-actions button { justify-content: center; min-height: calc(var(--density-row) + var(--density-pad-block)); padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)); white-space: nowrap; } .terminal-os .work-editor-actions .work-editor-delete { margin-right: 0; border-color: color-mix(in srgb, var(--danger) 38%, var(--line)); } .terminal-os .work-editor-actions > button:only-child, .terminal-os .work-editor-actions > .work-editor-save:is(:nth-child(n+3), :nth-last-child(n+3), :nth-child(n+2):nth-last-child(n+2)) { grid-column: 1 / -1; } }
.device-lock-screen,
dialog.call-layer,
.shell { font-size: var(--ui-text); }
.terminal-os :is(.shell, .device-lock-screen, dialog.call-layer) { line-height: 1.43; }
.device-lock-screen :where(*),
dialog.call-layer :where(*),
.shell :where(:not(:is(.agent-pane, .carry-panel, .center-talk) *)) { font-size: inherit !important; }
.device-lock-screen :where(*),
dialog.call-layer :where(*),
.shell :where(:not(.agent-terminal, .agent-terminal *)) { font-family: var(--ui-font) !important; }
.device-lock-screen :is(.device-lock-date, .device-lock-machine, .device-lock-notice, .device-lock-key-action, .device-lock-shell-only),
dialog.call-layer :is(small, time, .phone-pill-tab-label),
.shell :is(
  .sub-agent-reason,
  .arrangement-tray-label,
  .skill-chip,
  .prompt-file-glyph,
  .prompt-file-name,
  .inner-panel-head strong,
  .desk-preview-window > header,
  .key-binding,
  .shortcut-help,
  [data-dictation-settings] .status-row[role="status"],
  small,
  time,
  .project-session-count,
  .dock-totals,
  .app-tooltip,
  .room-agent-meta,
  .room-agent-worktree,
  .room-agent-route,
  .room-agent-state,
  .room-agent-summary-items,
  .provider-account-usage,
  .session-flyout-node > strong,
  .files-glyph,
  .desk-preview-empty,
  .placeholder-view p,
  .work-kind,
  .work-when,
  .prompt-bar-note,
  .choice-section-label,
  .sub-agent-footer[data-sub-agent-reason],
  .app-tile-badge,
  .device-slider-value,
  .sim-unlock-subtitle,
  .phone-model-sheet-section-label,
  .device-lock-date,
  .device-lock-machine,
  .device-lock-notice,
  .device-lock-key-action,
  .device-lock-shell-only,
  .device-lock-settings-meta,
  .device-lock-sheet-notice,
  .software-update-link,
  .software-update-note,
  .software-update-error,
  .apply-to-all-machines.software-update-inline-all,
  .agents-row-match,
  .kernel-browser-tab-agent-pill,
  .contacts-mycard-sub,
  .contacts-section-letter,
  .contacts-row-sub,
  .contacts-index-btn,
  .contacts-count-footer,
  .contacts-detail-org,
  .contacts-action-label,
  .contacts-card-label,
  .contacts-import-badge,
  .phone-pill-tab-label,
  .new-room-status,
  .room-setup-error,
  .files-sync-pill,
  .files-sync-badge,
  .files-sync-peer,
  .files-sync-note,
  .files-sync-field,
  .slices-sub,
  .center-card-command-approval .ap-code pre,
  .signin-card-subtitle,
  .interaction-problem,
  .interaction-field-error
) {
  font-size: var(--ui-text-small) !important;
  line-height: 1.33;
}
.terminal-os .incoming-call-screen-caller { margin: 0; min-width: 0; line-height: 1.2; font-weight: 700; letter-spacing: -0.01em; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
:is(.shell, dialog.call-layer) .incoming-call-screen-caller { font-size: clamp(var(--display-sm), calc(var(--ui-text) * var(--caller-scale)), var(--display-lg)) !important; }
.shell :is(.agent-pane, .carry-panel, .center-talk) :where(:not(.agent-terminal, .agent-terminal *)) { font-size: var(--ap-small) !important; }
.shell :is(.agent-pane, .carry-panel, .center-talk) :is(small, time, .agent-config) { font-size: var(--ap-meta) !important; }
.terminal-os .shell :is(.agent-pane, .carry-panel, .center-talk) :is(.agent-work-stack, .agent-work-stack *) { font-size: var(--ap-small) !important; }
.terminal-os :is(.agent-pane, .carry-panel) .agent-work-stack :is(.agent-work-item[data-sub-agents-stripe], .agent-work-item[data-sub-agents-stripe] .work-kind, .agent-work-item[data-sub-agents-stripe] .work-copy, .agent-work-item[data-sub-agents-stripe] .work-copy span) { font-size: var(--ap-small) !important; }
.terminal-os .center-talk :is(.agent-terminal, .agent-terminal p) { font-size: var(--ap-meta) !important; }

.shell .agent-pane * { font-family: var(--pane-font) !important; }
.terminal-os .account-menu-layer { position: fixed; z-index: var(--z-menu); inset: 0; }
.terminal-os .top-bar-account-button { padding: 0 var(--density-pad-block); }
.terminal-os .top-bar-account-avatar { width: calc(22 * var(--px)); height: calc(22 * var(--px)); display: inline-grid; place-items: center; border-radius: 50%; border: var(--rule); background: var(--surface-selected); color: var(--ink); font-weight: 600; line-height: 1; }
.terminal-os .top-bar-account-button:hover .top-bar-account-avatar, .terminal-os .top-bar-account-button.active .top-bar-account-avatar { border-color: var(--accent); }
.terminal-os .provider-menu.account-menu { position: absolute; top: calc(var(--top-h) + var(--density-pad-block)); right: var(--density-gap); bottom: auto; left: auto; width: min(calc(236 * var(--px)), calc(100vw - var(--density-gap) * 2)); padding: var(--density-pad-block); }
.terminal-os .account-menu-profile { display: flex; align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); }
.terminal-os .account-menu .avatar { border: var(--rule); background: var(--surface-selected); color: var(--ink); font-weight: 600; }
.terminal-os .account-menu-profile > span:last-child { display: grid; flex: 1 1 auto; min-width: 0; gap: var(--size-3); }
.terminal-os .account-menu-profile > span:last-child > :is(span, strong, small) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .account-menu-profile small { color: var(--muted); }
.terminal-os .account-menu hr { border: 0; border-top: var(--rule); margin: var(--density-pad-block) calc(var(--density-pad-block) * -1); }
.terminal-os .account-menu .nav-row { width: 100%; }
.terminal-os .feature-view { min-height: 100%; padding: var(--size-16); background: var(--panel); }
.terminal-os .placeholder-view { display: grid; min-height: 100%; place-content: center; justify-items: center; gap: var(--density-gap); padding: calc(var(--density-gap) * 4) calc(var(--density-gap) * 3); color: var(--muted); text-align: center; }
.terminal-os .placeholder-view > .icon { width: calc(var(--density-row) + var(--density-gap)); height: calc(var(--density-row) + var(--density-gap)); padding: calc(var(--density-gap) + var(--density-pad-block) / 2); box-sizing: border-box; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: color-mix(in srgb, var(--surface-selected) 45%, var(--panel)); color: var(--muted); }
.terminal-os .placeholder-view :is(h2, h3, strong) { margin: 0; color: var(--ink); font-weight: 500; }
.terminal-os .placeholder-view p { margin: 0; max-width: 38ch; text-wrap: balance; }
.terminal-os .workflow-settings { min-width: 0; color: var(--ink); }
.terminal-os .workflow-settings-muted { color: var(--muted); }
.terminal-os .workflow-settings-button { display: inline-flex; min-height: var(--density-row); flex: 0 0 auto; align-items: center; justify-content: center; gap: var(--density-gap); padding: var(--density-pad-block) calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); background: transparent; color: var(--ink); font-weight: 500; cursor: var(--cursor-pointer); }
.terminal-os .workflow-settings-button:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .workflow-settings-button[aria-expanded="true"] { border-color: var(--accent); background: var(--surface-selected); }
.terminal-os .workflow-settings-button:disabled { background: color-mix(in srgb, var(--ink) 4%, transparent); color: color-mix(in srgb, var(--muted) 74%, var(--panel)); opacity: 1; cursor: var(--cursor-default); }
.terminal-os .workflow-settings-button > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .workflow-settings input:not([type="checkbox"]) { width: 100%; min-width: 0; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os :is(.workflow-settings-button, .command-search), .terminal-os .workflow-settings input:not([type="checkbox"]):not(:focus-visible) { border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); }
.terminal-os .workflow-settings input:not([type="checkbox"]):focus-visible { border-color: var(--accent); }
.terminal-os .workflow-settings input::placeholder { color: var(--muted); }
.terminal-os .workflow-settings-notice { margin: var(--density-gap) 0; line-height: 1.5; color: var(--muted); }
.terminal-os .workflow-settings-notice:is(.error, [role="alert"]) { color: var(--danger); font-weight: 500; }
.terminal-os .workflow-node-field-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--size-5); margin: var(--size-6) 0; }
.terminal-os .workflow-extensions-section { margin-top: var(--size-12); }
.terminal-os .workflow-extensions-section > header, .terminal-os .workflow-extension-copy [data-extension-detail] { color: var(--muted); }
.terminal-os .workflow-extensions-settings .workflow-extension-toggle { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: start; gap: var(--size-8); margin: var(--size-4) 0; padding: var(--size-2) var(--size-4); border-radius: var(--density-radius); }
.terminal-os .workflow-extension-toggle:hover { background: var(--surface-hover); }
.terminal-os .workflow-extension-copy { display: grid; min-width: 0; gap: var(--size-2); }
.terminal-os .workflow-extension-copy > span { overflow: hidden; color: var(--ink); text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .workflow-extensions-loading { display: flex; align-items: center; gap: var(--size-7); margin: var(--size-12) 0; color: var(--muted); }
.terminal-os .workflow-extensions-settings .workflow-settings-notice { white-space: normal; overflow-wrap: anywhere; }
.terminal-os .workflow-extensions-settings [hidden] { display: none !important; }
.terminal-os .workflow-inspector-text { display: grid; gap: var(--size-5); margin: var(--size-8) 0; color: var(--muted); }
.terminal-os .workflow-inspector-check { display: flex; min-height: var(--size-28); align-items: center; gap: var(--size-6); color: var(--ink); }
.terminal-os .workflow-inspector-check input { accent-color: var(--accent); }
.terminal-os .workspace-extensions { overflow: auto; padding: var(--size-8) var(--size-12) var(--size-14); }
@keyframes toast-in{ from { opacity: 0; transform: translateY(-5px); } }
@keyframes overlay-in{ from { opacity: 0; } }
@keyframes room-card-spin{ from { transform: rotate(0deg); } to { transform: rotate(1turn); } }
.terminal-os .transient-chrome-reveal { display: none; }
@media (min-width: 701px) {
.terminal-os .topbar-auto-hide.variant-a { --system-row-h: 0px; }
.terminal-os .topbar-auto-hide.variant-a .system-bar { grid-area: auto; position: absolute; top: 0; right: 0; left: 0; height: var(--top-h); border-bottom-color: transparent; background: transparent; backdrop-filter: none; transform: translateY(calc(-100% + var(--size-6))); transition: transform var(--motion-160) ease var(--motion-260), background-color var(--motion-0) linear calc(var(--ms) * 420), border-color var(--motion-0) linear calc(var(--ms) * 420); }
.terminal-os .topbar-auto-hide .transient-chrome-reveal { position: absolute; z-index: var(--z-chrome); top: 0; right: 0; left: 0; display: grid; width: auto; height: var(--size-8); padding: 0; border: 0; background: transparent; cursor: var(--cursor-default); place-items: start center; }
.terminal-os .topbar-auto-hide .transient-chrome-pill { width: var(--size-28); height: var(--size-2); margin-top: var(--size-2); border-radius: var(--radius-999); background: var(--muted); opacity: .55; transition: opacity var(--motion-120) ease; }
.terminal-os .topbar-auto-hide .system-bar:has(.calendar-clock[aria-expanded=true]), .terminal-os .topbar-auto-hide .system-bar:hover, .terminal-os .topbar-auto-hide .system-bar:has(:focus-visible), .terminal-os .topbar-auto-hide.provider-menu-open .system-bar, .terminal-os .topbar-auto-hide.top-bar-menu-open .system-bar, .terminal-os .topbar-auto-hide:has(.transient-chrome-reveal:hover) .system-bar, .terminal-os .topbar-auto-hide:has(.transient-chrome-reveal:focus-visible) .system-bar { border-bottom-color: var(--line); background: var(--chrome); transform: translateY(0); transition-delay: var(--motion-0); }
.terminal-os .topbar-auto-hide .transient-chrome-reveal:is(:hover, :focus-visible) .transient-chrome-pill, .terminal-os .topbar-auto-hide .system-bar:hover ~ .transient-chrome-reveal .transient-chrome-pill, .terminal-os .topbar-auto-hide .system-bar:has(:focus-visible) ~ .transient-chrome-reveal .transient-chrome-pill, .terminal-os .topbar-auto-hide.provider-menu-open .transient-chrome-pill, .terminal-os .topbar-auto-hide.top-bar-menu-open .transient-chrome-pill { opacity: 0; }
}
.terminal-os .topbar-pin .icon { transition: transform var(--motion-140) ease; }
.terminal-os .topbar-pin.pinned .icon { transform: rotate(90deg); }
.terminal-os .system-bar > :is(.calendar-clock, .status-time) { flex: 0 1e5 auto; }
.terminal-os .system-bar .calendar-clock { display: inline-flex; align-items: center; min-width: min-content; max-width: max-content; overflow: hidden; border: 0; background: transparent; padding: 0; color: inherit; font: inherit; cursor: var(--cursor-pointer); border-radius: var(--density-radius); }
.terminal-os .system-bar .calendar-clock:is(:hover, [aria-expanded=true]) { background: var(--surface-hover); }
.terminal-os .system-bar .status-time { display: inline-flex; flex-flow: row-reverse wrap; align-items: center; align-content: flex-start; justify-content: flex-end; column-gap: calc(6 * var(--px)); row-gap: 0; height: 1.4em; line-height: 1.4; overflow: hidden; min-width: min-content; padding: 0 calc(6 * var(--px)); font-variant-numeric: tabular-nums; }
.terminal-os .system-bar .status-time > time { display: inline-flex; align-items: center; height: 100%; flex: 0 0 auto; white-space: nowrap; }
.terminal-os .system-bar .status-time > small { display: inline-flex; align-items: center; height: 100%; flex: 0 0 auto; min-width: 0; font-size: inherit; color: color-mix(in srgb, var(--ink) 78%, var(--muted)); white-space: nowrap; }
.terminal-os .calendar-popover .calendar-popover-header { justify-content: space-between; }
.terminal-os .calendar-popover .calendar-heading-button { display: inline-flex; align-items: center; border: 0; border-radius: var(--density-radius); background: transparent; padding: calc(var(--px) * 2) calc(var(--px) * 6); margin-inline-start: calc(var(--px) * -6); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); text-align: left; }
.terminal-os .calendar-popover .calendar-heading-button:hover { background: var(--surface-hover); }
.terminal-os .calendar-popover .calendar-grid { display: grid; grid-template-columns: auto repeat(7, minmax(0, 1fr)); align-items: center; text-align: center; row-gap: calc(var(--px) * 2); }
.terminal-os .calendar-popover .calendar-weekday { padding-bottom: calc(var(--px) * 3); color: var(--muted); font-size: 0.78em; font-weight: 500; }
.terminal-os .calendar-popover .calendar-week-num { grid-column: 1; align-self: center; padding-inline-end: calc(var(--px) * 6); color: var(--muted); opacity: 0.68; font-size: 0.75em; font-variant-numeric: tabular-nums; user-select: none; }
.terminal-os .calendar-popover .calendar-day-cell { position: relative; display: flex; flex-direction: column; justify-content: flex-start; align-items: center; gap: 0; width: 100%; min-width: 0; min-height: calc(var(--px) * 34); padding: calc(var(--px) * 3) calc(var(--px) * 2) calc(var(--px) * 2); border: 0; border-radius: var(--density-radius); background: transparent; color: color-mix(in srgb, var(--ink) 88%, var(--muted)); font: inherit; font-variant-numeric: tabular-nums; cursor: var(--cursor-pointer); }
.terminal-os .calendar-popover .calendar-day-cell:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .calendar-popover .calendar-day-cell.active:not([aria-current="date"]) { background: var(--surface-selected); color: var(--ink); font-weight: 600; }
.terminal-os .calendar-popover .calendar-day-num { display: inline-grid; flex: none; place-items: center; width: calc(var(--px) * 22); height: calc(var(--px) * 22); border-radius: 50%; line-height: 1; }
.terminal-os .calendar-popover .calendar-day-cell[aria-current="date"] .calendar-day-num { border: calc(var(--px) * 1.5) solid var(--action-fill); color: var(--ink); font-weight: 600; }
.terminal-os .calendar-popover .calendar-day-cell[aria-current="date"][aria-pressed="true"] { background: transparent; }
.terminal-os .calendar-popover .calendar-day-cell[aria-current="date"][aria-pressed="true"]:hover { background: var(--surface-hover); }
.terminal-os .calendar-popover .calendar-day-cell[aria-current="date"][aria-pressed="true"] .calendar-day-num { border-color: transparent; background: var(--action-fill); color: var(--action-label); font-weight: 600; }
.terminal-os .calendar-popover .calendar-day-dot { flex: none; width: calc(var(--px) * 4); height: calc(var(--px) * 4); margin-top: calc(var(--px) * 3); border-radius: 50%; background: var(--accent); }
.terminal-os .calendar-popover .calendar-agenda-row { display: grid; grid-template-columns: minmax(calc(var(--px) * 56), auto) minmax(0, 1fr); align-items: baseline; column-gap: calc(var(--px) * 8); text-align: left; }
.terminal-os .calendar-popover .calendar-agenda-time { color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.terminal-os .calendar-popover .calendar-agenda-title { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink); }
.terminal-os .calendar-popover .calendar-popover-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--density-gap); padding-top: var(--density-pad-block); }
.terminal-os .calendar-popover .calendar-popover-actions .nav-row { justify-content: center; gap: var(--size-5); padding-inline: var(--size-6); white-space: nowrap; }
.terminal-os .calendar-popover .calendar-popover-actions .calendar-new-entry { background: var(--action-fill); color: var(--action-label); font-weight: 500; }
.terminal-os .calendar-popover .calendar-popover-actions .calendar-new-entry:hover { background: color-mix(in srgb, var(--action-fill) 90%, var(--action-label)); color: var(--action-label); }
.terminal-os .system-accounts { display: flex; align-items: center; gap: var(--size-2); margin-left: auto; flex: 0 0 auto; min-width: min-content; }
.terminal-os .system-accounts > * { flex: 0 0 auto; }
.terminal-os .provider-divider { flex: 0 0 var(--size-1); }
.terminal-os .system-divider { flex: 0 0 var(--size-1); width: var(--size-1); height: var(--size-16); margin: 0 var(--size-3); background: var(--line); }
.terminal-os .agent-config-details { position: static; display: block; flex: 0 0 auto; }
.terminal-os .agent-config-menu-trigger { display: grid; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; cursor: var(--cursor-pointer); }
.terminal-os .agent-config-menu-trigger:hover, .terminal-os .agent-config-menu-trigger[aria-expanded="true"] { background: var(--surface-selected); color: var(--ink); }
.terminal-os .agent-config-details .provider-icon { width: var(--size-13); height: var(--size-13); }
.terminal-os .agent-options-menu { position: absolute; z-index: var(--z-dropdown); top: calc(var(--density-row) + var(--density-pad-block)); right: var(--density-pad-inline); width: max-content; min-width: min(calc(var(--room-panel-w) + var(--density-gap) * 10), calc(100% - (var(--density-pad-inline) * 2))); max-width: calc(100% - (var(--density-pad-inline) * 2)); overflow: hidden; border: var(--rule); border-color: color-mix(in srgb, var(--line) 82%, var(--ink)); border-radius: calc(var(--density-radius) + var(--density-pad-block) / 2); background: var(--panel); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .agent-row-options-menu { position: fixed; top: 0; right: auto; z-index: var(--z-menu); max-width: calc(100vw - (var(--density-gap) * 2)); }
/* A menu opened from a row inside a popup or carried panel stands on the menu layer above modals and sheets. */
.terminal-os .shell-overlay ~ .agent-row-options-menu,
.terminal-os .agent-row-options-menu[data-carried-options],
.terminal-os .agent-option-submenu[data-carried-options] { z-index: var(--z-menu); }
.terminal-os .agent-option-list { display: grid; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block); }
.terminal-os .agent-details-option-list + .agent-routing-details, .terminal-os .agent-details-actions { border-top: var(--rule); }
.terminal-os .nav-row.details-expanded { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agent-details-option-list:empty { display: none; }
.terminal-os .agent-details-option-list:empty + .agent-details-actions { border-top: 0; }
.terminal-os .agent-option-row { display: grid; width: 100%; min-height: var(--density-row-compact); align-items: center; grid-template-columns: auto minmax(0, 1fr) auto; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; color: inherit; text-align: left; list-style: none; }
.terminal-os .agent-option-row > span { color: var(--muted); text-align: left; white-space: nowrap; }
.terminal-os .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); flex: 0 0 auto; }
.terminal-os .agent-option-row strong { display: inline-flex; align-items: center; justify-content: safe flex-end; gap: var(--density-pad-block); max-width: 100%; min-width: 0; overflow: hidden; font-weight: 600; text-align: right; white-space: nowrap; }
.terminal-os .agent-option-row strong > .agent-option-value { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-option-row strong .icon { margin-right: 0; flex: 0 0 auto; }
.terminal-os .agent-option-row:has(> .agent-option-after-turn) { row-gap: calc(var(--density-pad-block) / 2); }
.terminal-os .agent-option-row:has(> .agent-option-after-turn) > .icon { grid-column: 3; grid-row: 1; }
.terminal-os .agent-option-row > .agent-option-after-turn { grid-column: 1 / 3; grid-row: 2; justify-self: end; color: var(--muted); line-height: 1.2; white-space: nowrap; }
.terminal-os .prompt-settings-collapsed { display: none; width: 100%; min-width: 0; align-items: center; gap: var(--size-1); }
.terminal-os .prompt-settings.collapsed .prompt-settings-collapsed { display: flex; }
/* Names give way only in a full row, one after another: the shrink weights are far enough apart that the next starts at the last one's floor. */
.terminal-os .prompt-settings-collapsed .prompt-setting-worktree { flex: 0 1e18 auto; min-width: calc(var(--nav-compact-icon-size) + var(--density-pad-inline) * 2); }
.terminal-os .prompt-settings-collapsed .prompt-setting-kernel { flex: 0 1e6 auto; min-width: calc(var(--nav-compact-icon-size) + var(--density-pad-inline) * 2); }
.terminal-os .prompt-settings-collapsed .prompt-setting-kernel:has(.machine-name-split) { min-width: calc(var(--nav-compact-icon-size) + var(--density-gap) + var(--density-pad-inline) * 2 + 3.6em); }
.terminal-os .prompt-settings-collapsed .prompt-settings-compact { display: grid; flex: 0 1 auto; grid-auto-flow: column; grid-template-columns: auto minmax(0, max-content); }
.terminal-os .prompt-settings-collapsed .prompt-compact-model { grid-column: 2; }
.terminal-os .agent-inline-pending { background: var(--surface-hover); color: transparent; user-select: none; }
.terminal-os .app-tooltip { position: fixed; z-index: var(--z-tooltip); padding: var(--tooltip-pad-block) var(--tooltip-pad-inline); border-radius: var(--tooltip-radius); background: var(--ink); color: var(--paper); font-weight: 500; line-height: 1; opacity: 0; pointer-events: none; transform: scale(.98); transform-origin: center; transition: opacity var(--motion-100) ease, transform var(--motion-100) ease; white-space: nowrap; }
.terminal-os .app-tooltip.multiline { white-space: pre-line; line-height: 1.4; }
.terminal-os .app-tooltip.visible { opacity: 1; transform: scale(1); }
.terminal-os .window-preview-surface { position: absolute; top: 0; left: 0; width: 200%; height: 200%; overflow: hidden; background: var(--desktop); container-type: size; pointer-events: none; transform: scale(.5); transform-origin: top left; user-select: none; }

.terminal-os .window-resize-handle { position: absolute; z-index: var(--z-dropdown); display: block; touch-action: none; }
.terminal-os .resize-n, .terminal-os .resize-s { right: var(--size-9); left: var(--size-9); height: var(--size-8); cursor: var(--cursor-ns-resize); }
.terminal-os .resize-n { top: 0; }
.terminal-os .resize-s { bottom: 0; }
.terminal-os .resize-e, .terminal-os .resize-w { top: var(--size-9); bottom: var(--size-9); width: var(--size-8); cursor: var(--cursor-ew-resize); }
.terminal-os .resize-e { right: 0; }
.terminal-os .resize-w { left: 0; }

.terminal-os .resize-ne, .terminal-os .resize-se, .terminal-os .resize-sw, .terminal-os .resize-nw { width: var(--size-12); height: var(--size-12); }
.terminal-os .resize-ne { top: 0; right: 0; cursor: var(--cursor-nesw-resize); }
.terminal-os .resize-se { right: 0; bottom: 0; cursor: var(--cursor-nwse-resize); }
.terminal-os .resize-sw { bottom: 0; left: 0; cursor: var(--cursor-nesw-resize); }
.terminal-os .resize-nw { top: 0; left: 0; cursor: var(--cursor-nwse-resize); }
.terminal-os .work-countdown, .terminal-os .work-state { min-width: 3ch; color: var(--muted); font-variant-numeric: tabular-nums; text-align: right; }
.terminal-os .work-countdown + .work-countdown, .terminal-os .work-state + .work-countdown, .terminal-os .work-countdown + .work-state { margin-left: var(--size-6); }
/* Row 1264: Room Browser audio markers (Window tab, Desk overview, Desks button dot); pill/menu row styles load with browser-audio-indicator.tsx. */
.terminal-os .browser-audio-menu { position: fixed; z-index: var(--z-menu); top: calc(var(--system-row-h) + var(--size-6)); right: calc(var(--density-gap) * 2); width: min(calc(var(--px) * 320), calc(100vw - var(--density-gap) * 3)); padding: var(--size-6); border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .window-tab-audio, .terminal-os .system-window-audio { display: inline-grid; flex: none; width: calc(var(--px) * 20); height: calc(var(--px) * 20); padding: 0; border: 0; border-radius: 50%; background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--accent); cursor: var(--cursor-pointer); place-items: center; }
.terminal-os .window-tab-audio:hover, .terminal-os .system-window-audio:hover { background: color-mix(in srgb, var(--accent) 24%, transparent); }
.terminal-os .window-tab-audio .icon, .terminal-os .system-window-audio .icon { width: calc(var(--px) * 12); height: calc(var(--px) * 12); }
.terminal-os .desk-card.playing-audio { box-shadow: var(--window-shadow) !important; outline: var(--px) solid color-mix(in srgb, var(--accent) 48%, var(--line)); outline-offset: 0; }
.terminal-os .desk-card-actions { display: inline-flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); }
.terminal-os .desk-audio-button { display: inline-flex; height: calc(var(--px) * 24); align-items: center; gap: var(--density-pad-block); padding: 0 calc(var(--px) * 7); border: var(--rule); border-color: color-mix(in srgb, var(--accent) 42%, var(--line)); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--accent) 12%, var(--panel)); color: var(--accent); font: inherit; font-weight: 550; cursor: var(--cursor-pointer); }
.terminal-os .desk-audio-button:hover { background: color-mix(in srgb, var(--accent) 22%, var(--panel)); }
.terminal-os .desk-audio-button .icon { width: calc(var(--px) * 12); height: calc(var(--px) * 12); }
.terminal-os .desks-button { position: relative; }
.terminal-os .desks-audio-dot { position: absolute; top: var(--density-pad-block); right: var(--density-pad-block); width: calc(var(--px) * 6); height: calc(var(--px) * 6); border-radius: 50%; background: var(--accent); pointer-events: none; }
`
