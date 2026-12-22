// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Lazy styles for the TabArrangementPopover (only loaded when the user opens Arrange tabs).
export const tabArrangementStyles = `
.terminal-os .desk-arrangement-popover { position: absolute; z-index: calc(var(--z-toast) + var(--z-modal)); top: calc(100% + var(--tooltip-offset)); right: 0; display: flex; width: min(calc(var(--room-panel-w) * 3 + var(--density-gap) * 2.5), calc(100vw - var(--density-gap) * 2)); max-height: calc(100vh - var(--top-h) - var(--density-gap) * 2); flex-direction: column; overflow: auto; border: var(--rule); border-radius: calc(var(--density-radius) + var(--density-pad-block) * 0.75); background: var(--paper); color: var(--ink); box-shadow: var(--window-shadow) !important; }
.terminal-os .tab-arrangement-popover { position: fixed; right: auto; width: min(calc(var(--room-panel-w) * 3 - var(--density-gap) * 2.5), calc(100vw - var(--density-gap) * 2)); max-height: min(calc(var(--room-panel-w) * 3 + var(--density-row) + var(--density-gap) * 2.5), calc(100vh - var(--density-gap) * 2)); cursor: var(--cursor-default); }
.terminal-os .tab-arrangement-preview { display: grid; color: var(--muted); place-items: center; }
.terminal-os .tab-arrangement-preview > .icon { width: calc(var(--nav-icon-size) + var(--density-pad-block) / 4); height: calc(var(--nav-icon-size) + var(--density-pad-block) / 4); }
.terminal-os .arrangement-presets { display: grid; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: var(--density-pad-block); padding: var(--density-pad-inline); border-bottom: var(--rule); }
.terminal-os .arrangement-preset { display: grid; min-width: 0; height: calc(var(--density-row) + var(--ap-gap)); padding: var(--tooltip-offset); border: calc(var(--density-pad-block) / 4) solid transparent; border-radius: var(--density-radius); background: transparent; color: var(--muted); place-items: center; }
.terminal-os .arrangement-preset:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os .arrangement-preset.selected { border-color: var(--line); background: var(--pane-active-header-surface); color: var(--ink); }
.terminal-os .arrangement-glyph { display: grid; width: calc(var(--density-row) + var(--ap-gap)); height: calc(var(--density-row-compact) - var(--density-pad-block) / 4); grid-template-columns: repeat(2, minmax(0, 1fr)); gap: calc(var(--density-pad-block) * 0.75); }
.terminal-os .arrangement-glyph.single-column { grid-template-columns: minmax(0, 1fr); }
.terminal-os .arrangement-glyph.custom { grid-template-rows: repeat(2, minmax(0, 1fr)); }
.terminal-os .arrangement-glyph .arrangement-glyph-add { position: relative; border: 0; }
.terminal-os .arrangement-glyph-add::before, .terminal-os .arrangement-glyph-add::after { position: absolute; content: ""; background: currentColor; left: 50%; top: 50%; transform: translate(-50%, -50%); }
.terminal-os .arrangement-glyph-add::before { width: var(--ap-chrome-small); height: calc(var(--density-pad-block) / 4); }
.terminal-os .arrangement-glyph-add::after { width: calc(var(--density-pad-block) / 4); height: var(--ap-chrome-small); }
.terminal-os .arrangement-glyph i { display: block; min-height: 0; border: calc(var(--density-pad-block) / 4) solid currentColor; border-radius: calc(var(--density-pad-block) / 2); }
.terminal-os .arrangement-glyph.freeform { position: relative; display: block; }
.terminal-os .arrangement-glyph.freeform i { position: absolute; width: calc(var(--ap-kind) * 2); height: var(--ap-small); background: var(--paper); }
.terminal-os .arrangement-glyph.freeform i:nth-child(1) { top: calc(var(--density-pad-block) / 4); left: calc(var(--density-pad-block) / 4); }
.terminal-os .arrangement-glyph.freeform i:nth-child(2) { top: var(--tooltip-pad-inline); left: var(--ap-gap); }
.terminal-os .arrangement-glyph.freeform i:nth-child(3) { right: 0; bottom: 0; }
.terminal-os .custom-grid-controls { display: grid; grid-template-columns: 1fr auto 1fr auto; align-items: center; gap: var(--density-gap); padding: var(--tooltip-pad-inline) var(--ap-kind); border-bottom: var(--rule); }
.terminal-os .custom-grid-label { color: var(--muted); font-weight: 600; text-transform: capitalize; }
.terminal-os .custom-grid-stepper button { display: inline-grid; width: calc(var(--density-row-compact) - var(--density-pad-block) / 2); height: calc(var(--density-row-compact) - var(--density-pad-block) / 2); padding: 0; border: 0; border-radius: var(--density-radius); background: transparent; color: inherit; place-items: center; }
.terminal-os .custom-grid-stepper button:hover { background: var(--surface-hover); }
.terminal-os .custom-grid-stepper .icon { width: var(--ap-small); height: var(--ap-small); }
.terminal-os .custom-grid-stepper { display: flex; align-items: center; border: var(--rule); border-radius: var(--density-radius); }
.terminal-os .custom-grid-stepper output { min-width: calc(var(--ap-kind) * 2); font-weight: 600; text-align: center; }
.terminal-os .arrangement-start { display: grid; min-height: calc(var(--room-panel-w) + var(--density-gap) * 5); align-content: center; justify-items: center; gap: var(--density-pad-block); padding: calc(var(--density-gap) * 3); color: var(--muted); text-align: center; }
.terminal-os .arrangement-start strong { color: var(--ink); }
.terminal-os .arrangement-start span { max-width: calc(var(--density-row) * 10); }
.terminal-os .arrangement-board { display: grid; min-height: calc(var(--room-panel-w) + var(--density-row) * 2 + var(--ap-kind)); grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--tooltip-pad-inline); padding: var(--density-pad-inline); background: var(--desktop); }
.terminal-os .arrangement-drop-slot { position: relative; display: grid; min-width: 0; min-height: calc(var(--density-gap) * 6); overflow: hidden; border: calc(var(--density-pad-block) / 4) dashed color-mix(in srgb, var(--muted) 48%, transparent); border-radius: var(--tooltip-pad-inline); color: var(--muted); place-items: center; transition: border-color var(--desk-slide-duration) ease, background-color var(--desk-slide-duration) ease; }
.terminal-os .arrangement-drop-slot.occupied { border-style: solid; border-color: var(--line); background: var(--paper); }
.terminal-os .arrangement-drop-slot.drag-over, .terminal-os .arrangement-tray.drag-over { border-color: var(--ink); background: var(--surface-selected); }
.terminal-os .arrangement-window { display: grid; width: 100%; height: 100%; min-height: calc(var(--density-gap) * 6); grid-template-rows: minmax(0, 1fr) calc(var(--density-row) - var(--tooltip-offset)); overflow: hidden; background: var(--frame-surface); user-select: none; }
.terminal-os .arrangement-window.dragging { opacity: .42; }
.terminal-os .arrangement-window-screen { position: relative; min-height: 0; overflow: hidden; border-bottom: var(--rule); background: var(--desktop); pointer-events: none; }
.terminal-os .arrangement-window-screen > div { position: absolute; top: 0; left: 0; width: 400%; height: 400%; overflow: hidden; transform: scale(.25); transform-origin: top left; }
.terminal-os .arrangement-window-title { display: flex; min-width: 0; align-items: center; gap: var(--tooltip-offset); padding: 0 var(--tooltip-pad-inline); }
.terminal-os .arrangement-window-title .icon { width: var(--ap-icon); height: var(--ap-icon); flex: 0 0 auto; }
.terminal-os .arrangement-window-title .icon:last-child:not(:first-child) { width: var(--ap-chrome-small); height: var(--ap-chrome-small); margin-left: auto; }
.terminal-os .arrangement-window-title strong { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os .arrangement-tray { display: grid; min-height: calc(var(--density-gap) * 9); grid-template-columns: max-content minmax(0, 1fr); gap: var(--ap-gap); align-items: stretch; padding: var(--density-pad-inline); border-top: var(--rule); }
.terminal-os .arrangement-tray-label { align-self: center; color: var(--muted); font-weight: 600; letter-spacing: .08em; text-transform: uppercase; }
.terminal-os .arrangement-tray > div { display: grid; grid-template-columns: repeat(auto-fill, minmax(calc(var(--density-row) * 4), 1fr)); gap: calc(var(--density-pad-block) * 1.5); }
.terminal-os .arrangement-tray .arrangement-window { height: calc(var(--density-row) * 2 - var(--density-pad-block) / 2); }
.terminal-os .arrangement-tray-empty { align-self: center; color: var(--muted); }
.terminal-os .arrangement-footer { display: flex; justify-content: flex-end; gap: calc(var(--density-pad-block) * 1.5); padding: var(--density-pad-inline); border-top: var(--rule); background: var(--chrome); }
`

export function ensureTabArrangementStyles() {
  if (typeof document === "undefined" || document.getElementById("chariox-tab-arrangement-styles")) return
  const style = document.createElement("style")
  style.id = "chariox-tab-arrangement-styles"
  style.textContent = tabArrangementStyles
  document.head.append(style)
}
