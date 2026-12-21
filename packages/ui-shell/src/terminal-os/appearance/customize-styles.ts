// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Customize's own looks, loaded with its chunk: the title line with the labelled
// Pick from screen button, the value preview (a swatch), the font drawn in itself, the colour picker, the stepped-aside Settings rule,
// the pick outline, and the phone cancel bar. Sizes are the registry's tokens; the picker's field and strip are drawn in the colour space
// itself (black, white and the hues), not in the skin.
export const customizeStyles = `
.terminal-os .customize-title > .settings-window-section { padding: 0; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os [data-customize-tree] > .nav-row-action:first-child { margin-bottom: var(--density-pad-block); padding-bottom: var(--density-pad-block); border-bottom: var(--rule); }
.terminal-os [data-customize-tree] > .nav-row-action:first-child > .nav-row { color: var(--muted); }
.terminal-os .customize-title .customize-pick-button { width: auto; flex: none; white-space: nowrap; }
.terminal-os .customize-title .customize-pick-button[aria-pressed="true"] { background: var(--surface-selected); }
@container (max-width: 34rem) { .terminal-os .customize-title > .appearance-value, .terminal-os .customize-title > .appearance-trail { flex: none; } }
.terminal-os .shell[data-phone-window="true"] .customize-title > .appearance-value, .terminal-os .shell[data-phone-window="true"] .customize-title > .appearance-trail { flex: none; }
.terminal-os .window-frame[data-pick-aside] { visibility: hidden; pointer-events: none; }
.terminal-os[data-picking-screen] .shell[data-phone-window="true"] .prompt-bar { visibility: hidden; pointer-events: none; }
.terminal-os .customize-swatch { flex: none; box-sizing: border-box; width: var(--nav-compact-icon-size); height: var(--nav-compact-icon-size); padding: 0; border: var(--rule); border-color: color-mix(in srgb, var(--line) 70%, var(--ink)); border-radius: calc(var(--density-radius) - var(--density-pad-block)); }
.terminal-os .customize-font { font-family: var(--ui-font); }
.terminal-os .customize-colour { display: grid; gap: var(--density-gap); width: calc(var(--room-panel-w) * 1.5); padding: var(--density-pad-block); }
.terminal-os .customize-colour input { background: var(--panel); font-variant-numeric: tabular-nums; }
.terminal-os .customize-sv { position: relative; aspect-ratio: 2 / 1; border: var(--rule); border-radius: var(--density-radius); background-image: linear-gradient(to top, black, transparent), linear-gradient(to right, white, transparent); touch-action: none; }
.terminal-os .customize-hue { position: relative; height: calc(var(--density-gap) + var(--density-pad-block)); border-radius: var(--density-gap); background: linear-gradient(to right, red, yellow, lime, cyan, blue, magenta, red); touch-action: none; }
.terminal-os .customize-knob { position: absolute; width: calc(var(--density-gap) + var(--density-pad-block)); height: calc(var(--density-gap) + var(--density-pad-block)); margin: calc((var(--density-gap) + var(--density-pad-block)) / -2) 0 0 calc((var(--density-gap) + var(--density-pad-block)) / -2); box-sizing: border-box; border: calc(var(--density-pad-block) / 2) solid white; border-radius: 50%; outline: var(--rule); outline-color: var(--ink); pointer-events: none; }
.terminal-os .customize-hue > .customize-knob { top: 50%; }
.terminal-os .customize-swatches { display: grid; grid-template-columns: repeat(10, 1fr); gap: calc(var(--density-gap) / 2); }
.terminal-os .customize-swatches > .customize-swatch { width: auto; height: auto; aspect-ratio: 1; }
.terminal-os .customize-swatches > .customize-swatch:hover { border-color: var(--ink); }
.terminal-os .customize-pick-layer { position: fixed; inset: 0; z-index: var(--z-toast); user-select: none; -webkit-user-select: none; }
.terminal-os .customize-pick-outline { position: fixed; z-index: var(--z-toast); box-sizing: border-box; pointer-events: none; border: var(--density-pad-block) solid var(--accent); border-radius: var(--density-radius); background: color-mix(in srgb, var(--accent) 8%, transparent); }
.terminal-os .customize-pick-bar { position: fixed; left: var(--density-gap); right: var(--density-gap); bottom: max(var(--density-gap), env(safe-area-inset-bottom)); z-index: var(--z-toast); display: flex; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-pad-block) var(--density-pad-inline); border: var(--rule); border-radius: var(--density-radius); background: var(--panel); box-shadow: var(--window-shadow); }
.terminal-os .customize-save-as { gap: var(--density-gap); flex-wrap: wrap; }
.terminal-os .customize-save-as > .ui-input { flex: 1 1 calc(var(--density-gap) * 20); min-width: 0; }
.terminal-os .customize-save-as > .dialog-actions { margin: 0; padding-top: 0; gap: var(--density-pad-block); }
.terminal-os [data-customize-tree] .nav-row-action:hover .nav-row-count, .terminal-os [data-customize-tree] .nav-row-action:focus-within .nav-row-count { opacity: 1; }
@media (max-width: 700px) {
  .terminal-os .customize-page .customize-title { grid-template-columns: minmax(0, 1fr) auto 4.5rem; column-gap: var(--density-gap); grid-template-rows: var(--touch-target); min-height: var(--touch-target); padding: 0 var(--density-pad-inline); border: 0; background: transparent; }
  .terminal-os .customize-page .customize-title > .settings-window-section { grid-column: 1; grid-row: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .terminal-os .customize-page .customize-title > .appearance-value { grid-column: 2; grid-row: 1; width: auto; justify-content: flex-end; }
  .terminal-os .customize-page .customize-title > .appearance-trail { grid-column: 3; grid-row: 1; width: 4.5rem; }
  .terminal-os .customize-page .customize-title .button-secondary.button-secondary { min-height: var(--touch-target); height: var(--touch-target); box-sizing: border-box; }
  .terminal-os .customize-page .customize-title > .appearance-trail > .button-secondary.button-secondary { width: 4.5rem; justify-content: center; }
  .terminal-os [data-customize-tree] .nav-row-primary { min-height: var(--touch-target); }
  .terminal-os [data-customize-tree] .nav-row-primary > small { margin-left: auto; }
  .terminal-os [data-customize-tree] .nav-row-primary > .icon:last-child { margin-left: auto; }
  .terminal-os [data-customize-tree] .nav-row-primary > small + .icon:last-child { margin-left: var(--density-pad-inline); }
  .terminal-os [data-colour-picker] .customize-colour { width: 100%; }
  .terminal-os [data-colour-picker] .customize-sv { height: 9.75rem; aspect-ratio: auto; }
  .terminal-os [data-colour-picker] .customize-hue { height: 1.5rem; border-radius: var(--density-gap); }
  .terminal-os [data-colour-picker] .customize-colour-input { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: var(--density-gap); align-items: center; }
  .terminal-os [data-colour-picker] input, .terminal-os [data-colour-picker] .workflow-settings-button { min-height: var(--touch-target); height: var(--touch-target); box-sizing: border-box; }
  .terminal-os [data-colour-picker] .customize-swatches { grid-template-columns: repeat(5, minmax(0, 1fr)); gap: var(--density-gap); }
  .terminal-os [data-colour-picker] .customize-swatches > .customize-swatch { min-height: var(--touch-target); height: var(--touch-target); border-radius: var(--density-radius); }
  .terminal-os .window-frame[data-appearance-picking="true"] { display: none; }
  .terminal-os .customize-pick-layer { z-index: calc(var(--z-toast) * 2 + var(--z-modal)); }
  .terminal-os .customize-pick-outline { z-index: calc(var(--z-toast) * 2 + var(--z-modal) + var(--z-raised)); }
  .terminal-os .appearance-pick-tooltip { z-index: calc(var(--z-toast) * 3 + var(--z-modal)); }
  .terminal-os .customize-pick-bar { left: var(--overlay-scrollbar-gutter); right: var(--overlay-scrollbar-gutter); bottom: max(var(--overlay-scrollbar-gutter), env(safe-area-inset-bottom)); z-index: calc(var(--z-toast) * 3 + var(--z-modal)); min-height: 3rem; padding: var(--density-pad-inline) var(--density-gap) var(--density-pad-inline) var(--overlay-scrollbar-gutter); border-radius: calc(var(--density-radius) * 2); background: color-mix(in srgb, var(--chrome) 94%, transparent); color: var(--ink); backdrop-filter: blur(var(--overlay-scrollbar-gutter)); box-sizing: border-box; }
  .terminal-os .customize-pick-bar > .button-secondary.button-secondary { min-height: var(--touch-target); height: var(--touch-target); padding-inline: var(--overlay-scrollbar-gutter); }
}
`
