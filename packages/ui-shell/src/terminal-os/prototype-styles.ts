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
.terminal-os .window-drag-ghost { position: fixed !important; z-index: 10001 !important; top: 0 !important; left: 0 !important; margin: 0 !important; opacity: 0.58; pointer-events: none; }
.terminal-os .desktop-favorite-tile .desktop-tile-caption { justify-content: center; padding-inline: 19px; }
.terminal-os .desktop-favorite-tile .desktop-tile-caption > strong { width: 100%; text-align: center; }
.terminal-os .desktop-tile-star { position: absolute; top: 0; right: 1px; display: grid; width: 17px; height: 17px; place-items: center; padding: 0; border: 0; border-radius: 5px; background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .desktop-tile-star:hover, .terminal-os .desktop-tile-star:focus-visible { background: var(--surface-hover); color: var(--ink); outline: 0; }
.terminal-os .desktop-tile-open { position: absolute; z-index: 1; inset: 0; padding: 0; border: 0; border-radius: inherit; background: transparent; cursor: pointer; }
.terminal-os .desktop-favorite-tile .desktop-tile-star { z-index: 2; }
.terminal-os .desktop-favorite-tile:has(> .desktop-tile-open:focus-visible) { background: color-mix(in srgb, var(--panel) 48%, transparent); }
.terminal-os .desktop-tile-star .icon { width: 12px; height: 12px; fill: currentColor; }
.terminal-os .inner-panel-head-actions, .terminal-os .inner-panel-layout-actions { display: flex; align-items: center; gap: 1px; }
.terminal-os .inner-panel-head-actions { margin-left: auto; }
.terminal-os .inner-panel-layout-actions { padding-right: 3px; margin-right: 2px; border-right: var(--rule); }
.terminal-os .inner-panel-head button { display: grid; width: 24px; height: 24px; padding: 0; place-items: center; border: 0; border-radius: 6px; background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .inner-panel-collapsed .inner-panel-head { justify-content: center; padding: 0; }
.terminal-os .inner-panel-collapsed .inner-panel-head strong, .terminal-os .inner-panel-collapsed .inner-panel-layout-actions, .terminal-os .inner-panel-collapsed .inner-panel-content:not(.room-section-items) { display: none; }
.terminal-os .inner-panel-collapsed .inner-panel-width-splitter { display: none; }
.terminal-os .desk-preview-window-body { position: relative; min-width: 0; min-height: 0; overflow: hidden; }
.terminal-os .desk-preview-window-body > div { position: absolute; top: 0; left: 0; width: 300%; height: 300%; overflow: hidden; transform: scale(.333333); transform-origin: top left; }
.terminal-os .command-search { display: flex; height: calc(var(--density-row) + var(--density-gap)); align-items: center; gap: var(--density-gap); margin: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) var(--density-gap); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); }
.terminal-os .command-search:focus-within { border-color: var(--accent); outline: calc(var(--density-pad-block) / 2) solid var(--accent); outline-offset: -1px; }
.terminal-os .command-search:focus-within > .icon { color: var(--ink); }
.terminal-os .command-search input::-webkit-search-cancel-button { appearance: none; }
.terminal-os .command-search input { border-radius: 0; min-width: 0; flex: 1; height: 100%; border: 0; outline: 0; background: transparent; color: var(--ink); }
.terminal-os .inner-panel-width-splitter { position: absolute; z-index: 9; top: 0; bottom: 0; left: calc(min(var(--inner-panel-width), calc(100% - 120px)) - 3px); width: 7px; cursor: ew-resize; touch-action: none; }

.terminal-os .project-view { min-height: 100%; padding: 7px; background: color-mix(in srgb, var(--desktop) 40%, var(--paper)); }
.terminal-os .project-room-grid { display: grid; grid-template-columns: repeat(auto-fill, 116px); grid-auto-rows: 126px; align-content: start; gap: 18px 12px; }
.terminal-os .project-room-tile { font-family: "Instrument Sans", "Avenir Next", sans-serif; }
.terminal-os { position: fixed; inset: 0; color-scheme: light; ${tokenDeclarations()} ${layerDeclarations()} ${structureDeclarations()} }
.terminal-os * { box-sizing: border-box; }
.terminal-os *, .terminal-os *::before, .terminal-os *::after { box-shadow: none !important; text-shadow: none !important; }
.terminal-os :focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.terminal-os :focus-visible:where(input:not([type="checkbox"], [type="radio"], [type="range"]), select, textarea) { outline-offset: -1px; border-color: var(--accent); }
.terminal-os button, .terminal-os input, .terminal-os textarea { font: inherit; }
.terminal-os button { color: inherit; }
.terminal-os .icon { width: 19px; height: 19px; flex: 0 0 auto; fill: none; stroke: currentColor; stroke-width: 1.65; stroke-linecap: round; stroke-linejoin: round; }
.terminal-os .kernel-status-dot { display: inline-block; width: 7px; height: 7px; flex: 0 0 7px; border-radius: 50%; background: var(--status-idle); }
.terminal-os .kernel-status-dot.unreachable { background: var(--muted); }
.terminal-os .kernel-status-dot.checking { background: color-mix(in srgb, var(--muted) 45%, transparent); }
.terminal-os .loading-mark { flex: 1 1 auto; display: flex; align-items: center; justify-content: center; min-height: 0; min-width: 0; height: 100%; background: var(--panel); }
.terminal-os .loading-mark-icon { display: block; width: 56px; height: 56px; opacity: .78; background: url(/assets/cx-monogram.a10c95a59e390da6.svg) center / contain no-repeat; animation: loading-mark-shine 1.8s ease-in-out infinite; }
@keyframes loading-mark-shine { 0%, 100% { opacity: .42; transform: scale(.985); } 50% { opacity: .88; transform: scale(1); } }
@media (prefers-reduced-motion: reduce) { .terminal-os .loading-mark-icon { animation: none; } }
.shell { position: relative; display: grid; width: 100%; height: 100%; color: var(--ink); background: var(--desktop); isolation: isolate; }
.variant-a { grid-template: "system system" var(--system-row-h) "dock desktop" minmax(0, 1fr) "dock prompt" calc(var(--prompt-h) + var(--prompt-overlay-extra)) / var(--dock-column) minmax(0, 1fr); }
.terminal-os .system-bar { grid-area: system; z-index: 80; display: flex; align-items: center; gap: 2px; min-width: 0; padding: 0 5px; border-bottom: var(--rule); background: var(--chrome); backdrop-filter: blur(18px); }
.terminal-os .bar-button { display: inline-flex; align-items: center; justify-content: center; gap: 4px; height: 26px; padding: 0 5px; border: 1px solid transparent; border-radius: var(--density-radius); background: transparent; cursor: pointer; white-space: nowrap; }
.terminal-os .bar-button { width: 26px; padding: 0; color: color-mix(in srgb, var(--ink) 88%, var(--muted)); }
.terminal-os .bar-button:hover { color: var(--ink); border-color: transparent; background: var(--surface-hover); }
.terminal-os .bar-button.active { color: var(--ink); background: var(--surface-selected); }
.terminal-os :is(.bar-button, .system-window-reference):focus-visible { outline-offset: -1px; }
.terminal-os .system-window-area { position: relative; display: flex; min-width: 0; align-items: center; flex: 1 1 auto; }
.terminal-os .system-window-strip { display: flex; min-width: 0; align-items: center; width: 100%; flex: 0 0 auto; gap: 2px; overflow: hidden; scrollbar-width: none; }
.terminal-os .system-window-strip::-webkit-scrollbar { display: none; }
.terminal-os .system-window-reference { display: inline-flex; min-width: 32px; max-width: 180px; height: calc(var(--density-row-compact) - 2px); align-items: center; flex: 0 1 auto; gap: var(--density-pad-block); padding: 0 calc(var(--density-pad-inline) + 2px); overflow: hidden; border: var(--rule); border-color: transparent; border-radius: calc(var(--density-radius) - 2px); background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .system-window-area.collapsed { min-width: var(--density-row-compact); }
.terminal-os .system-window-area.collapsed .system-window-strip { position: absolute; width: 100%; visibility: hidden; pointer-events: none; }
.terminal-os .system-window-reference:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .system-window-reference.active { border-color: var(--line); background: var(--pane-active-header-surface); color: var(--ink); }
.terminal-os .system-window-reference.minimized:not(.active) { border-style: dashed; border-color: var(--line); }
.terminal-os .system-window-reference.minimized:not(.active) .icon { opacity: 0.62; }
.terminal-os .system-window-reference .icon { width: 13px; height: 13px; flex: 0 0 13px; }
.terminal-os .system-window-reference span { min-width: 0; overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .provider-icon { display: inline-block; width: 16px; height: 16px; flex: 0 0 auto; fill: currentColor; }
.terminal-os .provider-menu { position: absolute; top: calc(100% + var(--tooltip-offset)); right: 0; z-index: 140; width: 224px; overflow: hidden; border: var(--rule); border-color: color-mix(in srgb, var(--line) 84%, var(--ink)); border-radius: calc(var(--density-radius) + 2px); background: var(--panel); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .tree, .terminal-os .tree ul { margin: 0; padding: 0; list-style: none; }
.terminal-os .nav-row { width: 100%; min-width: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: color-mix(in srgb, var(--ink) 88%, var(--muted)); text-align: left; text-decoration: none; cursor: pointer; }
.terminal-os .nav-row:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .nav-row.active, .terminal-os .nav-row.active:hover { background: var(--surface-selected); color: var(--ink); }
.terminal-os .nav-row-primary { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row); padding: var(--density-pad-block) var(--density-pad-inline); }
.terminal-os .nav-row-compact { align-items: center; gap: 5px; min-height: var(--density-row-compact); padding: 1px calc(var(--density-pad-inline) - 1px); }
.terminal-os .nav-row-primary > .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
.terminal-os .project-tree-item + .project-tree-item { margin-top: 1px; }
.terminal-os .project-tree-row { display: grid; min-height: var(--density-row); grid-template-columns: minmax(0, 1fr) auto; align-items: center; padding: 0 5px 0 0; color: var(--muted); }
.terminal-os .project-tree-open { display: flex; min-width: 0; align-items: center; gap: 6px; padding: 2px 7px; border: 0; background: transparent; color: inherit; text-align: left; cursor: pointer; }
.terminal-os .project-tree-open { min-height: var(--density-row); }
.terminal-os .project-tree-open .icon { width: 15px; height: 15px; flex: 0 0 auto; }
.terminal-os .project-tree-row .tree-name { color: color-mix(in srgb, var(--ink) 78%, var(--muted)); font-weight: 400; }
.terminal-os .project-session-count { min-width: 18px; color: var(--muted); text-align: right; }
.terminal-os .project-tree-actions { display: flex; align-items: center; }
.terminal-os .project-tree-actions { gap: 1px; }
.terminal-os .project-tree-actions .project-disclosure { width: 30px; }
.terminal-os .project-disclosure { display: grid; width: 24px; height: 24px; padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .project-disclosure:hover, .terminal-os .project-disclosure:focus-visible { background: var(--surface-selected); color: var(--ink); }
.terminal-os .project-disclosure { position: relative; }
.terminal-os .project-disclosure > span, .terminal-os .project-disclosure > .icon { grid-area: 1 / 1; transition: opacity 90ms ease, transform 120ms ease; }
.terminal-os .project-disclosure > .icon { width: 13px; height: 13px; opacity: 0; transform: rotate(180deg); }
.terminal-os .project-disclosure.expanded > .icon { transform: rotate(90deg); }
.terminal-os .project-tree-row:hover .project-disclosure > span, .terminal-os .project-tree-row:focus-within .project-disclosure > span { opacity: 0; }
.terminal-os .project-tree-row:hover .project-disclosure > .icon, .terminal-os .project-tree-row:focus-within .project-disclosure > .icon { opacity: 1; }
.terminal-os .project-session-list { margin: 0 0 0 12px !important; padding: 0 0 1px 5px !important; border-left: var(--rule); list-style: none; }
.terminal-os .project-tree-row[data-dimmed] .tree-name, .terminal-os .project-tree-row[data-dimmed] .project-session-count { opacity: .55; }
.terminal-os .project-session-list.collapsed { display: none; }
.terminal-os .tree-name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .avatar { display: grid; width: 30px; height: 30px; flex: 0 0 auto; place-items: center; border-radius: 9px; background: var(--ink); color: var(--paper); font-family: "Newsreader", Georgia, serif; }
.terminal-os .desktop { grid-area: desktop; position: relative; min-width: 0; min-height: 0; overflow: hidden; background: var(--desktop); }
.variant-a .desktop::before { display: none; }
.terminal-os .desktop-home { position: absolute; inset: 0; z-index: 1; padding: 24px; overflow: auto; font-family: "Instrument Sans", "Avenir Next", sans-serif; pointer-events: auto; }
.terminal-os .desktop-home[inert] { visibility: hidden; }
.terminal-os .desktop-icon-grid { display: grid; grid-template-columns: repeat(auto-fill, 116px); grid-auto-rows: 126px; align-content: start; gap: 18px 12px; }
.terminal-os .desktop-tile { position: relative; display: grid; width: 116px; min-width: 0; height: 126px; grid-template-rows: 86px minmax(0, 1fr); align-items: start; justify-items: center; padding: 4px 3px 2px; border: 0; border-radius: 12px; background: transparent; color: var(--ink); cursor: pointer; text-align: center; }
@media (hover: hover) { .terminal-os .desktop-tile:hover { background: color-mix(in srgb, var(--panel) 48%, transparent); } }
.terminal-os .desktop-tile:focus-visible, .terminal-os .desktop-tile[data-tile-menu-open="true"] { background: color-mix(in srgb, var(--panel) 48%, transparent); }
.terminal-os .desktop-icon-bubble { position: relative; display: grid; width: 76px; height: 76px; align-self: center; place-items: center; overflow: hidden; border: var(--rule); border-radius: 21px; background: linear-gradient(160deg, color-mix(in srgb, var(--panel) 84%, var(--accent-soft)), color-mix(in srgb, var(--panel) 94%, var(--surface-selected))); box-shadow: 0 2px 6px color-mix(in srgb, var(--ink) 8%, transparent); }
.terminal-os .desktop-icon-bubble > .icon { z-index: 1; width: 31px; height: 31px; color: color-mix(in srgb, var(--accent) 78%, var(--ink)); stroke-width: 1.7; }
.terminal-os .desktop-app-icon > img { z-index: 1; width: 70%; height: 70%; min-width: 0; min-height: 0; object-fit: contain; }
.terminal-os .settings-app-icon { width: 32px; height: 32px; border-radius: 9px; flex: 0 0 auto; box-shadow: none; }
.terminal-os .settings-app-icon::after { display: none; }
.terminal-os .settings-app-icon > .icon { width: 18px; height: 18px; }
.terminal-os .settings-app-identity { display: grid; flex: 1 1 auto; min-width: 0; gap: 1px; text-align: left; }
.terminal-os .settings-app-meta { color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .desktop-add-icon { border-style: dashed; background: color-mix(in srgb, var(--panel) 88%, var(--accent-soft)); box-shadow: 0 2px 6px color-mix(in srgb, var(--ink) 6%, transparent); }
.terminal-os .desktop-add-icon > .icon { width: 35px; height: 35px; }
.terminal-os .desktop-tile-caption { position: relative; display: flex; width: 100%; min-width: 0; align-items: center; justify-content: center; gap: 4px; padding: 1px 2px 0; }
.terminal-os .desktop-tile-caption > strong { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; min-width: 0; max-width: 100%; overflow: hidden; font-weight: 500; line-height: 1.35; white-space: normal; overflow-wrap: normal; word-break: normal; text-overflow: ellipsis; }
.terminal-os .eyebrow { margin: 0; color: var(--muted); font-weight: 600; letter-spacing: 0.12em; text-transform: uppercase; }
.terminal-os .room-setup-list { display: grid; }
.terminal-os .room-setup-row { width: 100%; min-width: 0; align-items: center; border: 0; border-bottom: var(--rule); background: transparent; color: var(--ink); text-align: left; cursor: pointer; }
.terminal-os .room-setup-row:hover { background: var(--surface-hover); }
.terminal-os .room-setup-row { min-height: var(--density-row); display: grid; grid-template-columns: 17px 108px minmax(0, 1fr) 14px; gap: var(--density-gap); padding: 2px; }
.terminal-os .room-setup-row > .icon { width: 14px; height: 14px; color: var(--muted); }
.terminal-os .room-setup-row > .kernel-status-dot { justify-self: center; }
.terminal-os .room-setup-label { color: var(--ink); font-weight: 500; }
.terminal-os .room-setup-row strong { overflow: hidden; color: var(--muted); font-weight: 400; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-setup-row > .icon:last-child:not(:first-child) { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .create-room-button { display: flex; width: 100%; height: 36px; align-items: center; justify-content: center; gap: 7px; margin-top: 0; border: 0; border-radius: var(--density-radius); background: var(--action-fill); color: var(--action-label); font-weight: 600; cursor: pointer; }
.terminal-os .create-room-button:hover:not(:disabled) { background: color-mix(in srgb, var(--action-fill) 92%, var(--action-label)); }
.terminal-os .create-room-button:disabled { opacity: .5; cursor: default; }
.terminal-os .create-room-button .icon { width: 14px; height: 14px; }
.terminal-os .window-layer { --desktop-tile-gap: 4px; position: absolute; inset: 0; z-index: 10; overflow: hidden; pointer-events: none; }
.terminal-os .desktop-tile-separator { position: absolute; z-index: 35; padding: 0; outline: none; border: 0; background: transparent; pointer-events: auto; touch-action: none; cursor: col-resize; }
.terminal-os .desktop-tile-separator[aria-orientation="horizontal"] { cursor: row-resize; }
.terminal-os .desktop-tile-separator[aria-disabled="true"] { cursor: default; }
.terminal-os .window-frame { position: absolute; display: flex; min-width: 310px; min-height: 245px; flex-direction: column; overflow: hidden; resize: none; border: var(--rule); border-radius: 10px; background: var(--frame-surface); pointer-events: auto; container-type: size; }
.terminal-os .window-frame.focused:not(.tiled-window) { box-shadow: var(--window-shadow) !important; }
.terminal-os .window-header { display: flex; align-items: center; gap: 3px; min-height: var(--density-row); padding: 2px 4px; border-bottom: var(--rule); background: var(--window-header-surface); cursor: default; user-select: none; }
.terminal-os .window-header:active { cursor: default; }
.terminal-os .window-frame.tiled-window { min-width: 0; min-height: 0; }
.terminal-os .window-kind { display: grid; width: 19px; height: 19px; place-items: center; border-radius: var(--density-radius); background: var(--accent-soft); color: color-mix(in srgb, var(--accent) 78%, var(--ink)); }
.terminal-os .window-kind .icon { width: 12px; height: 12px; }
.terminal-os .window-title { min-width: 0; }
.terminal-os .window-title strong { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-single-title { display: flex; min-width: 0; align-items: center; flex: 1 1 auto; gap: 6px; overflow: hidden; }
.terminal-os .window-single-title .window-tab-action { margin-left: 1px; }
.terminal-os .window-tabs { display: flex; min-width: 0; align-items: center; flex: 1 1 auto; gap: 1px; overflow-x: auto; overflow-y: hidden; scrollbar-width: none; container-name: window-tabs; container-type: inline-size; }
@container window-tabs (max-width: 240px) { .terminal-os .window-tab:not(.active) .window-tab-action { display: none; } .terminal-os .window-tab:not(.active) { min-width: 0; width: var(--density-row-compact); flex: 0 0 auto; } .terminal-os .window-tab:not(.active) .window-tab-main { position: relative; justify-content: center; gap: 0; padding: 0; } .terminal-os .window-tab:not(.active) .window-tab-main > .agent-dot { position: absolute; top: calc(var(--density-pad-block) / 2); right: calc(var(--density-pad-block) / 2); margin: 0; } .terminal-os .window-tab:not(.active) .window-tab-label { width: 0; overflow: hidden; } .terminal-os .window-tab.active { min-width: calc(var(--density-row) * 2 + var(--density-gap)); flex: 1 1 auto; } }
.terminal-os .window-tab { position: relative; display: flex; min-width: 37px; max-width: 245px; height: 25px; align-items: center; flex: 0 1 auto; overflow: hidden; border: 1px solid transparent; border-radius: 6px; color: var(--muted); }
.terminal-os .window-tab:not(.active) + .window-tab:not(.active)::before, .terminal-os .window-tab:last-child:not(.active)::after { position: absolute; z-index: 2; top: 3px; bottom: 3px; width: 1px; background: var(--line); content: ""; pointer-events: none; }
.terminal-os .window-tab:not(.active) + .window-tab:not(.active)::before { left: 0; }
.terminal-os .window-tab:last-child:not(.active)::after { right: 0; }
.terminal-os .window-tab:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .window-tab.active { border-color: var(--line); background: var(--pane-active-header-surface); color: var(--ink); }
.terminal-os .window-tab-main { display: flex; min-width: 18px; height: 100%; align-items: center; flex: 1 1 auto; gap: 2px; padding: 0 2px; overflow: hidden; border: 0; background: transparent; color: inherit; cursor: pointer; }
.terminal-os .window-tab-icon { display: grid; width: 14px; height: 16px; flex: 0 0 14px; place-items: center; border-radius: 4px; background: var(--accent-soft); color: var(--accent); }
.terminal-os .window-tab-icon .icon { width: 10px; height: 10px; }
.terminal-os .window-tab-label { min-width: 0; overflow: hidden; font-weight: 600; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-tab-action { display: grid; width: 24px; height: 24px; flex: 0 0 24px; padding: 0; place-items: center; border: 0; border-radius: 5px; background: transparent; color: inherit; cursor: pointer; }
.terminal-os .window-tab-action:hover, .terminal-os .window-tab-action.active { background: var(--surface-selected); color: var(--ink); }
.terminal-os .window-tab-action .icon { width: 11px; height: 11px; }
.terminal-os .window-actions { display: flex; align-items: center; gap: 2px; margin-left: auto; padding-left: 3px; }
.terminal-os .window-action { display: grid; width: 23px; height: 23px; padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .window-action:hover { color: var(--ink); background: var(--surface-hover); }
.terminal-os .window-action.active { color: var(--ink); background: var(--surface-selected); }
.terminal-os .window-action .icon { width: 13px; height: 13px; }
.terminal-os .window-body { position: relative; min-width: 0; min-height: 0; flex: 1; overflow: auto; }
.terminal-os .room-canvas { --canvas-gap: 5px; --canvas-padding: 6px; position: relative; display: grid; grid-auto-columns: var(--canvas-column-width, 100%); grid-auto-flow: column dense; grid-auto-rows: minmax(126px, 1fr); grid-template-rows: repeat(var(--canvas-rows, 1), minmax(126px, 1fr)); gap: var(--canvas-gap); min-height: 0; padding: var(--canvas-padding); overflow: auto; background: var(--desktop); overscroll-behavior: contain; }
.terminal-os .agent-pane { position: relative; display: flex; min-width: 0; min-height: 118px; flex-direction: column; overflow: hidden; border: var(--rule); border-radius: var(--agent-pane-radius); background: var(--pane-surface); color: var(--ink); box-shadow: var(--window-shadow) !important; transition: opacity 140ms ease, transform 140ms ease, box-shadow 140ms ease, background 140ms ease; container-name: agent-pane; container-type: inline-size; }
.terminal-os .agent-pane.pane-active { z-index: 1; border: var(--rule); border-color: var(--pane-focus-border); border-width: 2px; margin: -1px; background: var(--pane-active-surface); box-shadow: inset 0 8px 18px color-mix(in srgb, var(--ink) var(--pane-active-shadow-deep), transparent), inset 6px 0 13px color-mix(in srgb, var(--ink) var(--pane-active-shadow-side), transparent), inset -3px -3px 6px color-mix(in srgb, var(--paper) var(--pane-active-shadow-lift), transparent), inset 0 0 0 1px color-mix(in srgb, var(--ink) var(--pane-active-shadow-edge), transparent) !important; transform: translateY(1px); }
.terminal-os .window-frame:not(.focused) .agent-pane.pane-active { border: var(--rule); margin: 0; transform: none; box-shadow: none !important; }
.terminal-os .agent-pane.pane-active .agent-head { background: var(--pane-active-header-surface); }
.terminal-os .agent-pane.pane-active .agent-terminal { background: var(--pane-active-surface); }
.terminal-os .agent-pane.drop-target { border-color: color-mix(in srgb, var(--accent) 45%, var(--line)); }
.terminal-os .agent-head { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; height: calc(var(--density-row) + var(--density-pad-block)); min-height: calc(var(--density-row) + var(--density-pad-block)); padding: var(--density-pad-block) var(--density-pad-inline); border-bottom: var(--rule); cursor: default; user-select: none; }
.terminal-os .agent-head > strong { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-head:active { cursor: default; }
.terminal-os .agent-dot { width: 7px; height: 7px; flex: 0 0 auto; border-radius: 50%; background: transparent; }
.terminal-os .agent-dot.idle { display: none; }
.terminal-os .project-session-count .agent-dot { display: inline-block; vertical-align: middle; }
.terminal-os .agent-dot.unread { background: var(--status-unread); }
.terminal-os .agent-dot.unreachable { border: 1.5px solid var(--muted); background: transparent; }
.terminal-os .agent-dot.waiting { background: var(--status-waiting); }
.terminal-os .agent-dot.error { display: grid; width: 10px; height: 12px; place-items: center; border-radius: 0; background: transparent; color: var(--danger); line-height: 1; }
.terminal-os .agent-dot.working { width: 9px; height: 9px; border: 1.5px solid color-mix(in srgb, var(--ink) 22%, transparent); border-top-color: var(--ink); background: transparent; animation: room-card-spin 720ms linear infinite; }
.terminal-os .agent-head strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-config { position: static; display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-gap); margin-left: auto; color: var(--muted); }
.terminal-os .agent-option-choices { display: grid; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block); }
.terminal-os .agent-option-submenu { position: fixed; top: 0; right: auto; z-index: 260; max-height: calc(100vh - (var(--tooltip-offset) * 2)); overflow-y: auto; }
.terminal-os .agent-option-choice { display: flex; min-height: var(--density-row-compact); align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; color: var(--ink); cursor: pointer; text-align: left; }
.terminal-os .agent-option-choice > span { display: flex; min-width: 0; align-items: center; gap: var(--density-gap); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-option-choice:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agent-option-choice:is(:disabled, [aria-disabled="true"]) { color: color-mix(in srgb, var(--muted) 72%, var(--panel)); cursor: default; }
.terminal-os .agent-option-choice:is(:disabled, [aria-disabled="true"]):hover { background: transparent; color: color-mix(in srgb, var(--muted) 72%, var(--panel)); }
.terminal-os .agent-option-choice.selected { font-weight: 600 !important; background: var(--surface-selected); color: var(--ink); }
.terminal-os .agent-option-choice .icon, .terminal-os .agent-option-row strong .icon, .terminal-os .room-setup-row strong .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); margin-right: var(--density-gap); vertical-align: middle; }
.terminal-os .agent-option-choice .provider-icon, .terminal-os .agent-option-row strong .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; margin-right: var(--density-gap); vertical-align: middle; }
.terminal-os .model-chooser-menu { width: calc(280 * var(--px)); display: flex; flex-direction: column; overflow: hidden; }
.terminal-os .model-chooser-search { display: flex; align-items: center; gap: 6px; padding: 6px 8px; border-bottom: var(--rule); color: var(--muted); flex: 0 0 auto; }
.terminal-os .model-chooser-search .icon { width: 13px; height: 13px; flex: 0 0 auto; }
.terminal-os .model-chooser-input { width: 100%; min-width: 0; border: 0; outline: 0; background: transparent; color: var(--ink); font: inherit; }
.terminal-os .model-chooser-input::placeholder { color: color-mix(in srgb, var(--muted) 74%, transparent); }
.terminal-os .model-chooser-list { overflow-y: auto; flex: 1 1 auto; max-height: 320px; padding-top: 0; }
.terminal-os .model-chooser-list:not(:has(.choice-section-label)) { padding-top: var(--density-pad-block); }
.terminal-os .model-chooser-section, .terminal-os .variant-chooser-section { display: grid; gap: var(--density-pad-block); }
.terminal-os .model-chooser-section + .model-chooser-section, .terminal-os .variant-chooser-section-divided { margin-top: 4px; padding-top: 5px; border-top: var(--rule); }
.terminal-os .choice-section-label { padding: 2px var(--density-pad-inline); color: var(--muted); letter-spacing: 0.02em; }
.terminal-os .model-chooser-list .choice-section-label { position: sticky; top: 0; z-index: var(--z-raised); background: var(--panel); margin-inline: calc(var(--density-pad-block) * -1); padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-pad-inline) + var(--density-pad-block)) calc(var(--density-pad-block) * 1.25); }
.terminal-os .model-chooser-service { margin-left: auto; flex: 0 1 auto; max-width: 44%; overflow: hidden; color: var(--muted); font-weight: 400; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .model-chooser-empty { padding: 6px var(--density-pad-inline); color: var(--muted); }
.terminal-os .model-chooser-mode-bar { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border-top: var(--rule); background: var(--chrome); }
.terminal-os .model-chooser-mode-label { color: var(--muted); white-space: nowrap; }
.terminal-os .model-chooser-mode-choices { display: inline-flex; gap: var(--density-pad-block); }
.terminal-os .model-chooser-mode-btn { min-height: var(--density-row-compact); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--tooltip-radius); background: var(--panel); color: var(--muted); font: inherit; }
.terminal-os .model-chooser-mode-btn.selected { border-color: var(--accent); background: var(--surface-selected); color: var(--ink); font-weight: 500; }
.terminal-os .prompt-speed-bolt { color: var(--accent); }
.terminal-os .pane-status { display: grid; width: 15px; height: 21px; flex: 0 0 15px; place-items: center; }
.terminal-os .pane-status:has(> .agent-dot.idle) { display: none; }
.terminal-os .agent-terminal { flex: 1; min-height: 0; padding: 8px; overflow-x: hidden; overflow-y: auto; overscroll-behavior: contain; background: var(--pane-terminal-surface); color: var(--ink); font-family: "Bitstream Vera Sans", sans-serif; font-weight: 400; line-height: 1.42; cursor: text; user-select: text; }
.terminal-os .pane-transcript-progress { margin: 0 0 6px; color: var(--muted); }
.terminal-os .pane-transcript-progress[data-link-down] { margin: 0; padding: var(--density-pad-block) calc(var(--density-pad-inline) + var(--density-pad-block) / 2); border-bottom: var(--rule); background: color-mix(in srgb, var(--status-waiting) 9%, var(--panel)); color: color-mix(in srgb, var(--status-waiting) 32%, var(--ink)); }
.terminal-os .new-room-popup .machine-setup-error { margin: 0; padding: 0 8px; color: var(--danger); }
.terminal-os .new-room-popup .new-room-status { display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); margin: 0; padding: 0 var(--density-gap); color: var(--muted); }
.terminal-os .new-room-popup .new-room-retry { padding: 0; border: 0; background: transparent; color: var(--accent); font-weight: 600; cursor: var(--cursor-pointer); }
.terminal-os .app-kernel-footer { display: flex; min-width: 0; min-height: var(--app-footer-height, 26px); align-items: center; gap: var(--density-gap); padding: 0 var(--density-pad-inline); border-top: var(--rule); background: var(--chrome); color: var(--muted); }
.terminal-os .app-kernel-footer .kernel-status-dot { flex-shrink: 0; }
.terminal-os .room-window-footer { container: room-footer / inline-size; gap: var(--density-gap); flex-wrap: nowrap; overflow: hidden; }
.terminal-os .room-footer-context { display: flex; flex: 1 1 0; min-width: 0; align-items: center; gap: var(--density-gap); overflow: hidden; }
.terminal-os .room-footer-field { display: flex; flex: 0 1 auto; min-width: 0; align-items: center; gap: var(--density-pad-block); padding: 2px 0; overflow: hidden; border: 0; background: transparent; color: var(--muted); font: inherit; white-space: nowrap; text-overflow: ellipsis; cursor: default; }
.terminal-os .room-footer-field > .icon, .terminal-os .room-agent-summary > .icon { width: 12px; height: 12px; flex: 0 0 auto; }
.terminal-os .room-footer-view-summary { display: inline-flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); color: var(--muted); white-space: nowrap; }
.terminal-os .room-footer-view-summary > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); flex: 0 0 auto; }
.terminal-os .room-window-footer .pane-action:focus-visible { outline-offset: calc(var(--density-pad-block) * -0.5); }
.terminal-os .room-footer-field > span:not(.kernel-status-dot) { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-footer-value { min-width: 0; overflow: hidden; color: var(--ink); text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-footer-settings { flex: 0 0 auto; margin-left: auto; }
.terminal-os .session-flyout-panel[hidden] {display: none;}
.terminal-os .session-flyout-panel { position: fixed; z-index: 400; width: 236px; max-width: calc(100vw - 16px); max-height: calc(100vh - 16px); overflow: auto; border: var(--rule); border-radius: 9px; background: color-mix(in srgb, var(--paper) 96%, transparent); color: var(--ink); pointer-events: auto; }
.terminal-os .room-window-settings-menu { inset: auto; width: 176px; margin: 0; padding: 5px; font: inherit; }
/* Wide whenever the Room has its Remote jobs row, also while the name is edited or the policy is read: the menu never resizes (UI rule 5). */
.terminal-os .room-window-settings-menu[data-remote-jobs] { width: var(--panel-compact); }
.terminal-os .room-settings-section { padding-block: var(--density-pad-block); margin-block: var(--density-pad-block); border-top: var(--rule); border-bottom: var(--rule); }
.terminal-os .room-settings-section:empty { display: none; }
.terminal-os .room-window-settings-menu .nav-row, .terminal-os .room-window-settings-menu .agent-option-row { width: 100%; }
.terminal-os .room-window-settings-menu .danger, .terminal-os .room-window-settings-menu .danger > .icon { color: var(--danger); }
.terminal-os .room-name-form input { width: 100%; box-sizing: border-box; padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--paper); color: var(--ink); font: inherit; }
.terminal-os .prompt-bar { grid-area: prompt; z-index: 90; display: flex; flex-direction: column; justify-content: flex-end; gap: calc(var(--density-pad-block) / 2); min-width: 0; padding: 7px 9px; border-top: var(--rule); background: var(--chrome); backdrop-filter: blur(20px); }
.terminal-os .prompt-bar[data-phone-folded="true"] > :not(.phone-show-prompt, style) { display: none; }
.terminal-os .agent-work-stack { container-type: inline-size; display: grid; min-width: 0; min-height: 0; max-height: 50%; flex: 0 1 auto; grid-auto-rows: minmax(30px, auto); gap: 0; overflow-x: hidden; overflow-y: auto; overscroll-behavior: contain; padding: 0; border-top: var(--rule); scrollbar-color: color-mix(in srgb, var(--muted) 45%, transparent) transparent; scrollbar-width: thin; }
.terminal-os .agent-work-stack:has(.work-choice) { grid-auto-rows: max-content; align-content: start; max-height: 65%; }
.terminal-os .agent-pane.pane-active .agent-work-stack { background: var(--pane-active-surface); }
.terminal-os :is(.agent-work-item, .pane-work-status) { display: grid; min-width: 0; align-items: center; grid-template-columns: auto minmax(0, 1fr) auto; gap: var(--density-gap); overflow: hidden; border: 0; border-bottom: var(--rule); border-bottom-color: color-mix(in srgb, var(--line) 65%, transparent); border-radius: 0; padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-pad-inline) + var(--density-pad-block)); background: var(--panel); color: var(--ink); }
.terminal-os .agent-work-item:has(> .work-when):has(> .work-actions) { grid-template-columns: auto minmax(0, 1fr) auto auto; }
.terminal-os :is(.agent-work-item, .pane-work-status):last-child { border-bottom: 0; }
.terminal-os .agent-work-item:has(:is(.work-choice, [data-usage-limit-action])) { min-height: max-content; border-left: 2px solid var(--accent); padding-left: calc(var(--density-pad-inline) + var(--density-pad-block) / 2); background: color-mix(in srgb, var(--accent) 5%, var(--panel)); }
.terminal-os .agent-work-item.paused { color: var(--muted); }
.terminal-os .work-copy { display: grid; min-width: 0; flex: 1; gap: 1px; padding: var(--density-pad-block); overflow: hidden; border: 0; border-radius: var(--density-pad-block); background: transparent; color: inherit; cursor: pointer; font: inherit; line-height: 1; white-space: nowrap; text-align: left; }
.terminal-os :is(.agent-work-item, .pane-work-status) .work-copy { display: flex; height: 100%; align-items: center; padding: 0 var(--density-pad-block) 0 0; }
.terminal-os :is(.agent-work-item, .pane-work-status) .work-kind { overflow: hidden; color: var(--muted); font-weight: 400; line-height: 1.35; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .work-copy:hover, .terminal-os .work-copy:focus-visible { background: var(--surface-hover); outline: 0; }
.terminal-os .work-copy span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: inherit; overflow-wrap: inherit; color: var(--ink); font-weight: 400; line-height: inherit; }
.terminal-os .work-actions { display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); padding-right: 0; }
.terminal-os .work-icon-action { display: grid; width: calc(var(--density-row-compact) - var(--density-pad-block)); height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0; place-items: center; border: 0; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; color: color-mix(in srgb, var(--ink) 74%, var(--muted)); cursor: pointer; }
.terminal-os .work-icon-action:hover, .terminal-os .work-icon-action:focus-visible { background: var(--surface-hover); color: var(--ink); }
.terminal-os .work-icon-action .icon { width: calc(var(--nav-compact-icon-size) - var(--density-pad-block) / 2); height: calc(var(--nav-compact-icon-size) - var(--density-pad-block) / 2); }
.terminal-os .work-icon-action.work-delete:hover { color: var(--danger); }
.terminal-os .work-editor-popup { width: min(560px, calc(100vw - 28px)); }
.terminal-os .work-editor-field { display: grid; gap: var(--density-pad-block); margin-bottom: calc(var(--density-gap) + var(--density-pad-block)); color: var(--muted); }
.terminal-os .work-editor-field input, .terminal-os .work-editor-field textarea { width: 100%; border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-gap) var(--density-pad-inline); outline: 0; background: var(--panel); color: var(--ink); font: inherit; resize: none; }
.terminal-os .work-editor-field input:focus, .terminal-os .work-editor-field textarea:focus { border-color: var(--accent); }
.terminal-os .work-editor-field :is(input, textarea)[aria-invalid="true"], .terminal-os .vault-unlock-form:has([role="alert"]) .work-editor-field .ui-input { border-color: color-mix(in srgb, var(--danger) 76%, var(--line)); }
.terminal-os :where(input:not([type="checkbox"], [type="radio"], [type="search"]), textarea:not(.prompt-composer)):is(:disabled, [readonly]:not(:focus)) { background: color-mix(in srgb, var(--ink) 4%, var(--panel)); border-color: color-mix(in srgb, var(--line) 74%, transparent); color: var(--muted); cursor: default; }
.terminal-os .work-editor-actions { display: flex; justify-content: flex-end; gap: var(--density-gap); padding-top: calc(var(--density-gap) + var(--density-pad-block)); border-top: var(--rule); }
.terminal-os .work-editor-actions button { display: inline-flex; min-height: var(--density-row); align-items: center; gap: var(--density-gap); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); padding: var(--density-pad-block) calc(var(--density-gap) + var(--density-pad-block)); background: var(--panel); color: var(--ink); font-weight: 500; cursor: pointer; }
.terminal-os .work-editor-actions button:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .work-editor-actions .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .work-editor-actions .work-editor-delete { margin-right: auto; color: var(--danger); }
.terminal-os .work-editor-actions .work-editor-save { border-color: transparent; background: var(--action-fill); color: var(--action-label); }
.terminal-os .work-editor-actions .work-editor-save:disabled { background: color-mix(in srgb, var(--ink) 12%, var(--panel)); color: var(--muted); cursor: default; }
.terminal-os .prompt-box { --prompt-composer-line-height: 20px; display: grid; min-width: 0; width: 100%; height: 42px; flex: none; grid-template-columns: minmax(0, 1fr) auto; grid-template-rows: minmax(0, 1fr); column-gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--agent-pane-radius); background: var(--panel); box-shadow: var(--window-shadow) !important; }
.terminal-os .prompt-box.keyboard-focus { outline: 2px solid var(--accent); outline-offset: -1px; border-color: var(--accent); }
.terminal-os .prompt-composer { grid-column: 1; grid-row: 1; align-self: center; width: 100%; min-width: 0; height: var(--prompt-composer-line-height); padding: 0; resize: none; overflow: hidden; border: 0; outline: 0; background: transparent; color: var(--ink); line-height: var(--prompt-composer-line-height); overflow-wrap: anywhere; }
.terminal-os .prompt-composer.scrollable { overflow-y: auto; scrollbar-width: thin; scrollbar-color: color-mix(in srgb, var(--muted) 55%, transparent) transparent; }
.terminal-os .prompt-composer.scrollable::-webkit-scrollbar { width: 8px; }
.terminal-os .prompt-composer.scrollable::-webkit-scrollbar-track { background: transparent; }
.terminal-os .prompt-composer.scrollable::-webkit-scrollbar-thumb { border: 2px solid transparent; border-radius: 999px; background: color-mix(in srgb, var(--muted) 55%, transparent); background-clip: padding-box; }
.terminal-os .prompt-toolbar { display: flex; grid-column: 2; grid-row: 1; align-self: center; align-items: center; gap: 1px; }
.terminal-os .prompt-icon-button { display: grid; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .prompt-icon-button:hover, .terminal-os .prompt-icon-button:focus-visible, .terminal-os .prompt-icon-button.active { background: var(--surface-hover); color: var(--ink); }
.terminal-os .prompt-icon-button .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
.terminal-os .prompt-settings { position: relative; display: flex; width: 100%; min-width: 0; min-height: var(--density-row-compact); flex: none; align-items: center; overflow: hidden; }
.terminal-os .prompt-settings-full { display: flex; width: max-content; align-items: center; gap: 1px; }
.terminal-os .prompt-settings-new-room { overflow-x: auto; }
.terminal-os .prompt-settings.collapsed .prompt-settings-full { position: absolute; visibility: hidden; pointer-events: none; }
.terminal-os .prompt-setting { display: flex; min-width: 0; height: var(--density-row-compact); flex: 0 0 auto; align-items: center; gap: var(--density-gap); padding: 0 var(--density-pad-inline); border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: pointer; white-space: nowrap; }
.terminal-os .prompt-setting:hover, .terminal-os .prompt-setting:focus-visible, .terminal-os .prompt-setting[aria-expanded="true"] { background: var(--surface-hover); color: var(--ink); }
.terminal-os .prompt-setting span { overflow: hidden; text-overflow: ellipsis; }
.terminal-os .prompt-setting .icon, .terminal-os .prompt-setting .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .prompt-setting .provider-icon:empty { display: none; }
.terminal-os .prompt-setting .kernel-status-dot { margin-inline: 4px; }
.terminal-os .prompt-file-input { display: none; }
.terminal-os .prompt-composer::placeholder { color: color-mix(in srgb, var(--muted) 74%, transparent); }
.terminal-os .send-button { display: grid; width: 32px; height: 32px; place-items: center; border: 0; border-radius: 9px; background: var(--pink); color: var(--on-accent); cursor: pointer; }
.terminal-os .send-button:disabled { background: var(--surface-selected); color: var(--ink); opacity: .5; cursor: default; }
.terminal-os .prompt-bar:not(:has(.prompt-settings)) .prompt-box { background: color-mix(in srgb, var(--paper) 68%, var(--panel)); box-shadow: none !important; }
.terminal-os .prompt-bar:not(:has(.prompt-settings)) .prompt-icon-button { opacity: .55; }
.terminal-os .prompt-option-submenu { min-width: 190px; }
.terminal-os .send-button .icon { width: 16px; }
.terminal-os .toast { grid-area: notice; position: relative; padding: 9px 12px; border-bottom: var(--rule); background: var(--ink); color: var(--paper); }
.terminal-os .variant-a[data-has-toast="true"] { grid-template: "system system" var(--system-row-h) "dock notice" auto "dock desktop" minmax(0, 1fr) "dock prompt" calc(var(--prompt-h) + var(--prompt-overlay-extra)) / var(--dock-column) minmax(0, 1fr); }
@media (max-width: 920px){ .variant-a { --prompt-h: 76px; grid-template: "system system" var(--top-h) "dock desktop" minmax(0, 1fr) "dock prompt" calc(var(--prompt-h) + var(--prompt-overlay-extra)) / var(--dock-column) minmax(0, 1fr); } }
@media (max-width: 920px){ .terminal-os .desktop-home { padding: 22px; } }
.terminal-os .room-shell { position: relative; display: grid; width: 100%; height: 100%; min-width: 0; min-height: 0; }
.terminal-os .room-shell { grid-template-columns: min(var(--inner-panel-width, var(--room-panel-w)), calc(100% - 120px)) minmax(0, 1fr); }
.terminal-os .room-workspace { position: relative; display: grid; min-width: 0; min-height: 0; grid-template-rows: minmax(0, 1fr); overflow: hidden; background: var(--desktop); }
.terminal-os .inner-panel { position: relative; z-index: 3; min-width: 0; min-height: 0; overflow: hidden; border-right: var(--rule); background: var(--chrome); }
.terminal-os .room-panel { display: grid; grid-template-rows: auto auto minmax(0, 1fr); }
.terminal-os .workspace-surface { position: relative; min-width: 0; min-height: 0; overflow: hidden; }
.terminal-os .workspace-agents { display: grid; grid-template-rows: minmax(0, 1fr); }
.terminal-os .workspace-surface > .room-canvas { width: 100%; height: 100%; }
.terminal-os .room-pane-overview { position: absolute; z-index: 12; inset: 0; display: grid; min-width: 0; min-height: 0; overflow: hidden; background: color-mix(in srgb, var(--desktop) 90%, transparent); }
.terminal-os .room-pane-overview-scroll { display: flex; min-width: 0; min-height: 0; align-items: center; padding: 12px; overflow-x: auto; overflow-y: hidden; }
.terminal-os .room-pane-overview-stage { position: relative; flex: 0 0 auto; margin-inline: auto; }
.terminal-os .pane-miniature { position: absolute; display: flex; padding: 0; overflow: hidden; flex-direction: column; border: var(--rule); border-radius: 7px; background: var(--frame-surface); color: var(--ink); box-shadow: var(--window-shadow) !important; cursor: pointer; text-align: left; transition: border-color 120ms ease, transform 120ms ease; }
.terminal-os .pane-miniature:hover, .terminal-os .pane-miniature:focus-visible { border-color: color-mix(in srgb, var(--ink) 38%, var(--line)); transform: translateY(-2px); }
.terminal-os .pane-miniature-head { display: flex; min-width: 0; min-height: 17px; align-items: center; gap: 4px; padding: 3px 5px; border-bottom: var(--rule); }
.terminal-os .pane-miniature-head .agent-dot { width: 5px; height: 5px; margin-left: auto; }
.terminal-os .pane-miniature-head .agent-dot.working { width: 7px; height: 7px; border-width: 1px; }
.terminal-os .pane-miniature-head strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .pane-miniature-body { display: flex; min-height: 0; flex: 1; flex-direction: column; gap: 2px; padding: 4px 5px; overflow: hidden; font-family: "SFMono-Regular", Consolas, monospace; line-height: 1.35; }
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
.terminal-os .inner-panel-head button { display: grid; width: 24px; height: 24px; padding: 0; place-items: center; border: 0; border-radius: 6px; background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .inner-panel-head button.active, .terminal-os .inner-panel-head button[aria-pressed="true"] { background: var(--surface-selected); color: var(--ink); }
.terminal-os .inner-panel-head .icon { width: 13px; }
.terminal-os .inner-panel-tabs { display: grid; padding: 3px 4px; }
.terminal-os .nav-row-action { position: relative; min-width: 0; }
.terminal-os .nav-row-action .nav-row-count { width: 21px; flex: 0 0 21px; text-align: center; pointer-events: none; transition: opacity 100ms ease; }
.terminal-os .nav-row-action:hover > .nav-row-primary:not(.active) { background: var(--surface-hover); color: var(--ink); }
.terminal-os .nav-row-trailing-action { position: absolute; z-index: 1; top: 50%; right: var(--density-pad-inline); display: grid; width: 21px; height: 21px; padding: 0; place-items: center; border: 0; border-radius: calc(var(--density-radius) - 1px); background: transparent; color: var(--muted); cursor: pointer; opacity: 0; pointer-events: none; transform: translateY(-50%); transition: opacity 100ms ease, background 100ms ease, color 100ms ease; }
.terminal-os .nav-row-trailing-action .icon { width: 13px; height: 13px; }
.terminal-os .nav-row-action:hover .nav-row-count, .terminal-os .nav-row-action:focus-within .nav-row-count { opacity: 0; }
.terminal-os .nav-row-action:hover .nav-row-trailing-action, .terminal-os .nav-row-action:focus-within .nav-row-trailing-action, .terminal-os .nav-row-trailing-action:focus-visible { opacity: 1; pointer-events: auto; }
.terminal-os .nav-row-trailing-action:hover { background: color-mix(in srgb, var(--ink) 8%, transparent); color: var(--ink); }
.terminal-os .inner-panel-tabs button { text-transform: capitalize; }
.terminal-os .inner-panel-tabs .icon { width: var(--nav-icon-size); height: var(--nav-icon-size); }
.terminal-os .inner-panel-tabs span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .inner-panel-tabs small { margin-left: auto; }
.terminal-os .inner-panel-content { padding: 3px 4px; border-top: var(--rule); }
.terminal-os .room-section-items { padding: var(--density-pad-block) 0 var(--density-gap); margin-top: var(--density-pad-block); border-top: var(--rule); flex: 1 1 auto; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
.terminal-os .room-panel-regions { display: flex; width: 100%; min-width: 0; min-height: 0; flex-direction: column; overflow: hidden; }
.terminal-os .room-agent-summary { display: flex; flex: 0 0 auto; min-width: 0; align-items: center; gap: 5px; color: var(--muted); }
.terminal-os .room-agent-summary > .icon { width: 13px; height: 13px; }
.terminal-os .room-agent-summary-items { display: flex; min-width: 0; align-items: center; gap: 2px 7px; }
.terminal-os .room-agent-summary-item { display: inline-flex; align-items: center; gap: 3px; color: var(--muted); line-height: normal; white-space: nowrap; }
.terminal-os .room-agent-summary-item strong { color: var(--ink); font-weight: 500; }
.terminal-os .room-agent-summary-dot { width: 7px; height: 7px; flex: 0 0 auto; border-radius: 50%; }
.terminal-os .room-agent-summary-dot.idle { background: var(--status-idle); }
.terminal-os .room-agent-summary-dot.done { background: var(--status-unread); }
.terminal-os .room-agent-summary-dot.waiting { background: var(--status-waiting); }
.terminal-os .room-agent-summary-dot.error { background: var(--danger); }
.terminal-os .room-agent-summary-dot.unreachable { border: 1.5px solid var(--muted); background: transparent; }
.terminal-os .inner-list-row { display: flex; }
.terminal-os .inner-list-row strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .inner-list-row small { margin-left: auto; }
.terminal-os .room-agent-row strong { min-width: 0; }
.terminal-os .room-agent-row { display: grid; min-height: 43px; grid-template-columns: minmax(0, 1fr); align-items: stretch; gap: 0; padding-block: 3px; padding-inline: var(--density-pad-inline); }
.terminal-os .room-agent-content { display: grid; min-width: 0; gap: 1px; }
.terminal-os .room-agent-primary, .terminal-os .room-agent-secondary { display: grid; min-width: 0; align-items: center; }
.terminal-os .room-agent-primary { grid-template-columns: minmax(0, 1fr) auto; gap: 5px; }
.terminal-os .room-agent-primary[data-active-dot="true"] { --room-agent-state-width: 20px; }
.terminal-os .room-agent-primary > strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-secondary { grid-template-columns: minmax(0, 1fr) 20px; gap: 3px; color: var(--muted); }
.terminal-os .room-agent-secondary .room-agent-provider { justify-self: end; }
.terminal-os .room-agent-worktree { color: var(--ink); display: grid; min-width: 0; grid-template-columns: var(--nav-compact-icon-size) minmax(0, 1fr); align-items: center; gap: var(--density-pad-block); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-worktree .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .room-agent-worktree > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-route { grid-template-columns: 7px minmax(0, auto) minmax(0, 1fr); justify-content: start; gap: var(--density-pad-block); color: var(--muted); }
.terminal-os .room-agent-route > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-route > small { margin: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-provider { display: grid; width: 20px; height: 20px; flex: 0 0 20px; padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); }
.terminal-os .room-agent-provider .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .room-agent-state { display: grid; width: var(--room-agent-state-width, 48px); height: 20px; flex: 0 0 var(--room-agent-state-width, 48px); grid-template-columns: minmax(0, 1fr) 20px; align-items: center; color: var(--muted); }
.terminal-os .room-agent-state > * { grid-area: 1 / 1 / 2 / 3; }
.terminal-os .room-agent-state time { justify-self: end; overflow: hidden; max-width: 100%; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-agent-state .agent-dot { grid-area: 1 / 2; justify-self: center; }
.terminal-os .compact-item-initial { display: none; font-weight: 700; }
.shell-overlay { position: fixed; z-index: 180; inset: 0; box-sizing: border-box; display: grid; grid-template-columns: minmax(0, 1fr); padding: 38px; place-items: center; background: rgba(29,25,22,.38); backdrop-filter: blur(5px); animation: overlay-in 160ms ease both; }
.terminal-os .app-popup-layer { background: color-mix(in srgb, var(--chrome) 52%, transparent); backdrop-filter: blur(8px) saturate(.9); }
.terminal-os .app-popup { width: min(530px, calc(100vw - 32px)); max-height: min(700px, calc(100vh - var(--top-h) - var(--prompt-h) - 32px)); overflow: auto; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .app-popup-body { display: grid; gap: var(--density-gap); padding: calc(var(--density-gap) + var(--density-pad-block)); }
.terminal-os .new-room-popup .room-setup-list { border: var(--rule); border-radius: 10px; background: color-mix(in srgb, var(--panel) 72%, transparent); }
.terminal-os .new-room-popup .room-setup-row { padding-inline: var(--density-pad-inline); border-bottom-color: color-mix(in srgb, var(--line) 55%, transparent); }
.terminal-os .new-room-popup .room-setup-row input:not([type="checkbox"]) { min-width: 0; width: 100%; height: 22px; padding: 0; border: 0; background: transparent; color: var(--ink); font: inherit; }
.terminal-os .new-room-popup .room-setup-row .new-room-check { grid-column: 3 / -1; display: inline-flex; align-items: center; cursor: pointer; }
.terminal-os .new-room-popup .room-setup-row .new-room-check input { margin: 0; }
.terminal-os .new-room-popup .room-setup-row strong > .provider-icon { width: 14px; height: 14px; margin-right: 6px; vertical-align: middle; }
.terminal-os .new-room-popup [data-row="machine"] { cursor: default; }
.terminal-os .new-room-popup .room-setup-row:last-child { border-bottom: 0; }
.terminal-os .overview-sheet, .terminal-os .shortcut-sheet { width: min(850px, 100%); max-height: min(640px, 84vh); overflow: auto; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .overview-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(190px, 1fr)); gap: 12px; padding: 18px; }
.terminal-os .window-card { position: relative; display: grid; min-width: 0; gap: 5px; padding: 9px; border: var(--rule); border-radius: 9px; background: var(--panel); color: var(--ink); text-align: left; cursor: pointer; box-shadow: var(--window-shadow) !important; transition: border-color 140ms ease, background 140ms ease; }
.terminal-os .window-card.focused { border-color: color-mix(in srgb, var(--ink) 35%, var(--line)); }
.terminal-os .desks-button { flex: 0 0 auto; }
.terminal-os .system-bar > .machine-chip { margin: 0; width: auto; flex: 0 1 auto; min-width: 0; max-width: calc(192 * var(--px)); }
.terminal-os .machine-chip > span:not(.kernel-status-dot) { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .machine-chip > .machine-chip-warning { flex: 0 0 auto; display: inline-flex; align-items: center; color: var(--status-waiting); }
.terminal-os .room-view-open-menu { position: fixed; z-index: 250; top: 0; right: auto; max-height: calc(100vh - 16px); overflow: auto; }
.terminal-os .room-view-open-menu { width: min(230px, calc(100vw - 16px)); padding: var(--density-pad-inline); }
.terminal-os .room-view-open-menu .nav-row { width: 100%; }
.terminal-os .room-view-open-menu small { margin-left: auto; color: var(--muted); }
.terminal-os .room-view-open-menu .nav-row > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .inner-panel-tabs { max-height: 50%; overflow-y: auto; }
.terminal-os .room-panel .inner-panel-tabs { max-height: none; }
.terminal-os .inner-panel-tabs .room-hidden-trigger { text-transform: none; }
.terminal-os .inner-panel-tabs [data-room-panel="subagents"] { text-transform: none; }
.terminal-os .room-hidden-menu .room-hidden-empty { margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); color: var(--muted); }
.terminal-os .room-hidden .room-hidden-refusal { margin: 0; padding: var(--density-pad-block) var(--density-pad-inline); color: var(--muted); }
.terminal-os .agent-option-row .agent-option-after-turn { color: var(--muted); white-space: nowrap; }
.terminal-os .room-hidden-row > .nav-row-primary { cursor: default; padding-right: calc(var(--density-pad-inline) + 25px); }
.terminal-os .room-hidden-row > .nav-row-primary > span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .room-hidden-row .nav-row-trailing-action { opacity: 1; pointer-events: auto; }
.terminal-os .room-panel { grid-template-rows: auto minmax(0, max-content) minmax(100px, 1fr) auto; }
.terminal-os .room-open-view .room-open-label { flex: 1; }
.terminal-os .room-view-closable > .nav-row-primary { padding-right: calc(var(--density-pad-inline) + 25px); }
.terminal-os .desk-overview-sheet { width: min(960px, 100%); }
.terminal-os .desk-overview-grid { grid-template-columns: repeat(auto-fit, minmax(240px, 1fr)); }
.terminal-os .desk-card { overflow: hidden; grid-template-rows: minmax(0, 1fr) auto; padding: 7px; }
.terminal-os .desk-card.focused { background: var(--pane-active-header-surface); box-shadow: 0 0 0 1px color-mix(in srgb, var(--accent) 32%, var(--line)), var(--window-shadow) !important; }
.terminal-os .desk-card-preview { position: relative; width: 100%; min-height: 120px; overflow: hidden; border-radius: 7px; background: var(--desktop); }
.terminal-os .desk-preview-surface { position: absolute; top: 0; left: 0; width: 100%; height: 100%; overflow: hidden; background: var(--desktop); text-align: left; pointer-events: none; user-select: none; }
.terminal-os .desk-preview-window { position: absolute; display: grid; grid-template-rows: 21px minmax(0, 1fr); overflow: hidden; border: var(--rule); border-radius: 4px; background: var(--frame-surface); }
.terminal-os .desk-preview-window > header { display: flex; min-width: 0; align-items: center; gap: 4px; padding: 0 5px; border-bottom: var(--rule); background: var(--chrome); }
.terminal-os .desk-preview-window > header .icon { width: 11px; height: 11px; }
.terminal-os .desk-preview-window > header strong { overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .desk-preview-empty { position: absolute; top: 50%; left: 50%; color: var(--muted); transform: translate(-50%, -50%); }
.terminal-os .desk-card-footer { display: flex; min-width: 0; min-height: 28px; align-items: center; justify-content: space-between; gap: 8px; padding: 1px 2px 0 5px; }
.terminal-os .desk-card-footer > strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .desk-delete-button { display: grid; width: 25px; height: 25px; flex: 0 0 auto; padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--danger); cursor: pointer; place-items: center; }
.terminal-os .desk-delete-button:hover { background: color-mix(in srgb, var(--danger) 10%, transparent); }
.terminal-os .desk-delete-button:disabled { color: var(--muted); cursor: not-allowed; opacity: .55; }
.terminal-os .desk-delete-button .icon { width: 14px; height: 14px; }
.terminal-os .desk-delete-confirmation { position: absolute; z-index: 3; right: 7px; bottom: 7px; left: 7px; display: flex; min-height: 54px; align-items: center; justify-content: space-between; gap: 10px; padding: 8px; border: 1px solid color-mix(in srgb, var(--danger) 38%, var(--line)); border-radius: var(--density-radius); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .desk-delete-confirmation[hidden] { display: none; }
.terminal-os .desk-delete-confirmation > span:first-child { display: grid; min-width: 0; gap: 2px; }
.terminal-os .desk-delete-confirmation small { color: var(--muted); }
.terminal-os .desk-delete-actions { display: flex; flex: 0 0 auto; gap: 4px; }
.terminal-os .desk-delete-actions button { height: 25px; padding: 0 8px; border: var(--rule); border-radius: var(--density-radius); background: transparent; color: var(--ink); cursor: pointer; }
.terminal-os .desk-delete-actions .danger { border-color: var(--danger); background: var(--danger); color: var(--action-label); }
.terminal-os .desk-new-card { min-height: 190px; }
.terminal-os .overview-sheet { width: min(920px, 100%); max-height: min(680px, 88vh); border: 0; background: transparent; box-shadow: none !important; }
.terminal-os .overview-sheet .overview-grid { grid-template-columns: repeat(auto-fit, minmax(230px, 1fr)); gap: 16px; padding: 0 3px 3px; }
.terminal-os .overview-sheet .window-card { padding: 7px; background: var(--frame-surface); }
.terminal-os .window-card:hover { border-color: var(--line); background: var(--surface-hover); }
.terminal-os .room-card-state { width: 7px; height: 7px; flex: 0 0 auto; border-radius: 50%; background: var(--status-idle); }
.terminal-os .room-card-state.unread { background: var(--status-unread); }
.terminal-os .room-card-state.waiting { background: var(--status-waiting); }
.terminal-os .room-card-state.working { width: 9px; height: 9px; border: 1.5px solid color-mix(in srgb, var(--muted) 48%, transparent); border-top-color: var(--muted); background: transparent; animation: room-card-spin 720ms linear infinite; }
.terminal-os .room-agent-summary-item.zero strong { color: var(--muted); }
.terminal-os .room-agent-summary-item.zero .room-card-state.working { animation: none; }
.terminal-os .room-card-time { grid-area: 1 / 1; }
.terminal-os .room-card-time { color: var(--muted); white-space: nowrap; }
@media (prefers-reduced-motion: reduce){ .terminal-os .room-card-state.working, .terminal-os .agent-dot.working { animation: none; } }
.terminal-os .window-card > strong { margin-top: 3px; }
.terminal-os .window-card > small { overflow: hidden; color: var(--muted); text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .overview-sheet .new-window-card { min-height: 157px; place-content: center; justify-items: center; border: var(--rule); border-style: dashed; border-color: color-mix(in srgb, var(--line) 75%, var(--ink)); background: color-mix(in srgb, var(--panel) 74%, transparent); background-clip: padding-box; color: var(--ink); text-align: center; box-shadow: none !important; }
.terminal-os .overview-sheet .new-window-card .icon { color: var(--muted); }
.terminal-os .overview-sheet .new-window-card:hover { border-color: var(--ink); background: var(--frame-surface); color: var(--ink); }
.terminal-os .shortcut-sheet { display: flex; flex-direction: column; width: min(620px, 100%); overflow: hidden; }
.terminal-os .shortcut-sheet > .command-search { flex: none; }
.terminal-os .shortcut-list { flex: 1 1 auto; min-height: 0; overflow: auto; padding: var(--density-pad-block) calc(var(--density-gap) * 2) 0; }
.terminal-os .shortcut-list::after { position: sticky; bottom: 0; display: block; height: calc(var(--density-gap) * 2); margin-top: calc(var(--density-gap) * -1); background: linear-gradient(transparent, var(--paper)); pointer-events: none; content: ""; }
.terminal-os .shortcut-row { display: flex; min-height: calc(var(--density-row) + var(--density-gap)); align-items: center; justify-content: space-between; gap: var(--density-gap); margin-inline: calc(var(--density-pad-inline) * -1); padding-inline: var(--density-pad-inline); border-bottom: var(--rule); border-bottom-color: color-mix(in srgb, var(--line) 58%, transparent); border-radius: var(--density-radius); }
.terminal-os .shortcut-row:hover { background: var(--surface-hover); }
.terminal-os .shortcut-row:last-child { border-bottom: 0; }
.terminal-os .key-binding { height: calc(var(--density-row-compact) - var(--density-pad-block)); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: color-mix(in srgb, var(--surface-selected) 58%, var(--panel)); color: var(--ink); font-weight: 500; cursor: pointer; }
.terminal-os .shortcut-help { flex: none; margin: 0; padding: var(--density-gap) calc(var(--density-gap) * 2); border-top: var(--rule); color: var(--muted); }
.terminal-os .system-divider + .system-divider, .terminal-os .system-accounts:empty + .system-divider { display: none; }
@media (max-width: 680px){ .terminal-os { --density-row: var(--top-h); --density-row-compact: var(--top-h); } .terminal-os .bar-button { width: var(--top-h); height: var(--top-h); } .terminal-os .room-setup-row { grid-template-columns: calc(var(--nav-compact-icon-size) + var(--density-pad-block) / 2) calc(var(--density-row) * 3) minmax(0, 1fr) var(--nav-compact-icon-size); } .terminal-os .new-room-popup .room-setup-row { min-height: var(--touch-target); grid-template-columns: calc(var(--nav-compact-icon-size) + var(--density-pad-block) / 2) minmax(calc(var(--density-row) * 3.6), max-content) minmax(0, 1fr) var(--nav-compact-icon-size); column-gap: calc(var(--density-gap) * 1.5); } .terminal-os .new-room-popup .room-setup-row[data-row="publish"] > span { grid-column: 2 / 4; white-space: normal; } .terminal-os .new-room-popup .room-setup-row[data-row="publish"] .new-room-check { grid-column: 4; justify-self: end; } .terminal-os .system-bar { padding-inline: 10px; } .shell-overlay { padding: 10px; } .terminal-os .desktop-home { padding: 18px; } .terminal-os .overview-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } .terminal-os .app-popup-body { padding: calc(var(--density-gap) * 2); gap: calc(var(--density-gap) * 1.25); } .terminal-os .work-editor-field { gap: calc(var(--density-pad-block) * 1.5); margin-bottom: calc(var(--density-gap) * 1.5); } .terminal-os .work-editor-field input { min-height: calc(var(--density-row) + var(--density-gap)); padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)); } .terminal-os .work-editor-field textarea { padding: calc(var(--density-gap) * 1.25) calc(var(--density-pad-inline) + var(--density-pad-block)); } .terminal-os .work-editor-field select { padding-left: calc(var(--density-pad-inline) + var(--density-pad-block)); } .terminal-os .vault-unlock-form .work-editor-field:last-of-type { margin-bottom: var(--density-pad-block); } .terminal-os .vault-unlock-form > .workflow-settings-notice { margin: 0 0 var(--density-gap); min-height: 1.25em; line-height: 1.35; } .terminal-os .work-editor-actions { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--density-gap); padding-top: calc(var(--density-gap) * 1.5); } .terminal-os .work-editor-actions button { justify-content: center; min-height: calc(var(--density-row) + var(--density-pad-block)); padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)); white-space: nowrap; } .terminal-os .work-editor-actions .work-editor-delete { margin-right: 0; border-color: color-mix(in srgb, var(--danger) 38%, var(--line)); } .terminal-os .work-editor-actions > button:only-child, .terminal-os .work-editor-actions:has(> :nth-child(3)) .work-editor-save { grid-column: 1 / -1; } }
.device-lock-screen,
.shell { font-size: var(--ui-text); }
.terminal-os :is(.shell, .device-lock-screen) { line-height: 1.43; }
.device-lock-screen :where(*),
.shell :where(:not(:is(.agent-pane, .carry-panel, .center-talk) *)) { font-size: inherit !important; }
.device-lock-screen :where(*),
.shell :where(:not(.agent-terminal, .agent-terminal *)) { font-family: var(--ui-font) !important; }
.device-lock-screen :is(.device-lock-date, .device-lock-machine, .device-lock-notice, .device-lock-key-action, .device-lock-shell-only),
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
  .files-sync-pill,
  .files-sync-badge,
  .files-sync-peer,
  .files-sync-note,
  .files-sync-field,
  .slices-sub
) {
  font-size: var(--ui-text-small) !important;
  line-height: 1.33;
}
.terminal-os .incoming-call-screen-caller { margin: 0; min-width: 0; line-height: 1.2; font-weight: 700; letter-spacing: -0.01em; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.shell .incoming-call-screen-caller { font-size: max(var(--ui-text-small) * 1.8, var(--ui-text) * var(--caller-scale)) !important; }
.shell :is(.agent-pane, .carry-panel, .center-talk) :where(:not(.agent-terminal, .agent-terminal *)) { font-size: var(--ap-small) !important; }
.shell :is(.agent-pane, .carry-panel, .center-talk) :is(small, time, .agent-config) { font-size: var(--ap-meta) !important; }
.terminal-os .shell :is(.agent-pane, .carry-panel, .center-talk) :is(.agent-work-stack, .agent-work-stack *) { font-size: var(--ap-small) !important; }
.terminal-os :is(.agent-pane, .carry-panel) .agent-work-stack :is(.agent-work-item[data-sub-agents-stripe], .agent-work-item[data-sub-agents-stripe] .work-kind, .agent-work-item[data-sub-agents-stripe] .work-copy, .agent-work-item[data-sub-agents-stripe] .work-copy span) { font-size: var(--ap-small) !important; }
.terminal-os .center-talk :is(.agent-terminal, .agent-terminal p) { font-size: var(--ap-meta) !important; }

.shell .agent-pane * { font-family: "Bitstream Vera Sans", sans-serif !important; }
.terminal-os .account-menu-layer { position: fixed; z-index: calc(var(--z-toast) * 4 + 2); inset: 0; }
.terminal-os .top-bar-account-button { padding: 0 var(--density-pad-block); }
.terminal-os .top-bar-account-avatar { width: calc(22 * var(--px)); height: calc(22 * var(--px)); display: inline-grid; place-items: center; border-radius: 50%; border: var(--rule); background: var(--surface-selected); color: var(--ink); font-weight: 600; line-height: 1; }
.terminal-os .top-bar-account-button:hover .top-bar-account-avatar, .terminal-os .top-bar-account-button.active .top-bar-account-avatar { border-color: var(--accent); }
.terminal-os .provider-menu.account-menu { position: absolute; top: calc(var(--top-h) + var(--density-pad-block)); right: var(--density-gap); bottom: auto; left: auto; width: min(calc(236 * var(--px)), calc(100vw - var(--density-gap) * 2)); padding: var(--density-pad-block); }
.terminal-os .account-menu-profile { display: flex; align-items: center; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); }
.terminal-os .account-menu .avatar { border: var(--rule); background: var(--surface-selected); color: var(--ink); font-weight: 600; }
.terminal-os .account-menu-profile > span:last-child { display: grid; flex: 1 1 auto; min-width: 0; gap: 3px; }
.terminal-os .account-menu-profile > span:last-child > :is(span, strong, small) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .account-menu-profile small { color: var(--muted); }
.terminal-os .account-menu hr { border: 0; border-top: var(--rule); margin: var(--density-pad-block) calc(var(--density-pad-block) * -1); }
.terminal-os .account-menu .nav-row { width: 100%; }
.terminal-os .overview-sheet .desk-card-preview { height: clamp(140px, 24vh, 220px); min-height: 138px; }
.terminal-os .overview-sheet { scrollbar-width: thin; }
.terminal-os .feature-view { min-height: 100%; padding: 16px; background: var(--panel); }
.terminal-os .placeholder-view { display: grid; min-height: 100%; place-content: center; justify-items: center; gap: var(--density-gap); padding: calc(var(--density-gap) * 4) calc(var(--density-gap) * 3); color: var(--muted); text-align: center; }
.terminal-os .placeholder-view > .icon { width: calc(var(--density-row) + var(--density-gap)); height: calc(var(--density-row) + var(--density-gap)); padding: calc(var(--density-gap) + var(--density-pad-block) / 2); box-sizing: border-box; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: color-mix(in srgb, var(--surface-selected) 45%, var(--panel)); color: var(--muted); }
.terminal-os .placeholder-view :is(h2, h3, strong) { margin: 0; color: var(--ink); font-weight: 500; }
.terminal-os .placeholder-view p { margin: 0; max-width: 38ch; text-wrap: balance; }
.terminal-os .workflow-settings { min-width: 0; color: var(--ink); }
.terminal-os .workflow-settings-muted { color: var(--muted); }
.terminal-os .workflow-settings-button { display: inline-flex; min-height: var(--density-row); flex: 0 0 auto; align-items: center; justify-content: center; gap: var(--density-gap); padding: var(--density-pad-block) calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--rule); border-radius: var(--density-radius); background: transparent; color: var(--ink); font-weight: 500; cursor: pointer; }
.terminal-os .workflow-settings-button:hover:not(:disabled) { background: var(--surface-hover); }
.terminal-os .workflow-settings-button[aria-expanded="true"] { border-color: var(--accent); background: var(--surface-selected); }
.terminal-os .workflow-settings-button:disabled { background: color-mix(in srgb, var(--ink) 4%, transparent); color: color-mix(in srgb, var(--muted) 74%, var(--panel)); opacity: 1; cursor: default; }
.terminal-os .workflow-settings-button > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .workflow-settings input:not([type="checkbox"]) { width: 100%; min-width: 0; min-height: var(--density-row-compact); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; }
.terminal-os :is(.workflow-settings-button, .command-search), .terminal-os .workflow-settings input:not([type="checkbox"]):not(:focus-visible) { border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); }
.terminal-os .workflow-settings input:not([type="checkbox"]):focus-visible { border-color: var(--accent); }
.terminal-os .workflow-settings input::placeholder { color: var(--muted); }
.terminal-os .workflow-settings-notice { margin: var(--density-gap) 0; line-height: 1.5; color: var(--muted); }
.terminal-os .workflow-settings-notice:is(.error, [role="alert"]) { color: var(--danger); font-weight: 500; }
.terminal-os .workflow-node-field-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: 5px; margin: 6px 0; }
.terminal-os .workflow-extensions-section { margin-top: 12px; }
.terminal-os .workflow-extensions-section > header, .terminal-os .workflow-extension-copy [data-extension-detail] { color: var(--muted); }
.terminal-os .workflow-extensions-settings .workflow-extension-toggle { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: start; gap: 8px; margin: 4px 0; padding: 2px 4px; border-radius: var(--density-radius); }
.terminal-os .workflow-extension-toggle:hover { background: var(--surface-hover); }
.terminal-os .workflow-extension-copy { display: grid; min-width: 0; gap: 2px; }
.terminal-os .workflow-extension-copy > span { overflow: hidden; color: var(--ink); text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .workflow-extensions-loading { display: flex; align-items: center; gap: 7px; margin: 12px 0; color: var(--muted); }
.terminal-os .workflow-extensions-settings [hidden] { display: none !important; }
.terminal-os .workflow-inspector-text { display: grid; gap: 5px; margin: 8px 0; color: var(--muted); }
.terminal-os .workflow-inspector-check { display: flex; min-height: 28px; align-items: center; gap: 6px; color: var(--ink); }
.terminal-os .workflow-inspector-check input { accent-color: var(--accent); }
.terminal-os .workspace-extensions { overflow: auto; padding: 8px 12px 14px; }
@keyframes toast-in{ from { opacity: 0; transform: translateY(-5px); } }
@keyframes overlay-in{ from { opacity: 0; } }
@keyframes room-card-spin{ from { transform: rotate(0deg); } to { transform: rotate(1turn); } }
.terminal-os .topbar-auto-hide.variant-a { --system-row-h: 0px; }
.terminal-os .topbar-auto-hide.variant-a .system-bar { grid-area: auto; position: absolute; top: 0; right: 0; left: 0; height: var(--top-h); border-bottom-color: transparent; background: transparent; backdrop-filter: none; transform: translateY(calc(-100% + 6px)); transition: transform 160ms ease 260ms, background-color 0ms linear 420ms, border-color 0ms linear 420ms; }
.terminal-os .transient-chrome-reveal { display: none; }
.terminal-os .topbar-auto-hide .transient-chrome-reveal { position: absolute; z-index: 100; top: 0; right: 0; left: 0; display: grid; width: auto; height: 8px; padding: 0; border: 0; background: transparent; cursor: default; place-items: start center; }
.terminal-os .topbar-auto-hide .transient-chrome-pill { width: 28px; height: 2px; margin-top: 2px; border-radius: 999px; background: var(--muted); opacity: .55; transition: opacity 120ms ease; }
.terminal-os .topbar-auto-hide .system-bar:has(.calendar-clock[aria-expanded=true]), .terminal-os .topbar-auto-hide .system-bar:hover, .terminal-os .topbar-auto-hide .system-bar:has(:focus-visible), .terminal-os .topbar-auto-hide.provider-menu-open .system-bar, .terminal-os .topbar-auto-hide.top-bar-menu-open .system-bar, .terminal-os .topbar-auto-hide:has(.transient-chrome-reveal:hover) .system-bar, .terminal-os .topbar-auto-hide:has(.transient-chrome-reveal:focus-visible) .system-bar { border-bottom-color: var(--line); background: var(--chrome); transform: translateY(0); transition-delay: 0ms; }
.terminal-os .topbar-auto-hide:has(.transient-chrome-reveal:hover) .transient-chrome-pill, .terminal-os .topbar-auto-hide:has(.transient-chrome-reveal:focus-visible) .transient-chrome-pill, .terminal-os .topbar-auto-hide:has(.system-bar:hover) .transient-chrome-pill, .terminal-os .topbar-auto-hide:has(.system-bar :focus-visible) .transient-chrome-pill, .terminal-os .topbar-auto-hide.provider-menu-open .transient-chrome-pill, .terminal-os .topbar-auto-hide.top-bar-menu-open .transient-chrome-pill { opacity: 0; }
.terminal-os .topbar-pin .icon { transition: transform 140ms ease; }
.terminal-os .topbar-pin.pinned .icon { transform: rotate(90deg); }
.terminal-os .system-bar .calendar-clock { border: 0; background: transparent; padding: 0; color: inherit; font: inherit; cursor: var(--cursor-pointer); border-radius: var(--density-radius); }
.terminal-os .system-bar .calendar-clock:is(:hover, [aria-expanded=true]) { background: var(--surface-hover); }
.terminal-os .system-bar .status-time { display: inline-flex; align-items: center; gap: calc(4 * var(--px)); white-space: nowrap; padding: 0 calc(4 * var(--px)); font-variant-numeric: tabular-nums; }
@media (max-width: 960px) { .terminal-os .system-bar .status-time { flex-direction: column; gap: 0; line-height: 1.05; } }
.terminal-os .system-accounts { display: flex; align-items: center; gap: 2px; margin-left: auto; }
.terminal-os .provider-divider { flex: 0 0 1px; }
.terminal-os .system-divider { width: 1px; height: 16px; margin: 0 3px; background: var(--line); }
.terminal-os .window-card-preview { position: relative; height: clamp(140px, 24vh, 220px); min-height: 112px; overflow: hidden; border-radius: 7px; background: var(--desktop); color: var(--accent); }
.terminal-os .overview-sheet .window-card-preview { min-height: 138px; }
.terminal-os .window-card-title { display: flex; align-items: center; gap: 8px; margin-top: 3px; }
.terminal-os .window-card-title strong { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .window-status { margin-left: auto; padding: 2px var(--density-pad-inline); border: var(--rule); border-radius: 999px; color: var(--muted); text-transform: uppercase; }
.terminal-os .window-card.minimized .window-status { border-color: var(--line); border-style: dashed; color: var(--muted); }
.terminal-os .window-card.minimized .window-card-preview { opacity: .5; }
.terminal-os .overview-empty { grid-column: 1 / -1; padding: 70px 20px; color: var(--muted); text-align: center; }
.terminal-os .agent-config-details { position: static; display: block; flex: 0 0 auto; }
.terminal-os .agent-config-menu-trigger { display: grid; width: var(--density-row-compact); height: var(--density-row-compact); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; cursor: pointer; }
.terminal-os .agent-config-menu-trigger:hover, .terminal-os .agent-config-menu-trigger[aria-expanded="true"] { background: var(--surface-selected); color: var(--ink); }
.terminal-os .agent-config-details .provider-icon { width: 13px; height: 13px; }
.terminal-os .agent-options-menu { position: absolute; z-index: 20; top: calc(var(--density-row) + var(--density-pad-block)); right: var(--density-pad-inline); width: min(calc(var(--room-panel-w) + var(--density-gap) * 10), calc(100% - (var(--density-pad-inline) * 2))); overflow: hidden; border: var(--rule); border-color: color-mix(in srgb, var(--line) 82%, var(--ink)); border-radius: calc(var(--density-radius) + var(--density-pad-block) / 2); background: var(--panel); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .agent-row-options-menu { position: fixed; top: 0; right: auto; z-index: 170; }
.terminal-os .agent-row-options-menu[data-carried-options] { z-index: 510; }
.terminal-os .agent-option-submenu[data-carried-options] { z-index: 520; }
.terminal-os .agent-option-list { display: grid; gap: calc(var(--density-pad-block) / 2); padding: var(--density-pad-block); }
.terminal-os .agent-details-option-list + .agent-routing-details, .terminal-os .agent-details-actions { border-top: var(--rule); }
.terminal-os .nav-row.details-expanded { background: var(--surface-hover); color: var(--ink); }
.terminal-os .agent-details-option-list:empty { display: none; }
.terminal-os .agent-details-option-list:empty + .agent-details-actions { border-top: 0; }
.terminal-os .agent-option-row { display: grid; width: 100%; min-height: var(--density-row-compact); align-items: center; grid-template-columns: auto minmax(0, 1fr) auto; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: transparent; color: inherit; text-align: left; list-style: none; }
.terminal-os .agent-option-row > span { color: var(--muted); text-align: left; white-space: nowrap; }
.terminal-os .agent-option-row > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); flex: 0 0 auto; }
.terminal-os .agent-option-row[data-remote-job-policy]:not(:has(> strong)) { display: flex; justify-content: space-between; white-space: nowrap; }
.terminal-os .agent-option-row strong { display: inline-flex; align-items: center; justify-content: flex-end; gap: var(--density-pad-block); min-width: 0; overflow: hidden; font-weight: 600; text-align: right; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .agent-option-row strong .icon { margin-right: 0; flex: 0 0 auto; }
.terminal-os .prompt-settings-collapsed { display: none; width: 100%; min-width: 0; align-items: center; gap: 1px; }
.terminal-os .prompt-settings-compact { display: none; width: calc(var(--nav-compact-icon-size) + var(--density-pad-inline) + var(--density-pad-inline)); height: var(--density-row-compact); padding: 0; place-items: center; border: 0; border-radius: var(--density-radius); background: transparent; color: var(--muted); cursor: pointer; }
.terminal-os .prompt-settings-compact .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .prompt-settings-compact:hover, .terminal-os .prompt-settings-compact:focus-visible, .terminal-os .prompt-settings-compact[aria-expanded="true"] { background: var(--surface-hover); color: var(--ink); }
.terminal-os .prompt-settings.collapsed .prompt-settings-collapsed { display: flex; }
.terminal-os .prompt-settings-collapsed .prompt-setting-kernel { flex: 0 1 auto; max-width: 130px; }
.terminal-os .prompt-settings-collapsed .prompt-setting-worktree { flex: 0 1 auto; max-width: 190px; }
.terminal-os .prompt-settings-collapsed .prompt-settings-compact { display: grid; flex: 0 0 calc(var(--nav-compact-icon-size) + var(--density-pad-inline) + var(--density-pad-inline)); }
.terminal-os .agent-inline-pending { background: var(--surface-hover); color: transparent; user-select: none; }
.terminal-os .app-tooltip { position: fixed; z-index: 520; padding: var(--tooltip-pad-block) var(--tooltip-pad-inline); border-radius: var(--tooltip-radius); background: var(--ink); color: var(--paper); font-weight: 500; line-height: 1; opacity: 0; pointer-events: none; transform: scale(.98); transform-origin: center; transition: opacity 100ms ease, transform 100ms ease; white-space: nowrap; }
.terminal-os .app-tooltip.multiline { white-space: pre-line; line-height: 1.4; }
.terminal-os .app-tooltip.visible { opacity: 1; transform: scale(1); }
.terminal-os .window-preview-surface { position: absolute; top: 0; left: 0; width: 200%; height: 200%; overflow: hidden; background: var(--desktop); container-type: size; pointer-events: none; transform: scale(.5); transform-origin: top left; user-select: none; }
.terminal-os .carry-layer { position: fixed; z-index: 500; inset: 0; pointer-events: none; }
.terminal-os .carry-token { position: fixed; display: grid; width: 36px; height: 36px; place-items: center; border: var(--rule); border-color: color-mix(in srgb, var(--ink) 28%, var(--line)); border-radius: 50%; background: color-mix(in srgb, var(--panel) 94%, transparent); box-shadow: var(--window-shadow) !important; backdrop-filter: blur(16px); transform: translateZ(0); transition: left 45ms linear, top 45ms linear, box-shadow 140ms ease; }
.terminal-os .carry-token::before { position: absolute; display: none; width: 44px; height: 44px; border: 1.5px solid color-mix(in srgb, var(--accent) 26%, transparent); border-radius: 50%; content: ""; }
.terminal-os .carry-token.working::before { display: block; border-top-color: var(--accent); animation: room-card-spin 1.4s linear infinite; }
.terminal-os .carry-token .provider-icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); }
.terminal-os .carry-token-tail { position: absolute; top: calc(var(--density-row) + var(--density-gap) * 1.5); left: 50%; padding: 2px 6px; border: var(--rule); border-color: color-mix(in srgb, var(--paper) 16%, transparent); border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2); background: var(--ink); color: var(--paper); font-weight: 500; letter-spacing: .04em; line-height: 1.25; opacity: 1; box-shadow: var(--window-shadow) !important; transform: translateX(-50%); transition: opacity 120ms ease; white-space: nowrap; }

.terminal-os .carry-panel { position: fixed; display: grid; container-name: agent-pane; container-type: inline-size; min-width: min(312px, calc(100vw - 20px)); max-height: calc(100vh - 20px); min-height: min(180px, calc(100vh - 20px)); grid-template-rows: auto minmax(0, 1fr) auto; overflow: hidden; border: var(--rule); border-color: color-mix(in srgb, var(--ink) 20%, var(--line)); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--panel); box-shadow: var(--window-shadow) !important; pointer-events: auto; }
.terminal-os .carry-panel.entering { animation: carry-panel-arrive 150ms cubic-bezier(.2, .75, .2, 1) both; }
.terminal-os .carry-panel.dragging { opacity: .84; box-shadow: var(--window-shadow) !important; transform: scale(1.006); }
.terminal-os .carry-panel.resizing { animation: none; user-select: none; }
.terminal-os .carry-panel.maximized { border-radius: 0; animation: none; }
.terminal-os .carry-resize-handle { z-index: 30; }
@keyframes carry-panel-arrive { from { opacity: 0; transform: scale(.96) translateY(5px); } }
.terminal-os .carry-panel-head { cursor: grab; }
.terminal-os .carry-panel-head:active { cursor: grabbing; }
.terminal-os .window-resize-handle { position: absolute; z-index: 20; display: block; touch-action: none; }

.terminal-os .resize-n, .terminal-os .resize-s { right: 9px; left: 9px; height: 8px; cursor: ns-resize; }
.terminal-os .resize-n { top: 0; }
.terminal-os .resize-s { bottom: 0; }
.terminal-os .resize-e, .terminal-os .resize-w { top: 9px; bottom: 9px; width: 8px; cursor: ew-resize; }
.terminal-os .resize-e { right: 0; }
.terminal-os .resize-w { left: 0; }

.terminal-os .resize-ne, .terminal-os .resize-se, .terminal-os .resize-sw, .terminal-os .resize-nw { width: 12px; height: 12px; }
.terminal-os .resize-ne { top: 0; right: 0; cursor: nesw-resize; }
.terminal-os .resize-se { right: 0; bottom: 0; cursor: nwse-resize; }
.terminal-os .resize-sw { bottom: 0; left: 0; cursor: nesw-resize; }
.terminal-os .resize-nw { top: 0; left: 0; cursor: nwse-resize; }
.terminal-os .work-countdown, .terminal-os .work-state { min-width: 3ch; color: var(--muted); font-variant-numeric: tabular-nums; text-align: right; }
.terminal-os .work-countdown + .work-countdown, .terminal-os .work-state + .work-countdown, .terminal-os .work-countdown + .work-state { margin-left: 6px; }
/* Row 1264: Room Browser audio markers (System bar pill, Window tab, Desk overview, Desks button dot). */
.terminal-os .browser-audio-pill { position: relative; display: inline-flex; flex: 0 1 auto; min-width: 0; max-width: calc(var(--px) * 240); height: calc(var(--px) * 26); align-items: center; border: var(--rule); border-color: color-mix(in srgb, var(--accent) 42%, var(--line)); border-radius: calc(var(--px) * 999); background: color-mix(in srgb, var(--accent) 12%, var(--panel)); color: var(--ink); overflow: hidden; }
.terminal-os .browser-audio-pill.hidden-desk { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 18%, var(--panel)); }
.terminal-os .browser-audio-pill.compact { max-width: calc(var(--px) * 32); height: calc(var(--px) * 28); }
.terminal-os .browser-audio-pill-main { display: inline-flex; min-width: 0; height: 100%; align-items: center; gap: calc(var(--px) * 5); padding: 0 calc(var(--px) * 7) 0 var(--density-pad-inline); border: 0; background: transparent; color: inherit; font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-pill.compact .browser-audio-pill-main { width: calc(var(--px) * 28); padding: 0; justify-content: center; }
.terminal-os .browser-audio-pill-main:hover { background: color-mix(in srgb, var(--accent) 14%, transparent); }
.terminal-os .browser-audio-icon { display: inline-grid; flex: none; place-items: center; color: var(--accent); }
.terminal-os .browser-audio-icon .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-label { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 550; }
.terminal-os .browser-audio-pill-mute { display: inline-grid; flex: none; width: calc(var(--px) * 26); height: 100%; padding: 0; border: 0; border-left: var(--rule); border-left-color: color-mix(in srgb, var(--accent) 28%, var(--line)); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); place-items: center; }
.terminal-os .browser-audio-pill-mute:hover { background: color-mix(in srgb, var(--accent) 18%, transparent); color: var(--ink); }
.terminal-os .browser-audio-pill-mute .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-menu { position: fixed; z-index: calc(var(--z-toast) * 4 + var(--z-dropdown)); top: calc(var(--system-row-h) + var(--px) * 6); right: calc(var(--density-gap) * 2); width: min(calc(var(--px) * 320), calc(100vw - var(--density-gap) * 3)); padding: calc(var(--px) * 6); border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: var(--paper); box-shadow: var(--window-shadow) !important; }
.terminal-os .browser-audio-menu-list { display: grid; gap: var(--density-pad-block); }
.terminal-os .browser-audio-menu-row { display: flex; align-items: center; gap: calc(var(--px) * 6); padding: var(--density-pad-block); border-radius: var(--density-radius); }
.terminal-os .browser-audio-menu-row:hover { background: var(--panel); }
.terminal-os .browser-audio-menu-show { display: flex; flex: 1; min-width: 0; align-items: center; gap: var(--density-gap); padding: var(--density-pad-block); border: 0; background: transparent; color: var(--ink); text-align: left; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-row-icon { display: inline-grid; flex: none; width: calc(var(--px) * 22); height: calc(var(--px) * 22); place-items: center; border-radius: 50%; background: color-mix(in srgb, var(--accent) 14%, transparent); color: var(--accent); }
.terminal-os .browser-audio-row-icon .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-row-copy { display: grid; min-width: 0; gap: var(--px); }
.terminal-os .browser-audio-row-copy strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 550; }
.terminal-os .browser-audio-row-copy small { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); }
.terminal-os .browser-audio-menu-mute { display: inline-flex; flex: none; align-items: center; gap: var(--density-pad-block); height: calc(var(--px) * 26); padding: 0 var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-menu-mute:hover { border-color: var(--accent); background: var(--surface-selected); }
.terminal-os .browser-audio-menu-mute .icon, .terminal-os .browser-audio-menu-mute-all .icon { width: calc(var(--px) * 13); height: calc(var(--px) * 13); }
.terminal-os .browser-audio-menu-mute-all { display: flex; width: 100%; align-items: center; justify-content: center; gap: calc(var(--px) * 6); height: calc(var(--px) * 28); margin-top: calc(var(--px) * 6); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .browser-audio-menu-mute-all:hover { border-color: var(--accent); background: var(--surface-selected); }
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
