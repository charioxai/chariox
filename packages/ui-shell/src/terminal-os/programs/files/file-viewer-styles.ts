// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The Files window's viewer. It draws in the window's own colours (light and dark), and its code in the colours the highlighter gives
// each token as --hl (light) and --hd (dark).
export const fileViewerStyles = `
.terminal-os [data-files-viewer] { position: relative; --ap-mono: var(--font-mono); --ap-surface: var(--panel); display: flex; flex-direction: column; width: 100%; height: 100%; min-width: 0; min-height: 0; background: var(--panel); color: var(--ink); }
.terminal-os [data-files-viewer] .files-viewer-empty { display: flex; flex: 1; flex-direction: column; align-items: center; justify-content: center; gap: var(--density-gap); margin: 0; padding: calc(var(--density-gap) * 2); color: var(--ink); line-height: 1.6; text-align: center; overflow-wrap: anywhere; }
.terminal-os [data-files-viewer] .files-viewer-error { margin: 0; padding: calc(var(--density-gap) * 1.5); color: var(--ink); line-height: 1.6; overflow-wrap: anywhere; }
.terminal-os [data-files-viewer] .files-viewer-empty small { color: var(--muted); }
.terminal-os [data-files-viewer] .files-viewer-text { position: relative; flex: 1; min-height: 0; overflow: auto; padding: calc(var(--density-gap) + var(--density-pad-block)) calc(var(--density-gap) * 2); font-family: var(--font-mono); line-height: 1.55; tab-size: 2; outline: none; }
.terminal-os [data-files-viewer] .files-viewer-text:focus-visible { outline: var(--px) solid var(--line); outline-offset: calc(var(--px) * -1); }
.terminal-os [data-files-viewer] .files-viewer-text code { display: block; width: max-content; min-width: 100%; white-space: pre; font: inherit; }
.terminal-os [data-files-viewer] .files-viewer-text[data-files-wrap="true"] code { width: 100%; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os [data-files-viewer] code span { color: var(--hl, inherit); }
:root[data-theme="dark"] .terminal-os [data-files-viewer] code span { color: var(--hd, inherit); }
.terminal-os [data-files-viewer] .files-viewer-status { display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-gap); min-height: calc(var(--density-row) + var(--density-pad-block)); padding: 0 var(--density-pad-inline) 0 calc(var(--density-gap) * 2); border-top: var(--rule); color: var(--muted); white-space: nowrap; }
.terminal-os [data-files-viewer] .files-viewer-status > [data-files-position] { flex: 1 1 0; min-width: 0; padding: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink); }
.terminal-os [data-files-viewer] .files-viewer-status > .files-viewer-error { flex: 1 1 0; min-width: 0; padding: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.terminal-os [data-files-viewer] .files-viewer-status > .window-action { margin-left: auto; width: var(--density-row-compact); height: var(--density-row-compact); }
.terminal-os [data-files-viewer] .files-viewer-goto-line { flex: 0 0 auto; padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline); border: 0; border-radius: var(--density-radius); color: var(--muted); background: transparent; font: inherit; font-variant-numeric: tabular-nums; cursor: var(--cursor-pointer); }
.terminal-os [data-files-viewer] .files-viewer-goto-line:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os [data-files-viewer] .files-viewer-markdown { display: flex; flex: 1; flex-direction: column; min-height: 0; min-width: 0; }
.terminal-os [data-files-viewer] .files-viewer-tabs { display: flex; flex: 0 0 auto; align-items: center; gap: var(--density-pad-block); padding: 0 calc(var(--density-gap) * 2); border-bottom: var(--rule); }
.terminal-os [data-files-viewer] .files-viewer-tabs .window-tab { flex: 0 0 auto; height: calc(var(--density-row) + var(--density-pad-block) / 2); margin-bottom: calc(var(--px) * -1); padding: 0 var(--density-pad-inline); border: 0; border-bottom: calc(var(--density-pad-block) / 2) solid transparent; border-radius: var(--density-radius) var(--density-radius) 0 0; font: inherit; background: transparent; color: var(--muted); cursor: var(--cursor-pointer); }
.terminal-os [data-files-viewer] .files-viewer-tabs .window-tab:first-child { margin-left: calc(var(--density-pad-inline) * -1); }
.terminal-os [data-files-viewer] .files-viewer-tabs .window-tab::before, .terminal-os [data-files-viewer] .files-viewer-tabs .window-tab::after { display: none; }
.terminal-os [data-files-viewer] .files-viewer-tabs .window-tab:hover { background: var(--surface-hover); color: var(--ink); }
.terminal-os [data-files-viewer] .files-viewer-tabs .window-tab.active { border-bottom-color: var(--ink); background: transparent; color: var(--ink); font-weight: 600; }
.terminal-os [data-files-viewer] .files-viewer-rendered { flex: 1; min-height: 0; overflow: auto; padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 2); line-height: 1.6; color: var(--ink); overflow-wrap: anywhere; }
.terminal-os [data-files-viewer] .files-media-preview:not([hidden]) { display: contents; }
.terminal-os [data-files-viewer] .files-viewer-image { display: grid; flex: 1; min-height: 0; place-items: center; overflow: auto; padding: calc(var(--density-gap) * 1.5); }
.terminal-os [data-files-viewer] .files-viewer-image img { display: block; max-width: 100%; max-height: 100%; object-fit: contain; }
.terminal-os [data-files-viewer] .files-viewer-loading { position: absolute; inset: 0; display: flex; }
.terminal-os [data-files-viewer] .files-viewer-pdf { flex: 1; min-height: 0; width: 100%; border: 0; background: var(--panel); }
.terminal-os [data-files-viewer] .files-viewer-card { flex: 1; min-height: 0; background: var(--panel); padding: calc(var(--density-gap) * 3) calc(var(--density-gap) * 2); }
.terminal-os [data-files-viewer] .files-viewer-card strong, .terminal-os [data-files-viewer] .files-viewer-card h2 { max-width: min(calc(var(--px) * 420), 100%); overflow-wrap: anywhere; }
.terminal-os [data-files-viewer] .files-viewer-card dl { width: min(calc(var(--px) * 420), 100%); margin: calc(var(--density-gap) * 1.5) 0 calc(var(--density-gap) * 2); padding: 0 calc(var(--density-gap) * 1.5); border: var(--rule); border-radius: var(--density-radius); background: color-mix(in srgb, var(--ink) 3%, var(--panel)); text-align: left; }
.terminal-os [data-files-viewer] .files-viewer-card dl > div { display: grid; grid-template-columns: calc(var(--px) * 84) minmax(0, 1fr); align-items: baseline; gap: var(--density-gap); padding: calc(var(--density-gap) * 1.25) 0; border-bottom: var(--rule); }
.terminal-os [data-files-viewer] .files-viewer-card dl > div:last-child { border-bottom: 0; }
.terminal-os [data-files-viewer] .files-viewer-card dt, .terminal-os [data-files-viewer] .files-viewer-card dd { line-height: 1.45; }
.terminal-os [data-files-viewer] .files-viewer-card dt { color: var(--muted); }
.terminal-os [data-files-viewer] .files-viewer-card dd { margin: 0; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; }
.terminal-os [data-files-viewer] .files-viewer-card p { display: none; }
.terminal-os [data-files-viewer] .files-viewer-card .button-inverted { height: var(--density-row-compact); min-height: var(--density-row-compact); border-radius: var(--density-radius); }
.terminal-os [data-files-viewer] .files-vcard-bar { display: flex; flex: 0 0 auto; align-items: center; justify-content: space-between; gap: var(--density-gap); padding: var(--density-gap) calc(var(--density-gap) * 2); border-bottom: var(--rule); background: var(--panel); color: var(--ink); }
.terminal-os [data-files-viewer] .files-vcard-bar .button-inverted { height: var(--density-row-compact); min-height: var(--density-row-compact); border-radius: var(--density-radius); }
.terminal-os [data-files-viewer] :is(.files-viewer-text, .files-viewer-rendered, .files-viewer-image) { scrollbar-width: thin; scrollbar-color: color-mix(in srgb, var(--muted) 55%, transparent) transparent; }
@media (max-width: 700px) {
  .terminal-os [data-files-viewer] .files-viewer-tabs .window-tab { height: auto; min-height: var(--touch-target); }
  .terminal-os [data-files-viewer] .files-viewer-status > .window-action { width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); }
  .terminal-os [data-files-viewer] .files-viewer-status > [data-files-goto-line],
  .terminal-os [data-files-viewer] .files-viewer-card .button-inverted,
  .terminal-os [data-files-viewer] .files-vcard-bar .button-inverted { height: auto; min-height: var(--touch-target); }
}
`
