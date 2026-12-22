// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The dock, its tiles and Start, and the agents panel's place, drawn only with the shell's own roles (--chrome, --ink,
// --muted, --line, --accent, --window-shadow, --system-row-h). A dock tile is the Desktop's tile bubble (.desktop-icon-bubble)
// at dock size: every length scales by 44/76. Text sizes come from the shell's two type sizes (prototype-styles.ts).
// Left column: dock room (none when hidden) + pinned compact agents panel. Top bar first slot aligns over dock tiles.
// Hidden dock slides off-screen left and reveals on edge hover. Kept apps scroll on short screens while Settings/Start stay pinned.
// Dragged tiles use touch-action: pan-y along the dock and show a ghost + drop gap. Unread badges grow from circle to pill.
export const dockStyles = `
@property --dock-room { syntax: "<length>"; inherits: true; initial-value: 0px; }
@property --panel-pin { syntax: "<length>"; inherits: true; initial-value: 0px; }
.terminal-os .shell{--dock-w:64px;--dock-room:var(--dock-w);--panel-compact:300px;--panel-expanded:min(540px,calc(100vw - var(--dock-room) - 32px));--dock-column:calc(var(--dock-room) + var(--panel-pin));transition:--panel-pin .3s cubic-bezier(.2,.8,.2,1),--dock-room .26s cubic-bezier(.2,.8,.2,1);}
.terminal-os .shell.agents-panel-beside{--panel-pin:var(--panel-compact);}
@media (max-width:960px){.terminal-os .shell.agents-panel-beside{--panel-pin:0px;}}
@media (max-width:680px){.terminal-os .shell{--panel-compact:min(var(--workflow-settings-width),calc(100vw - var(--dock-room) - var(--density-gap)));}}
.terminal-os .shell.dock-hidden{--dock-room:0px;}
.terminal-os .system-bar>.system-dock-slot{display:flex;flex:none;align-items:center;width:calc(var(--dock-w) - 2px);padding-left:calc(var(--dock-w) / 2 - 18px);box-sizing:border-box;}
.terminal-os .dock{position:fixed;z-index:150;top:var(--system-row-h);bottom:0;left:0;display:flex;flex-direction:column;justify-content:space-between;width:var(--dock-w);padding:10px 0;box-sizing:border-box;overflow:visible;transition:transform .26s cubic-bezier(.2,.8,.2,1),background-color .2s,box-shadow .2s;}
.terminal-os .dock.auto-hidden{transform:translateX(calc(-100% - 16px));}
.terminal-os .dock.auto-hidden.revealed{transform:none;border-right:var(--rule);background:var(--chrome);box-shadow:var(--window-shadow) !important;}
.terminal-os .dock-edge{position:fixed;z-index:160;top:var(--system-row-h);bottom:0;left:0;width:2px;}
.terminal-os .dock-list{display:flex;flex-direction:column;align-items:center;margin:0;padding:0;list-style:none;}
.terminal-os .dock-list[data-dock-kept]{flex:0 1 auto;min-height:0;overflow:hidden auto;scrollbar-width:none;}
.terminal-os .dock-list[data-dock-kept]::-webkit-scrollbar{display:none;}
.terminal-os .dock-bottom{flex:none;}
.terminal-os .dock-row { position: relative; margin: 3px 0; }
.terminal-os .dock-tile { position: relative; display: grid; width: 48px; height: 48px; padding: 0; place-items: center; border: 0; border-radius: 14px; background: transparent; color: var(--ink); cursor: pointer; }
.terminal-os .dock-tile:focus-visible { outline: 2px solid var(--accent); outline-offset: -1px; }
.terminal-os .dock .desktop-icon-bubble, .terminal-os .dock-drag-ghost .desktop-icon-bubble { width: 44px; height: 44px; border-radius: 12px; border-color: color-mix(in srgb, var(--line) 52%, transparent); transition: transform .14s ease-out; }
:root[data-theme="dark"] .terminal-os .dock .dock-tile:not([data-open="true"]) .desktop-icon-bubble { border-color: var(--line); background: var(--panel); }
.terminal-os .dock .desktop-icon-bubble > .icon, .terminal-os .dock-drag-ghost .desktop-icon-bubble > .icon, .terminal-os .dock-totals > .icon { width: 19px; height: 19px; color: color-mix(in srgb, var(--ink) 74%, var(--muted)); }
.terminal-os .dock-tile:is(:hover, [data-open="true"]) .desktop-icon-bubble > .icon, .terminal-os .dock-start:is(.active, :hover, :focus-visible) .dock-totals > .icon { color: var(--ink); }
.terminal-os .dock-tile[data-open="true"] .desktop-icon-bubble { border-color: color-mix(in srgb, var(--accent) 32%, var(--line)); background: var(--surface-selected); }
.terminal-os .dock-tile:hover .desktop-icon-bubble { transform: translateY(-1px) scale(1.06); }
.terminal-os .dock-tile:active .desktop-icon-bubble { transform: scale(.96); }
.terminal-os .dock-open-mark { position: absolute; top: 50%; left: -6px; width: 3px; height: var(--text-fade-width); border-radius: 999px; background: var(--accent); opacity: .9; transform: translateY(-50%); }
.terminal-os .dock-divider { width: var(--density-row); height: 1px; margin: var(--density-gap) 0; background: color-mix(in srgb, var(--ink) 18%, transparent); }
.terminal-os .dock-drop-gap { height: 0; transition: height .16s ease-out; }
.terminal-os .dock-drop-gap.open { height: 54px; }
/* The counts are the Start button. Leave a little more room for the hit area than the frame. */
.terminal-os .dock-start { width: auto; min-width: var(--touch-target); height: auto; min-height: var(--touch-target); border-radius: calc(12 * var(--px)); }
.terminal-os .dock-totals { display: grid; min-width: calc(38 * var(--px)); min-height: var(--touch-target); align-content: center; padding: calc(3 * var(--px)) calc(4 * var(--px)); justify-content: center; border: var(--rule); border-radius: calc(11 * var(--px)); background: var(--panel); font-variant-numeric: tabular-nums; }
.terminal-os .dock-start:is(.active, :hover, :focus-visible) .dock-totals { background: var(--surface-selected); border-color: var(--accent); }
.terminal-os .dock-totals > .room-agent-summary-item { display: grid; grid-template-columns: calc(12 * var(--px)) auto; justify-items: center; align-items: center; gap: calc(3 * var(--px)); line-height: 1.1; }
.terminal-os .dock-tile, .terminal-os .desktop-builtin-tile, .terminal-os .desktop-app-tile { touch-action: pan-x pan-y; user-select: none; -webkit-user-select: none; -webkit-touch-callout: none; -webkit-user-drag: none; }
.terminal-os .dock-tile, .terminal-os .desktop-builtin-tile { touch-action: none; }
.terminal-os .dock .dock-tile { touch-action: pan-y; }
.terminal-os .dock-drag-ghost { position: fixed; z-index: 600; top: 0; left: 0; margin: -22px 0 0 -22px; pointer-events: none; opacity: .92; filter: drop-shadow(0 8px 14px color-mix(in srgb, var(--ink) 18%, transparent)); }
.terminal-os .dock-drag-ghost.removing .desktop-icon-bubble { opacity: .5; transform: scale(.9); }
.terminal-os .dock-drag-ghost .dock-remove-label { position: absolute; top: 50px; left: 22px; translate: -50% 0; }
.terminal-os.dock-drag, .terminal-os.dock-drag * { user-select: none !important; cursor: grabbing !important; }
.terminal-os .dock-tile-menu { position: fixed; z-index: 400; width: 200px; padding: var(--density-pad-block); }
.terminal-os .dock-tile-menu .agent-option-row { grid-template-columns: minmax(0, 1fr) auto; }
.terminal-os .dock-tile-menu [data-action="tile-remove"], .terminal-os .dock-tile-menu [data-action="tile-delete"] { margin-top: var(--density-pad-block); border-top: var(--rule); border-top-left-radius: 0; border-top-right-radius: 0; }
.terminal-os .dock-tile-menu [data-action="tile-remove"]:hover, .terminal-os .dock-tile-menu [data-action="tile-delete"] { color: var(--danger); }
.terminal-os .settings-app-more { width: var(--density-row-compact); padding: 0; }
.terminal-os .provider-menu .nav-row.danger { color: var(--danger); }
.terminal-os .provider-menu.settings-app-uninstall-menu { width: auto; min-width: calc(var(--density-gap) * 18); padding: var(--density-pad-block); }
.terminal-os .agents-panel { position: fixed; z-index: 140; top: var(--system-row-h); bottom: 0; left: var(--dock-room); display: flex; flex-direction: column; width: var(--panel-compact); overflow: hidden; border-right: var(--rule); background: var(--paper); color: var(--ink); transition: width .32s cubic-bezier(.2, .8, .2, 1), box-shadow .32s; }
.terminal-os .agents-panel:not(.pinned), .terminal-os .agents-panel[data-width="expanded"] { bottom: calc(var(--prompt-h) + var(--prompt-overlay-extra) + var(--density-gap) * 2); box-shadow: var(--window-shadow) !important; }
.terminal-os .agents-panel[data-width="expanded"] { width: var(--panel-expanded); border-bottom: var(--rule); border-bottom-right-radius: calc(var(--density-radius) + var(--density-pad-block) / 2); }
@media (max-width: 960px) { .terminal-os .agents-panel { border-bottom: var(--rule); border-bottom-right-radius: calc(var(--density-radius) + var(--density-pad-block) / 2); } .terminal-os .agents-panel [data-action="pin-panel"] { display: none; } }
.terminal-os .app-tile-badge { position: absolute; z-index: 1; display: grid; min-width: 18px; height: 18px; padding: 0 5px; place-items: center; border-radius: 999px; background: color-mix(in srgb, var(--status-unread) 76%, var(--ink)); color: var(--paper); font-weight: 650; line-height: 1; font-variant-numeric: tabular-nums; outline: 2px solid var(--chrome); pointer-events: none; }
:root[data-theme="dark"] .terminal-os .app-tile-badge { background: var(--status-unread); color: var(--paper); }
.terminal-os .app-tile-badge:not(.pill) { width: 18px; padding: 0; }
.terminal-os .dock-tile > .app-tile-badge { top: -3px; right: -4px; }
.terminal-os .dock-audio-badge { position: absolute; z-index: calc(var(--z-raised) + 1); right: calc(var(--px) * -4); bottom: calc(var(--px) * -2); display: grid; width: calc(var(--px) * 18); height: calc(var(--px) * 18); place-items: center; border-radius: 50%; background: var(--accent); color: var(--action-label); outline: calc(var(--px) * 2) solid var(--chrome); pointer-events: none; }
.terminal-os .dock-audio-badge > .icon { width: calc(var(--px) * 11); height: calc(var(--px) * 11); }
.terminal-os .desktop-builtin-tile > .app-tile-badge { top: 0; left: calc(50% + 27px); outline: 2px solid var(--desktop); }
.terminal-os .apps-launcher-sheet { width: min(640px, 100%); }
/* One size whatever the search finds and however many Apps arrive: the tiles scroll inside. A phone sheet has its own height. */
.terminal-os .apps-launcher-sheet:not([data-phone-sheet]) { display: grid; grid-template-rows: auto minmax(0, 1fr); height: min(calc(var(--px) * 440), 100%); overflow: hidden; }
.terminal-os .apps-launcher-sheet:not([data-phone-sheet]) > .apps-launcher-grid { align-content: start; overflow: auto; }
.terminal-os .apps-launcher-sheet > .command-search > .icon { width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); color: var(--muted); }
.terminal-os .apps-launcher-grid { grid-template-columns: repeat(4, minmax(0, 1fr)); grid-auto-rows: auto; row-gap: calc(var(--density-gap) + var(--density-pad-block) * 1.5); justify-content: center; padding: var(--density-gap) calc(var(--density-gap) * 2) calc(var(--density-gap) * 2); }
.terminal-os .apps-launcher-grid .desktop-tile { width: 100%; height: auto; grid-template-columns: minmax(0, 1fr); grid-template-rows: calc(var(--density-gap) * 9.5) auto; gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .apps-launcher-grid .desktop-tile-caption > strong { display: block; white-space: nowrap; text-overflow: ellipsis; }
.terminal-os .window-card-icon { position: absolute; inset: 0; display: grid; place-items: center; }
.terminal-os .window-card-icon > .icon { width: var(--top-h); height: var(--top-h); }
`
