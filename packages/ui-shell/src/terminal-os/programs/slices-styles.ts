// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Styles for the Slices view. Typography follows the two-size rule via prototype-styles.ts (no font-size rules here).
export const slicesStyles = `
.slices-window {
  container-type: inline-size;
  display: flex;
  flex-direction: column;
  gap: var(--density-gap);
  width: 100%;
  min-width: 0;
  min-height: 0;
  box-sizing: border-box;
  color: var(--ink);
}
.slices-toolbar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
}
.slices-summary {
  color: var(--muted);
}
.slices-list {
  display: flex;
  flex-direction: column;
  gap: var(--density-pad-block);
}
.slices-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: var(--density-gap) var(--density-pad-inline);
  border-radius: var(--density-radius);
  border: var(--rule);
  background: var(--paper);
}
.slices-row[data-selected="true"] {
  border-color: var(--accent);
}
.slices-row-main {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: calc(var(--density-pad-block) / 2);
  min-width: 0;
  flex: 1 1 auto;
  border: 0;
  padding: 0;
  background: transparent;
  color: inherit;
  text-align: left;
  cursor: var(--cursor-pointer);
}
.slices-row-head {
  display: flex;
  align-items: center;
  gap: var(--density-gap);
  min-width: 0;
  max-width: 100%;
}
.slices-row-head > .icon,
.slices-status {
  flex-shrink: 0;
}
.slices-name {
  font-weight: 500;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.slices-status {
  display: inline-flex;
  align-items: center;
  gap: var(--density-pad-block);
  padding: 0 var(--density-pad-inline);
  border-radius: calc(var(--px) * 999);
  border: var(--rule);
  color: var(--muted);
  white-space: nowrap;
}
.slices-status[data-status="running"] {
  color: var(--status-idle);
  border-color: var(--status-idle);
}
.slices-status[data-status="unhealthy"] {
  color: var(--danger);
  border-color: var(--danger);
}
.slices-meta {
  color: var(--muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  max-width: 100%;
}
.slices-progress {
  color: var(--muted);
  overflow-wrap: anywhere;
  max-width: 100%;
}
.slices-row-actions {
  display: flex;
  align-items: center;
  gap: var(--density-pad-block);
  flex: 0 0 auto;
  max-width: 100%;
}
.slices-button {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: var(--density-pad-block);
  min-height: var(--density-row-compact);
  padding: 0 var(--density-pad-inline);
  border-radius: var(--density-radius);
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 86%, var(--ink));
  background: transparent;
  color: var(--ink);
  font: inherit;
  cursor: var(--cursor-pointer);
  white-space: nowrap;
}
.slices-button:hover:not(:disabled) {
  background: var(--surface-hover);
}
.slices-button:disabled {
  opacity: 0.55;
  cursor: var(--cursor-default);
}
.terminal-os .slices-button-danger {
  color: var(--danger);
  border-color: color-mix(in srgb, var(--danger) 38%, var(--line));
}
.slices-detail {
  display: flex;
  flex-direction: column;
  gap: var(--density-gap);
  padding: var(--density-gap) var(--density-pad-inline);
  border-radius: var(--density-radius);
  border: var(--rule);
  background: var(--paper);
}
.slices-detail-head {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
}
.slices-detail-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(calc(var(--px) * 170), 1fr));
  gap: var(--density-gap);
  margin: 0;
}
.slices-detail-item {
  display: flex;
  flex-direction: column;
  gap: calc(var(--density-pad-block) / 2);
  min-width: 0;
}
.slices-detail-label {
  color: var(--muted);
}
.slices-detail-value {
  margin: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.slices-detail-error-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
}
.slices-detail-error {
  color: var(--danger);
  margin: 0;
  max-width: 100%;
  overflow-wrap: anywhere;
}
.slices-auth-list {
  display: flex;
  flex-wrap: wrap;
  gap: var(--density-pad-block);
}
.slices-auth-pill {
  padding: 0 var(--density-pad-inline);
  border-radius: calc(var(--px) * 999);
  border: var(--rule);
  color: var(--muted);
}
.slices-logs {
  margin: 0;
  padding: var(--density-gap);
  border-radius: var(--density-radius);
  border: var(--rule);
  background: var(--panel);
  max-height: calc(var(--px) * 220);
  overflow: auto;
  white-space: pre-wrap;
  word-break: break-word;
  font-family: var(--font-mono);
}
@container (max-width: 600px) {
  .slices-row {
    flex-wrap: wrap;
    align-items: flex-start;
  }
  .slices-row-main {
    flex: 1 1 100%;
  }
  .slices-row-actions {
    flex-wrap: wrap;
  }
}
@media (max-width: 700px) {
  .slices-row {
    flex-wrap: wrap;
    align-items: flex-start;
  }
  .slices-row-main {
    flex: 1 1 100%;
  }
  .slices-row-actions {
    flex-wrap: wrap;
  }
  .slices-button,
  .slices-row-main {
    min-height: var(--touch-target);
  }
}
`
