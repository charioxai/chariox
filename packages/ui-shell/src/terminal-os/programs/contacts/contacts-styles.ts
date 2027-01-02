// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const contactAvatarStyles = `
/* Circular monogram/photo avatar matching iOS Contacts list */
.terminal-os .contacts-avatar {
  display: inline-grid;
  place-items: center;
  border-radius: 50%;
  overflow: hidden;
  flex: none;
  font-weight: 650;
  letter-spacing: -0.01em;
  color: var(--action-label);
  background: var(--action-fill);
  box-shadow: var(--glass-shine-top);
  user-select: none;
}
.terminal-os .contacts-avatar[data-size="xs"] {
  width: calc(var(--px) * 28);
  height: calc(var(--px) * 28);
}
.terminal-os .contacts-avatar[data-size="sm"] {
  width: calc(var(--px) * 40);
  height: calc(var(--px) * 40);
}
.terminal-os .contacts-avatar[data-size="md"] {
  width: calc(var(--px) * 48);
  height: calc(var(--px) * 48);
}
.terminal-os .contacts-avatar[data-size="lg"] {
  width: calc(var(--px) * 84);
  height: calc(var(--px) * 84);
}
.terminal-os .contacts-avatar > img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
`

// Scoped styles for the shared iOS-style Contacts view (row 1145), used in both the standalone
// Contacts window and the Phone window's Contacts tab. Uses only Chariox palette/theme tokens
// and inherits the shell's two-size type system (all sub-text classes live in prototype-styles.ts).
export const contactsProgramStyles = `
.terminal-os .contacts-window {
  display: flex;
  flex-direction: column;
  height: 100%;
  min-height: 0;
  width: 100%;
  max-width: 100%;
  overflow: hidden;
  background: var(--body-glass);
  --muted: var(--glass-secondary);
  color: var(--ink);
}
.terminal-os .contacts-root {
  position: relative;
  display: flex;
  flex-direction: column;
  flex: 1 1 auto;
  min-height: 0;
  width: 100%;
  max-width: 100%;
  overflow: hidden;
  color: var(--ink);
}
.terminal-os .contacts-header {
  display: grid;
  grid-template-columns: minmax(calc(var(--px) * 44), auto) minmax(0, 1fr) minmax(calc(var(--px) * 44), auto);
  align-items: center;
  gap: var(--density-gap);
  padding: calc(var(--px) * 10) calc(var(--px) * 16) calc(var(--px) * 8);
  flex: none;
}
.terminal-os .contacts-header-left,
.terminal-os .contacts-header-right {
  display: inline-flex;
  align-items: center;
  gap: calc(var(--px) * 8);
}
.terminal-os .contacts-header-right {
  justify-content: flex-end;
}
.terminal-os .contacts-header-title {
  margin: 0;
  text-align: center;
  font-weight: 650;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.terminal-os .contacts-circle-btn {
  display: inline-grid;
  place-items: center;
  width: calc(var(--px) * 38);
  height: calc(var(--px) * 38);
  padding: 0;
  border: var(--rule);
  border-radius: 50%;
  background: var(--card-glass);
  color: var(--ink);
  box-shadow: var(--window-shadow);
  cursor: var(--cursor-pointer);
  flex: none;
}
:root[data-theme="dark"] .terminal-os .contacts-circle-btn {
  background: color-mix(in srgb, var(--panel) 90%, var(--ink) 10%);
  border-color: color-mix(in srgb, var(--line) 85%, var(--ink) 15%);
  box-shadow: var(--window-shadow);
}
.terminal-os .contacts-circle-btn:hover:not(:disabled) {
  background: var(--surface-hover);
}
.terminal-os .contacts-circle-btn:focus-visible,
.terminal-os .contacts-pill-btn:focus-visible,
.terminal-os .contacts-action-tile:focus-visible,
.terminal-os .contacts-row:focus-visible,
.terminal-os .contacts-mycard-btn:focus-visible,
.terminal-os .contacts-index-btn:focus-visible {
  outline: calc(var(--px) * 2) solid var(--pane-focus-border);
  outline-offset: var(--px);
}
.terminal-os .contacts-circle-btn > .icon {
  width: calc(var(--px) * 18);
  height: calc(var(--px) * 18);
}
.terminal-os .contacts-back-icon {
  transform: rotate(180deg);
}
.terminal-os .contacts-pill-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: calc(var(--px) * 6);
  min-height: calc(var(--px) * 36);
  padding: 0 calc(var(--px) * 14);
  border: var(--rule);
  border-radius: calc(var(--px) * 999);
  background: var(--card-glass);
  color: var(--ink);
  font-weight: 550;
  cursor: var(--cursor-pointer);
  white-space: nowrap;
}
.terminal-os .contacts-pill-btn:hover:not(:disabled) {
  background: var(--surface-hover);
}
.terminal-os .contacts-pill-btn:disabled {
  color: var(--glass-secondary);
  opacity: 1;
  cursor: var(--cursor-default);
}
.terminal-os .contacts-pill-btn[data-primary="true"]:enabled {
  background: var(--action-fill, var(--accent));
  border-color: var(--action-fill, var(--accent));
  color: var(--action-label, var(--paper));
}
.terminal-os .contacts-pill-btn[data-primary="true"]:hover:not(:disabled) {
  opacity: 0.9;
  background: var(--action-fill, var(--accent));
}
.terminal-os .contacts-menu-anchor {
  position: relative;
}
.terminal-os .contacts-menu-popover {
  position: absolute;
  top: calc(100% + calc(var(--px) * 6));
  right: 0;
  z-index: var(--z-modal);
  min-width: calc(var(--px) * 190);
  padding: calc(var(--px) * 4);
  border: var(--rule);
  border-radius: calc(var(--px) * 12);
  background: var(--lens);
  backdrop-filter: var(--frost);
  border-color: var(--edge);
  box-shadow: var(--window-shadow);
  display: grid;
  gap: calc(var(--px) * 2);
}
/* The menu opens into the window: to the right of a button at the left edge, to the left of one at the right edge. */
.terminal-os .contacts-header-left .contacts-menu-popover {
  right: auto;
  left: 0;
}
.terminal-os .contacts-menu-item {
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 10);
  width: 100%;
  min-height: calc(var(--px) * 40);
  padding: 0 calc(var(--px) * 12);
  border: 0;
  border-radius: calc(var(--px) * 8);
  background: transparent;
  color: var(--ink);
  text-align: left;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-menu-item:hover:not(:disabled) {
  background: var(--surface-hover);
}
.terminal-os .contacts-menu-item > .icon {
  width: calc(var(--px) * 16);
  height: calc(var(--px) * 16);
  color: var(--muted);
}
.terminal-os .contacts-notice {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  margin: 0 calc(var(--px) * 16) calc(var(--px) * 8);
  padding: calc(var(--px) * 10) calc(var(--px) * 14);
  border-radius: calc(var(--px) * 12);
  border: var(--rule);
  background: var(--card-glass);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
  flex: none;
}
.terminal-os .contacts-notice:is([data-contacts-book], [data-contacts-put-back-confirm]) {
  flex-wrap: wrap;
}
.terminal-os .contacts-notice:is([data-contacts-book], [data-contacts-put-back-confirm]) > span {
  flex: 1 1 calc(var(--px) * 220);
}
.terminal-os .contacts-notice[data-tone="danger"] {
  border-color: color-mix(in srgb, var(--danger) 36%, var(--line));
  background: color-mix(in srgb, var(--danger) 8%, var(--panel));
  color: var(--glass-danger);
}
.terminal-os .contacts-notice-actions {
  display: inline-flex;
  align-items: center;
  gap: calc(var(--px) * 8);
  flex: none;
}
.terminal-os .contacts-search-bar {
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 8);
  padding: 0 calc(var(--px) * 16) calc(var(--px) * 10);
  flex: none;
}
.terminal-os .contacts-search-field {
  position: relative;
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 8);
  flex: 1 1 auto;
  min-width: 0;
  min-height: calc(var(--px) * 40);
  padding: 0 calc(var(--px) * 36) 0 calc(var(--px) * 12);
  border: var(--rule);
  border-radius: calc(var(--px) * 999);
  background: var(--card-glass);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
}
.terminal-os .contacts-search-field > .icon {
  width: calc(var(--px) * 16);
  height: calc(var(--px) * 16);
  color: var(--muted);
  flex: none;
}
.terminal-os .contacts-search-input {
  flex: 1 1 auto;
  min-width: 0;
  border: 0;
  background: transparent;
  color: var(--ink);
  outline: 0;
  min-height: calc(var(--px) * 36);
}
.terminal-os .contacts-search-input::-webkit-search-cancel-button {
  appearance: none;
}
.terminal-os .contacts-search-clear {
  position: absolute;
  right: calc(var(--px) * 4);
  top: 50%;
  transform: translateY(-50%);
  display: inline-grid;
  place-items: center;
  width: calc(var(--px) * 28);
  height: calc(var(--px) * 28);
  padding: 0;
  border: 0;
  border-radius: 50%;
  background: transparent;
  color: var(--muted);
  cursor: var(--cursor-pointer);
  flex: none;
}
.terminal-os .contacts-list-wrap {
  position: relative;
  display: flex;
  flex: 1 1 auto;
  min-height: 0;
  width: 100%;
  overflow: hidden;
}
.terminal-os .contacts-scroll {
  flex: 1 1 auto;
  min-height: 0;
  min-width: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  padding: 0 calc(var(--px) * 28) calc(var(--px) * 16) calc(var(--px) * 16);
  scroll-padding-bottom: calc(var(--px) * 16);
}
.terminal-os .contacts-root[data-mode="standalone"] .contacts-scroll {
  padding-bottom: calc(var(--px) * 84);
  scroll-padding-bottom: calc(var(--px) * 84);
}
.terminal-os .contacts-mycard-btn {
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 14);
  width: 100%;
  padding: calc(var(--px) * 10) 0 calc(var(--px) * 14);
  border: 0;
  background: transparent;
  color: inherit;
  text-align: left;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-mycard-btn:hover {
  opacity: 0.88;
}
.terminal-os .contacts-mycard-copy {
  display: grid;
  gap: calc(var(--px) * 2);
  min-width: 0;
  flex: 1 1 auto;
}
.terminal-os .contacts-mycard-name {
  font-weight: 650;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.terminal-os .contacts-mycard-sub {
  color: var(--muted);
}
.terminal-os .contacts-favorites-strip {
  padding: calc(var(--px) * 4) 0 calc(var(--px) * 12);
}
.terminal-os .contacts-favorites-row {
  display: flex;
  gap: calc(var(--px) * 8);
  overflow-x: auto;
  padding-top: calc(var(--px) * 8);
  scrollbar-width: none;
}
.terminal-os .contacts-favorite-chip {
  display: inline-flex;
  align-items: center;
  gap: calc(var(--px) * 8);
  min-height: calc(var(--px) * 40);
  padding: calc(var(--px) * 4) calc(var(--px) * 12) calc(var(--px) * 4) calc(var(--px) * 6);
  border: var(--rule);
  border-radius: calc(var(--px) * 999);
  background: var(--card-glass);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
  color: var(--ink);
  white-space: nowrap;
  cursor: var(--cursor-pointer);
  flex: none;
}
.terminal-os .contacts-favorite-chip:hover {
  background: var(--surface-hover);
}
.terminal-os .contacts-section {
  display: block;
}
.terminal-os .contacts-section-letter {
  padding: calc(var(--px) * 10) 0 calc(var(--px) * 6);
  border-bottom: var(--rule);
  color: var(--muted);
  font-weight: 650;
}
.terminal-os .contacts-row {
  position: relative;
  display: flex;
  align-items: center;
  gap: calc(var(--px) * 14);
  width: 100%;
  min-height: calc(var(--px) * 58);
  padding: calc(var(--px) * 9) 0;
  border: 0;
  background: transparent;
  color: var(--ink);
  text-align: left;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-row::after {
  content: "";
  position: absolute;
  left: calc(var(--px) * 54);
  right: 0;
  bottom: 0;
  height: var(--px);
  background: var(--line);
}
.terminal-os .contacts-section .contacts-row:last-child::after {
  left: 0;
}
.terminal-os .contacts-row:hover {
  background: color-mix(in srgb, var(--surface-hover) 65%, transparent);
}
.terminal-os .contacts-row-body {
  display: grid;
  gap: calc(var(--px) * 2);
  min-width: 0;
  flex: 1 1 auto;
}
.terminal-os .contacts-row-name {
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.terminal-os .contacts-row-sub {
  color: var(--muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.terminal-os .contacts-row-star {
  color: var(--ink);
  flex: none;
  display: inline-grid;
  place-items: center;
}
.terminal-os .contacts-row-star > .icon {
  width: calc(var(--px) * 15);
  height: calc(var(--px) * 15);
  fill: currentColor;
}
${contactAvatarStyles}
/* Right-edge vertical A-Z # index scrubber matching iOS Contacts list */
.terminal-os .contacts-index-rail {
  position: absolute;
  top: calc(var(--px) * 16);
  right: calc(var(--px) * 2);
  bottom: calc(var(--px) * 16);
  display: flex;
  flex-direction: column;
  justify-content: center;
  align-items: center;
  width: calc(var(--px) * 22);
  touch-action: none;
  user-select: none;
  z-index: var(--z-raised);
}
.terminal-os .contacts-index-btn {
  display: grid;
  place-items: center;
  width: calc(var(--px) * 20);
  flex: 0 1 calc(var(--px) * 16);
  min-height: calc(var(--px) * 13);
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--ink);
  font-weight: 650;
  line-height: 1;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-index-btn[data-has-items="false"] {
  color: var(--glass-secondary);
  font-weight: 400;
}
.terminal-os .contacts-count-footer {
  padding: calc(var(--px) * 20) 0 calc(var(--px) * 8);
  text-align: center;
  color: var(--muted);
}
.terminal-os .contacts-empty-box {
  display: grid;
  justify-items: center;
  gap: calc(var(--px) * 12);
  padding: calc(var(--px) * 40) calc(var(--px) * 16);
  text-align: center;
  color: var(--muted);
}
/* Standalone floating search button at bottom-right matching iOS layout */
.terminal-os .contacts-standalone-search-fab {
  position: absolute;
  right: calc(var(--px) * 28);
  bottom: calc(var(--px) * 16);
  z-index: var(--z-raised);
  display: inline-grid;
  place-items: center;
  width: calc(var(--px) * 48);
  height: calc(var(--px) * 48);
  padding: 0;
  border: var(--rule);
  border-radius: 50%;
  background: var(--lens);
  backdrop-filter: var(--frost);
  color: var(--ink);
  box-shadow: var(--window-shadow);
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-standalone-search-fab > .icon {
  width: calc(var(--px) * 20);
  height: calc(var(--px) * 20);
}
/* Contact Detail, Editor, and Import Preview scroll container */
.terminal-os .contacts-detail-scroll {
  flex: 1 1 auto;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
  padding: calc(var(--px) * 8) calc(var(--px) * 16) calc(var(--px) * 32);
  scroll-padding-bottom: calc(var(--px) * 32);
  display: flex;
  flex-direction: column;
  gap: calc(var(--px) * 14);
}
.terminal-os .contacts-detail-scroll > * {
  width: 100%;
  max-width: calc(var(--px) * 560);
  margin-inline: auto;
}
.terminal-os .contacts-detail-hero {
  flex: none;
  display: grid;
  justify-items: center;
  gap: calc(var(--px) * 8);
  padding: calc(var(--px) * 8) 0 calc(var(--px) * 4);
  text-align: center;
}
.terminal-os .contacts-detail-name {
  margin: 0;
  font-weight: 700;
  word-break: break-word;
}
.terminal-os .contacts-detail-org {
  color: var(--muted);
}
.terminal-os .contacts-detail-actions {
  flex: none;
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: calc(var(--px) * 8);
}
.terminal-os .contacts-action-tile {
  display: grid;
  justify-items: center;
  align-content: center;
  gap: calc(var(--px) * 5);
  min-height: calc(var(--px) * 60);
  padding: calc(var(--px) * 8) calc(var(--px) * 4);
  border: var(--rule);
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--card-glass);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
  color: var(--ink);
  text-decoration: none;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-action-tile:hover:not(:disabled) {
  background: var(--surface-hover);
}
.terminal-os .contacts-action-tile:disabled {
  color: var(--muted);
  opacity: 1;
  cursor: var(--cursor-default);
}
.terminal-os .contacts-action-tile > .icon {
  width: calc(var(--px) * 20);
  height: calc(var(--px) * 20);
}
.terminal-os .contacts-action-tile[data-active="true"] > .icon {
  fill: currentColor;
}
.terminal-os .contacts-card {
  flex: none;
  border: var(--rule);
  border-radius: var(--pane-curve);
  corner-shape: var(--cut, round);
  background: var(--card-glass);
  border-color: var(--edge);
  box-shadow: var(--glass-shine-top);
  overflow: hidden;
}
.terminal-os .contacts-card-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: calc(var(--px) * 12) calc(var(--px) * 14);
  border-bottom: var(--rule);
}
.terminal-os .contacts-card-row:last-child {
  border-bottom: 0;
}
.terminal-os .contacts-card-field {
  display: grid;
  gap: calc(var(--px) * 2);
  min-width: 0;
  flex: 1 1 auto;
}
.terminal-os .contacts-card-label {
  color: var(--muted);
  text-transform: lowercase;
}
.terminal-os .contacts-card-value {
  min-height: calc(44 * var(--px));
  color: var(--ink);
  font-variant-numeric: tabular-nums;
  word-break: break-word;
  text-decoration: none;
  background: transparent;
  border: 0;
  padding: 0;
  text-align: left;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-card-value-plain {
  color: var(--ink);
  white-space: pre-wrap;
  word-break: break-word;
}
.terminal-os .contacts-card-action-btn {
  display: flex;
  align-items: center;
  width: 100%;
  min-height: calc(var(--px) * 46);
  padding: 0 calc(var(--px) * 14);
  border: 0;
  border-bottom: var(--rule);
  background: transparent;
  color: var(--ink);
  text-align: left;
  font-weight: 500;
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-card-action-btn:last-child {
  border-bottom: 0;
}
.terminal-os .contacts-card-action-btn:hover:not(:disabled) {
  background: var(--surface-hover);
}
.terminal-os .contacts-card-action-btn[data-danger="true"] {
  color: var(--glass-danger);
}
.terminal-os .contacts-confirm-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: calc(var(--px) * 10) calc(var(--px) * 14);
  background: color-mix(in srgb, var(--danger) 8%, var(--panel));
}
.terminal-os [data-contact-pair] > .contacts-confirm-row {
  background: transparent;
}
/* Editor form */
.terminal-os .contacts-field-input,
.terminal-os .contacts-field-textarea {
  width: 100%;
  min-width: 0;
  box-sizing: border-box;
  border: 0;
  background: transparent;
  color: var(--ink);
  outline: 0;
  padding: calc(var(--px) * 10) calc(var(--px) * 14);
  min-height: calc(var(--px) * 44);
}
.terminal-os .contacts-field-textarea {
  min-height: calc(var(--px) * 84);
  resize: vertical;
}
.terminal-os .contacts-editor-pair {
  display: grid;
  grid-template-columns: calc(var(--px) * 104) minmax(0, 1fr) auto;
  align-items: center;
  border-bottom: var(--rule);
}
.terminal-os .contacts-editor-pair:last-child {
  border-bottom: 0;
}
.terminal-os .contacts-editor-pair > .nav-row {
  min-width: 0;
  min-height: calc(var(--px) * 44);
  border-right: var(--rule);
  color: var(--ink);
  padding-inline: calc(var(--px) * 10);
}
.terminal-os .contacts-editor-pair > .nav-row .settings-kernel-name { display: none; }
.terminal-os .contacts-editor-pair > .nav-row .nav-row-count { margin-inline: 0 auto; color: inherit; }
.terminal-os .contacts-root :is(input,textarea)::placeholder { color: var(--glass-secondary); opacity: 1; }
.terminal-os .contacts-remove-row-btn {
  display: inline-grid;
  place-items: center;
  width: calc(var(--px) * 40);
  height: calc(var(--px) * 40);
  border: 0;
  background: transparent;
  color: var(--glass-danger);
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-field-input-divider {
  border-bottom: var(--rule);
}
.terminal-os .contacts-toggle-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  min-height: calc(var(--px) * 46);
  padding: 0 calc(var(--px) * 14);
  border-bottom: var(--rule);
  cursor: var(--cursor-pointer);
}
.terminal-os .contacts-toggle-row > input[type="checkbox"] {
  width: calc(var(--px) * 20);
  height: calc(var(--px) * 20);
  accent-color: var(--accent);
  margin: 0;
}
.terminal-os .contacts-toggle-row:last-child {
  border-bottom: 0;
}
/* Import preview */
.terminal-os .contacts-import-summary {
  display: flex;
  flex-wrap: wrap;
  gap: calc(var(--px) * 8);
  padding: calc(var(--px) * 12) calc(var(--px) * 14);
}
.terminal-os .contacts-import-badge {
  display: inline-flex;
  align-items: center;
  padding: calc(var(--px) * 3) calc(var(--px) * 10);
  border-radius: calc(var(--px) * 999);
  background: var(--surface-selected);
  color: var(--ink);
  font-weight: 550;
}
.terminal-os .contacts-import-badge[data-action="create"] {
  background: color-mix(in srgb, var(--accent) 16%, var(--panel));
  color: var(--ink);
}
.terminal-os .contacts-import-badge[data-action="merge"] {
  background: color-mix(in srgb, var(--status-unread) 16%, var(--panel));
  color: var(--ink);
}
@media (max-width: 700px) {
  .terminal-os .contacts-circle-btn,
  .terminal-os .contacts-search-clear,
  .terminal-os .contacts-remove-row-btn {
    width: var(--touch-target);
    height: var(--touch-target);
  }
  .terminal-os .contacts-pill-btn,
  .terminal-os .contacts-search-field,
  .terminal-os .contacts-favorite-chip {
    min-height: var(--touch-target);
  }
  .terminal-os .contacts-search-field {
    min-height: calc(var(--touch-target) + var(--px) * 2);
    padding-right: var(--touch-target);
  }
  .terminal-os .contacts-search-clear {
    right: 0;
  }
  .terminal-os .contacts-row {
    min-height: calc(var(--px) * 60);
    content-visibility: auto;
    contain-intrinsic-size: auto calc(var(--px) * 60);
    contain: layout style;
  }
  .terminal-os .contacts-window {
    box-sizing: border-box;
    padding-bottom: var(--prompt-h);
  }
}
`
