export const freeformStylesPart001 = `

.freeform-transcript {
  display: flex;
  flex-direction: column;
  gap: 3px;
  min-width: 0;
  min-height: 0;
  margin: 0;
  padding: var(--space-1) 6px;
  color: var(--text);
  background: transparent;
  font-family: var(--font-display);
  font-size: var(--text-sm);
  line-height: 1.45;
  white-space: pre-wrap;
  word-break: break-word;
}

.freeform-message {
  align-self: stretch;
  width: 100%;
  min-width: 0;
  overflow-wrap: anywhere;
  margin: 0;
}

.freeform-message p {
  margin: 0;
  color: inherit;
  line-height: 1.22;
}

.freeform-turn {
  display: flex;
  flex-direction: column;
  gap: 0;
  width: 100%;
  min-width: 0;
}

.freeform-turn + .freeform-turn {
  margin-top: 6px;
}

.freeform-turn-body {
  display: flex;
  flex-direction: column;
  gap: 9px;
  margin: 9px 0;
  min-width: 0;
  max-height: var(--freeform-turn-body-height, none);
  overflow: hidden;
  opacity: 1;
  transform: translateY(0);
  transition:
    max-height var(--motion-med) cubic-bezier(0.22, 1, 0.36, 1),
    margin var(--motion-med) cubic-bezier(0.22, 1, 0.36, 1),
    opacity var(--motion-fast) ease,
    transform var(--motion-med) cubic-bezier(0.22, 1, 0.36, 1);
  will-change: max-height, margin, opacity, transform;
}

[data-terminal-output][data-freeform-history-prepend-pending="true"] .freeform-turn-body {
  transition: none;
}

.freeform-turn-body[hidden] {
  display: none;
}

.freeform-turn-body[data-empty="true"] {
  margin-top: 0;
  margin-bottom: 0;
}

.freeform-turn-body[data-collapsed="true"] {
  max-height: 0;
  margin-top: 0;
  margin-bottom: 0;
  opacity: 0;
  pointer-events: none;
  transform: translateY(-5px);
}

.freeform-turn-meta-row {
  display: flex;
  width: 100%;
  min-width: 0;
  align-items: center;
  gap: 7px;
  padding: 2px 0 var(--space-1);
  color: var(--muted);
  font-size: var(--text-xs);
  line-height: 1.3;
}

.freeform-turn-meta {
  display: inline-flex;
  flex: 0 1 auto;
  min-width: 0;
  align-items: center;
  gap: 7px;
}

.freeform-turn-meta svg {
  width: 12px;
  height: 12px;
}

.freeform-turn-meta-main {
  display: inline-flex;
  position: relative;
  min-width: 0;
  align-items: center;
  gap: 8px;
}

.freeform-turn-meta-tooltip {
  left: 0;
  max-width: min(100%, 460px);
  background: var(--surface-raised);
  color: var(--text);
  box-shadow: 0 8px 18px rgb(0 0 0 / 44%);
  transform: none;
  white-space: normal;
  overflow-wrap: anywhere;
}

.freeform-turn-meta-text {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.freeform-turn-external-marker {
  display: inline-flex;
  flex: 0 0 auto;
  align-items: center;
  gap: 3px;
  color: inherit;
  font-weight: 400;
}

.freeform-turn-external-info {
  display: inline-grid;
  width: 13px;
  height: 13px;
  place-items: center;
  color: var(--muted);
  outline: none;
}

.freeform-turn-external-info svg {
  width: 12px;
  height: 12px;
}

.freeform-turn-chevron-button {
  display: inline-grid;
  width: 22px;
  height: 22px;
  margin-left: auto;
  flex: 0 0 auto;
  place-items: center;
  border: 0;
  padding: 0;
  color: var(--muted);
  background: transparent;
  cursor: pointer;
}

.freeform-turn-chevron-button:disabled {
  cursor: default;
}

.freeform-turn-chevron-button:hover,
.freeform-turn-chevron-button:focus-visible {
  color: var(--text);
}

.freeform-turn-chevron-button:focus-visible {
  outline: 1px solid color-mix(in srgb, var(--line-strong) 84%, transparent);
  outline-offset: 2px;
}

.freeform-turn-chevron {
  display: inline-grid;
  width: 16px;
  height: 16px;
  place-items: center;
  color: var(--text);
}

.freeform-turn-chevron svg {
  transition: transform 120ms ease;
}

.freeform-turn-chevron-button[aria-expanded="true"] .freeform-turn-chevron svg {
  transform: rotate(90deg);
}

.freeform-turn-summary {
  margin: 6px 0 0;
  border-left: 0;
  padding-left: 0;
  color: var(--text);
  line-height: 1.22;
}

.freeform-turn-summary p {
  margin: 0;
  color: var(--text);
  line-height: 1.22;
}

.freeform-turn-summary[hidden] {
  display: none;
}

.freeform-user-prompt {
  display: flow-root;
  flex: 0 0 auto;
  justify-self: stretch;
  align-self: stretch;
  align-content: start;
  box-sizing: border-box;
  width: 100%;
  max-width: none;
  height: auto;
  min-block-size: 0;
  border: unset;
  border-radius: unset;
  padding: unset;
  color: var(--text);
  background: color-mix(in srgb, var(--surface-raised) 86%, var(--brand-white) 8%);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--line-strong) 52%, transparent);
  line-height: 1.22;
  white-space: normal;
}

.freeform-user-prompt p {
  display: block;
  margin: 0;
  min-height: 0;
  color: inherit;
  line-height: 1.22;
  white-space: pre-wrap;
}

.freeform-agent-message-header {
  margin: 0 0 6px;
  color: var(--subtle);
  font-size: 0.78em;
  line-height: 1.2;
}

.freeform-agent-message-header strong {
  color: var(--text);
  font-weight: 600;
}

.freeform-agent-output {
  display: block;
  padding: 0;
  color: var(--text);
  line-height: 1.22;
}

.freeform-agent-output code,
.freeform-user-prompt code {
  border-radius: var(--radius-sm);
  padding: 0 3px;
  color: color-mix(in srgb, var(--accent-neutral) 70%, var(--text));
  background: color-mix(in srgb, var(--surface-raised) 74%, transparent);
  font: inherit;
  overflow-wrap: anywhere;
}

.freeform-code-reference {
  display: inline;
  border-radius: var(--radius-sm);
  margin: 0 1px;
  padding: 0 3px;
  color: color-mix(in srgb, var(--accent-neutral) 70%, var(--text));
  background: color-mix(in srgb, var(--surface-raised) 74%, transparent);
  box-decoration-break: clone;
  -webkit-box-decoration-break: clone;
  font: inherit;
  text-decoration: underline;
  text-decoration-color: color-mix(in srgb, var(--accent-neutral) 48%, transparent);
  text-underline-offset: 2px;
  overflow-wrap: anywhere;
  cursor: default;
}
`
