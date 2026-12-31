// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const screenshotEditorStyles = `.ds-modal.screenshot-editor[data-size="lg"] { box-sizing: border-box; padding: 0; margin: 0; width: 100vw; max-width: 100vw; height: 100dvh; max-height: 100dvh; border-radius: 0; }
.ds-modal.screenshot-editor[data-size="lg"] .ds-modal-inner:not([data-phone-sheet]) { animation: none; }
.ds-modal.screenshot-editor[data-size="lg"] .ds-modal-inner { width: 100%; max-height: 100%; border-radius: 0; height: 100%; display: flex; flex-direction: column; background: var(--panel); }
.screenshot-editor .ds-modal-body { flex: 1; min-height: 0; display: flex; flex-direction: column; }
.screenshot-editor .ds-modal-footer { display: flex; align-items: center; gap: var(--density-gap); }
.screenshot-editor .ds-modal-footer span { margin-right: auto; color: var(--muted); }
.screenshot-editor-tools { display: flex; flex-wrap: wrap; align-items: center; gap: var(--density-gap); padding-bottom: var(--ap-gap); }
.screenshot-editor-stage { flex: 1; min-height: 0; overflow: auto; display: grid; place-items: center; padding: calc(var(--px) * 4); box-sizing: border-box; background: var(--panel); }
.screenshot-editor-view-only { color: var(--muted); font-size: var(--ui-text-small); }
.screenshot-editor-stage[data-view-only] > img { display: block; max-width: 100%; max-height: calc(100dvh - (var(--px) * 210)); width: auto; height: auto; }
.screenshot-editor-stage[data-actual-size="true"] { display: block; place-items: start; }
.screenshot-editor-stage[data-actual-size="true"] > img { max-width: none; max-height: none; }
.screenshot-editor-image { position: relative; max-width: 100%; width: fit-content; }
.screenshot-editor-image[style] { width: min(100%, calc(var(--shot-w) * var(--px) * 3), calc((100dvh - (var(--px) * 210)) * var(--shot-w) / var(--shot-h))); }
.screenshot-editor-image > canvas:not(.screenshot-editor-preview) { display: block; max-width: 100%; max-height: calc(100dvh - (var(--px) * 210)); width: auto; height: auto; touch-action: none; cursor: var(--cursor-crosshair); }
.screenshot-editor .ds-button[aria-pressed="true"] { outline: calc(var(--px)*2) solid var(--accent); outline-offset: calc(var(--px)*-2); }
.screenshot-editor-tool-group { display: flex; align-items: center; gap: var(--ap-gap-small); padding-right: var(--density-gap); border-right: var(--rule); }
.screenshot-editor-tool-group:last-child { padding-right: 0; border-right: 0; }
.screenshot-editor-swatches { display: grid; grid-template-columns: repeat(5, auto); gap: var(--ap-gap-small); }
.screenshot-editor-swatches .ds-button { padding: var(--ap-gap-small); min-height: 0; }
.screenshot-editor-current-color { width: calc(var(--px)*24); height: calc(var(--px)*24); border: var(--rule); border-radius: var(--tooltip-radius); }
.screenshot-editor-preview { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; }
.screenshot-editor-image[style] > canvas:not(.screenshot-editor-preview) { width: 100%; }
.screenshot-editor-image canvas[data-tool="select"] { cursor: var(--cursor-move); }
.screenshot-editor-image canvas[data-tool="text"] { cursor: var(--cursor-text); }
.screenshot-editor-text { position: absolute; box-sizing: border-box; margin: 0; padding: 0; border: 0; border-radius: 0; outline: calc(var(--px)*2) solid var(--accent); outline-offset: var(--px); min-height: 0; min-width: 0; resize: none; background: transparent; font-family: var(--ui-font); white-space: pre-wrap; overflow-wrap: anywhere; word-break: break-all; overflow: auto; }
.screenshot-editor-swatch { display: block; width: var(--ap-gap); height: var(--ap-gap); border: var(--rule); border-radius: 50%; }
@media (max-width: 700px) {
  .ds-modal.screenshot-editor[data-size="lg"] > .ds-modal-inner[data-phone-sheet] { padding-inline: 0; }
  .screenshot-editor .screenshot-editor-tool-group { padding-right: 0; border-right: 0; }
  .screenshot-editor :is(.screenshot-editor-tools .ds-button, .screenshot-editor-swatches .ds-button, .ds-modal-footer .ds-button) { min-height: var(--touch-target); min-width: var(--touch-target); }
  .screenshot-editor .phone-sheet-controls button { min-height: var(--touch-target); }
  .screenshot-editor .ds-modal-footer { flex-wrap: wrap; }
  .screenshot-editor .ds-modal-footer > span { flex: 1 0 100%; }
}`
