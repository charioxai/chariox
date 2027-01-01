// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Scoped styles for the Store window and App uninstall context menu (100% registry tokens).
const STORE_CSS = `
.store-window {
  display: grid;
  grid-template-rows: auto minmax(0, 1fr);
  height: 100%;
  min-height: 0;
  background: var(--paper);
  color: var(--ink);
  font-family: var(--ui-font);
}
.store-header {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 2);
  border-bottom: var(--rule);
  background: var(--panel);
}
.store-header-left {
  display: flex;
  align-items: center;
  gap: var(--density-gap);
  min-width: 0;
}
.store-title {
  margin: 0;
  font-weight: 600;
}
.store-controls {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--density-gap);
}
.store-search {
  display: inline-flex;
  align-items: center;
  gap: var(--density-pad-block);
  padding: var(--density-pad-block) var(--density-pad-inline);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--paper);
  min-width: calc(var(--px) * 190);
}
.store-search .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
  color: var(--muted);
  flex: none;
}
.terminal-os .store-search:focus-within {
  border-color: var(--accent);
  outline: var(--line-2) solid var(--accent);
  outline-offset: calc(var(--px) * -1);
}
.terminal-os .store-search:focus-within > .icon {
  color: var(--ink);
}
.store-search input {
  border: 0;
  background: transparent;
  color: var(--ink);
  font: inherit;
  width: 100%;
  outline: none;
}
.terminal-os .store-search input:focus-visible {
  outline: none;
}
.terminal-os .store-search input::-webkit-search-cancel-button {
  appearance: none;
}
.terminal-os .store-search-clear {
  display: inline-grid;
  place-items: center;
  width: calc(var(--px) * 20);
  height: calc(var(--px) * 20);
  padding: 0;
  border: 0;
  border-radius: 50%;
  background: transparent;
  color: var(--muted);
  cursor: var(--cursor-pointer);
  flex: none;
}
.terminal-os .store-search-clear:hover {
  color: var(--ink);
  background: var(--surface-hover);
}
.terminal-os .store-search-clear .icon {
  width: calc(var(--px) * 12);
  height: calc(var(--px) * 12);
  color: inherit;
}
.store-window[data-compact="true"] .store-header {
  flex-wrap: nowrap;
  padding: var(--density-gap) calc(var(--density-gap) * 1.5);
}
.store-window[data-compact="true"] .store-header :is([data-store-back], [data-store-machine-picker]) {
  touch-action: none;
}
.store-window[data-compact="true"] .store-controls {
  flex-wrap: nowrap;
  width: 100%;
  min-width: 0;
  justify-content: space-between;
}
.store-window[data-compact="true"] .store-header[data-has-left="true"] .store-controls {
  width: auto;
  justify-content: flex-end;
}
.store-window[data-compact="true"] .store-search {
  flex: 1 1 0;
  min-width: 0;
  min-height: var(--touch-target);
  padding-block: 0;
  padding-right: 0;
  box-sizing: border-box;
}
.terminal-os .store-window[data-compact="true"] .store-search-clear {
  width: var(--touch-target);
  height: var(--touch-target);
}
.terminal-os .store-window[data-compact="true"] .store-search-clear .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.store-window[data-compact="true"] .store-search input {
  min-height: var(--touch-target);
}
.store-window[data-compact="true"] .store-search input {
  min-width: 0;
}
.store-window[data-compact="true"] :is(.store-filter-chip, .store-machine-trigger) {
  min-height: var(--touch-target);
}
.store-window[data-compact="true"] .store-machine-trigger {
  flex: 0 1 auto;
  min-width: 0;
  max-width: calc(var(--px) * 144);
  min-height: var(--touch-target);
  height: var(--touch-target);
  box-sizing: border-box;
}
.store-window[data-compact="true"] .store-machine-trigger > .kernel-status-dot {
  margin-inline: 0;
}
.store-window[data-compact="true"] .store-machine-trigger > span:not(.kernel-status-dot) {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.store-window[data-compact="true"] :is(.store-filter-chip, .store-status-pill, [data-store-back], [data-store-action]) {
  min-height: var(--touch-target);
  min-width: var(--touch-target);
  box-sizing: border-box;
}
.store-machine-trigger {
  display: inline-flex;
  align-items: center;
  gap: var(--density-pad-block);
  padding: var(--density-pad-block) var(--density-pad-inline);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--paper);
  color: var(--ink);
  font: inherit;
  cursor: var(--cursor-pointer);
  white-space: nowrap;
}
.store-machine-trigger:hover,
.store-machine-trigger[aria-expanded="true"] {
  background: var(--surface-hover);
}
.store-machine-chevron {
  width: calc(var(--px) * 12);
  height: calc(var(--px) * 12);
  color: var(--muted);
  transform: rotate(90deg);
}
.store-body {
  overflow-y: auto;
  padding: calc(var(--density-gap) * 2) calc(var(--density-gap) * 2) calc(var(--density-gap) * 3.5);
  min-height: 0;
}
.store-window[data-compact="true"] .store-body {
  padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 1.5) calc(var(--prompt-h) + var(--density-gap) * 3);
}
.store-filters {
  display: flex;
  align-items: center;
  gap: var(--density-gap);
  margin-bottom: calc(var(--density-gap) * 1.5);
}
.store-filter-chip {
  border: var(--rule);
  border-radius: calc(var(--px) * 999);
  padding: var(--density-pad-block) calc(var(--density-pad-inline) * 1.5);
  background: transparent;
  color: var(--muted);
  font: inherit;
  font-weight: 500;
  cursor: var(--cursor-pointer);
}
.store-filter-chip[aria-pressed="true"] {
  background: var(--surface-selected);
  border-color: var(--accent);
  color: var(--ink);
}
.feed-subscribe {
  display: grid;
  gap: calc(var(--density-gap) * 2);
}
.feed-subscribe > small {
  min-height: 2.8em;
  line-height: 1.4;
  color: var(--muted);
}
.feed-subscribe .feed-actions {
  display: flex;
  gap: var(--density-gap);
  justify-content: flex-end;
}
.store-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(calc(var(--px) * 260), 1fr));
  gap: calc(var(--density-gap) * 1.5);
}
.store-window[data-compact="true"] .store-grid {
  grid-template-columns: minmax(0, 1fr);
}
.store-window[data-compact="true"] .store-card {
  contain: layout style;
}
/* Defer layout only for cards below the initial phone fold so visible cards never jump from the stand-in intrinsic height on frame 1. */
.store-window[data-compact="true"] .store-card:nth-child(n + 9) {
  content-visibility: auto;
  contain-intrinsic-size: auto calc(var(--px) * 76);
}
.store-card {
  display: grid;
  grid-template-columns: calc(var(--px) * 48) minmax(0, 1fr) auto;
  align-items: center;
  gap: calc(var(--density-gap) * 1.5);
  padding: calc(var(--density-gap) * 1.5);
  border: var(--rule);
  border-radius: calc(var(--density-radius) + var(--density-pad-block));
  background: var(--panel);
  cursor: var(--cursor-pointer);
  text-align: left;
  transition: border-color calc(var(--ms) * 120) ease, background calc(var(--ms) * 120) ease;
}
.store-card:hover {
  border-color: var(--accent);
  background: var(--surface-hover);
}
.store-card-icon {
  width: calc(var(--px) * 48);
  height: calc(var(--px) * 48);
  border-radius: var(--density-radius);
  overflow: hidden;
  display: grid;
  place-items: center;
  background: var(--surface-selected);
  color: var(--ink);
  flex: none;
}
.store-card-icon img {
  width: 100%;
  height: 100%;
  object-fit: cover;
  display: block;
}
.store-card-icon .app-icon-monochrome {
  width: 68%;
  height: 68%;
  display: block;
}
.store-card-monogram {
  font-weight: 700;
  color: var(--action-label);
  width: 100%;
  height: 100%;
  display: grid;
  place-items: center;
  background: var(--accent);
}
.store-card-meta {
  min-width: 0;
  display: grid;
  gap: calc(var(--px) * 3);
}
.store-card-title-row {
  display: flex;
  align-items: center;
  gap: var(--density-pad-block);
  min-width: 0;
}
.store-card-name {
  font-weight: 600;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}
.store-body > .view-tabs {
  padding: 0;
  margin-bottom: calc(var(--density-gap) * 1.5);
}
.store-feed-summary {
  color: var(--muted);
  min-height: 3lh;
  overflow-wrap: anywhere;
}
.store-card-summary {
  color: var(--muted);
  display: -webkit-box;
  -webkit-line-clamp: 2;
  -webkit-box-orient: vertical;
  overflow: hidden;
}
.store-card-sub {
  display: block;
  color: var(--muted);
}
.store-verified-check {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: calc(var(--px) * 14);
  height: calc(var(--px) * 14);
  border-radius: calc(var(--px) * 999);
  background: var(--surface-selected);
  color: var(--accent);
  flex: none;
}
.store-verified-check .icon {
  width: calc(var(--px) * 10);
  height: calc(var(--px) * 10);
}
.store-verified-badge {
  display: inline-flex;
  align-items: center;
  gap: calc(var(--px) * 3);
  color: var(--accent);
  font-weight: 500;
}
.store-status-pill {
  border-radius: calc(var(--px) * 999);
  padding: var(--density-pad-block) calc(var(--density-pad-inline) * 1.5);
  font-weight: 600;
  white-space: nowrap;
}
.store-detail {
  max-width: calc(var(--px) * 680);
  display: grid;
  gap: calc(var(--density-gap) * 2);
}
.store-detail-top {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: calc(var(--density-gap) * 1.5);
}
.store-detail-hero {
  display: flex;
  align-items: center;
  gap: calc(var(--density-gap) * 1.5);
  min-width: 0;
}
.store-detail-icon {
  width: calc(var(--px) * 64);
  height: calc(var(--px) * 64);
  border-radius: calc(var(--density-radius) + var(--density-pad-block));
  overflow: hidden;
  display: grid;
  place-items: center;
  color: var(--ink);
  flex: none;
}
.store-detail-icon img {
  width: 100%;
  height: 100%;
  display: block;
}
.store-detail-icon .app-icon-monochrome {
  width: 70%;
  height: 70%;
  display: block;
}
.store-detail-heading {
  display: grid;
  gap: var(--density-pad-block);
  min-width: 0;
}
.store-detail-heading h2 {
  margin: 0;
  font-weight: 650;
}
.store-detail-publisher {
  color: var(--muted);
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: calc(var(--px) * 2) var(--density-pad-block);
}
.store-detail-publisher > span {
  white-space: nowrap;
}
.store-detail-publisher > span:first-child {
  white-space: normal;
}
.store-detail-section {
  display: grid;
  gap: var(--density-gap);
  padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 2);
  border: var(--rule);
  border-radius: calc(var(--density-radius) + var(--density-pad-block));
  background: var(--panel);
}
.store-detail-section h3 {
  margin: 0;
  font-weight: 600;
  color: var(--muted);
  text-transform: uppercase;
}
.store-detail-section p {
  margin: 0;
  line-height: 1.5;
}
.store-access-list {
  margin: 0;
  padding-left: calc(var(--density-gap) * 2.25);
  display: grid;
  gap: var(--density-pad-block);
  line-height: 1.45;
}
.store-empty {
  padding: calc(var(--density-gap) * 4) calc(var(--density-gap) * 2);
  text-align: center;
  color: var(--muted);
  display: grid;
  gap: var(--density-gap);
  justify-items: center;
}
/* The button, the ring and Open take turns in one place of one size: as wide as its widest label, as high as the ring. */
.store-action {
  display: grid;
  align-items: center;
  justify-items: end;
  min-width: 0;
  min-height: calc(var(--px) * 36);
}
.store-action > *,
.store-action::before {
  grid-area: 1 / 1;
}
.store-action::before {
  content: attr(data-widest);
  height: 0;
  max-width: 100%;
  overflow: hidden;
  visibility: hidden;
  padding-inline: calc(var(--px) * 14);
  font-weight: 500;
  white-space: nowrap;
}
.store-window[data-compact="true"] .store-action {
  min-height: var(--touch-target);
}
/* On a phone the App's action has its own row, whatever it holds. */
.store-window[data-compact="true"] .store-detail-top > .store-action {
  flex: 1 0 100%;
  justify-items: start;
}
.store-detail-actions {
  display: inline-flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--density-gap);
}
.store-install-progress {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: calc(var(--px) * 36);
  height: calc(var(--px) * 36);
  flex: none;
}
.store-window[data-compact="true"] .store-install-progress {
  width: var(--touch-target);
  height: var(--touch-target);
}
.store-progress-ring {
  width: calc(var(--px) * 28);
  height: calc(var(--px) * 28);
  display: block;
  transform: rotate(-90deg);
}
.store-progress-ring[data-indeterminate="true"] {
  animation: store-progress-spin calc(var(--ms) * 900) linear infinite;
}
.store-progress-track {
  fill: none;
  stroke: var(--surface-selected);
  stroke-width: calc(var(--px) * 3);
}
.store-progress-fill {
  fill: none;
  stroke: var(--accent);
  stroke-width: calc(var(--px) * 3);
  stroke-linecap: round;
}
.store-progress-ring:not([data-indeterminate]) .store-progress-fill {
  transition: stroke-dashoffset calc(var(--ms) * 400) linear;
}
@keyframes store-progress-spin {
  from { transform: rotate(-90deg); }
  to { transform: rotate(270deg); }
}
@media (prefers-reduced-motion: reduce) {
  .store-progress-ring[data-indeterminate="true"] {
    animation: none;
  }
}
.store-card-error {
  display: block;
  grid-column: 1 / -1;
  margin: 0;
  color: var(--danger);
  line-height: 1.4;
}
.store-action-error {
  display: block;
  margin: 0;
  color: var(--danger);
  line-height: 1.4;
}
`

export const storeStyles = STORE_CSS

export function ensureStoreStyles(): void {
  if (typeof document === "undefined") return
  if (document.getElementById("chariox-store-styles")) return
  const style = document.createElement("style")
  style.id = "chariox-store-styles"
  style.textContent = STORE_CSS
  document.head.append(style)
}
