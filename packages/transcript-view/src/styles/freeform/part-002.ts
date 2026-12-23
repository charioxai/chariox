export const freeformStylesPart002 = `

.freeform-code-reference:focus-visible {
  outline: 1px solid color-mix(in srgb, var(--accent-neutral) 58%, transparent);
  outline-offset: 2px;
}

.freeform-agent-output strong,
.freeform-user-prompt strong {
  color: var(--text);
  font-weight: 700;
}

.freeform-reasoning-output {
  color: var(--muted);
}

.freeform-status-output {
  color: var(--subtle);
}

.freeform-error-output {
  color: var(--color-danger);
}

.freeform-collapsible-output {
  white-space: normal;
}

.freeform-blob-header {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) 16px;
  width: 100%;
  min-width: 0;
  align-items: baseline;
  gap: 7px;
  border: 0;
  padding: 0;
  color: inherit;
  background: transparent;
  font: inherit;
  line-height: 1.22;
  text-align: left;
  cursor: pointer;
}

div.freeform-blob-header {
  cursor: default;
}

.freeform-blob-header:hover .freeform-blob-title,
.freeform-blob-header:focus-visible .freeform-blob-title {
  color: var(--text);
}

.freeform-blob-header:focus-visible {
  outline: 1px solid color-mix(in srgb, var(--line-strong) 84%, transparent);
  outline-offset: 2px;
}

.freeform-blob-title {
  min-width: 0;
  overflow: hidden;
  color: var(--text);
  font-weight: 700;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.freeform-blob-header[data-tool-icon] {
  grid-template-columns: 14px auto minmax(0, 1fr) 16px;
}

.freeform-blob-icon {
  display: inline-grid;
  width: 14px;
  height: 14px;
  align-self: center;
  place-items: center;
  color: var(--subtle);
}

.freeform-blob-icon svg {
  width: 14px;
  height: 14px;
}

.freeform-tool-chip .freeform-blob-icon {
  margin-right: 6px;
  vertical-align: -2px;
}

/* A running call or live thought: a bright band moves across the title. */
.freeform-blob-title[data-running="true"] {
  background: linear-gradient(90deg, var(--subtle) 0%, var(--subtle) 35%, var(--text) 50%, var(--subtle) 65%, var(--subtle) 100%);
  background-size: 250% 100%;
  -webkit-background-clip: text;
  background-clip: text;
  color: transparent;
  animation: freeform-title-shimmer 1.8s linear infinite;
}

@keyframes freeform-title-shimmer {
  from {
    background-position: 100% 0;
  }
  to {
    background-position: -150% 0;
  }
}

@media (prefers-reduced-motion: reduce) {
  .freeform-blob-title[data-running="true"] {
    animation: none;
    background: none;
    color: var(--subtle);
  }
}

.freeform-blob-action {
  min-width: 0;
  overflow: hidden;
  color: var(--subtle);
  text-overflow: ellipsis;
  white-space: nowrap;
}

.freeform-blob-chevron {
  display: inline-grid;
  width: 16px;
  height: 16px;
  place-items: center;
  color: var(--text);
}

.freeform-blob-chevron svg {
  width: 12px;
  height: 12px;
  transition: transform 120ms ease;
}

.freeform-blob-header[aria-expanded="true"] .freeform-blob-chevron svg {
  transform: rotate(90deg);
}

.freeform-blob-body {
  margin-top: 9px;
}

.freeform-blob-body[hidden] {
  display: none;
}

.freeform-agent-output header {
  display: none;
  min-width: 0;
  align-items: center;
  gap: 7px;
  overflow: hidden;
  color: var(--subtle);
  font-size: var(--text-2xs);
  line-height: 1.2;
  white-space: nowrap;
}

.freeform-tool-output {
  width: 100%;
  border-left: 0;
  padding: 0;
  white-space: normal;
}

.freeform-tool-output header {
  display: flex;
  margin-bottom: 0;
}

.freeform-agent-output header span {
  overflow: hidden;
  text-overflow: ellipsis;
}

.freeform-tool-chip {
  flex: 0 0 auto;
  border: 0;
  border-radius: 0;
  padding: 0;
  color: var(--text);
  background: transparent;
  font-weight: 700;
  text-transform: none;
}

.freeform-tool-status {
  color: var(--muted);
  text-transform: uppercase;
}

.freeform-tool-body {
  display: block;
}

.freeform-tool-body > * {
  margin: 0;
}

.freeform-tool-body > * + * {
  margin-top: 0;
}

.freeform-tool-body p {
  margin: 0;
  white-space: pre-wrap;
}

.freeform-tool-code,
.freeform-terminal-code {
  align-self: flex-start;
  width: max-content;
  max-width: 100%;
  min-width: 0;
  margin: 0;
}

.freeform-tool-code figcaption,
.freeform-terminal-code figcaption {
  margin: 0;
  color: var(--subtle);
  font-size: var(--text-2xs);
  line-height: 1.22;
}

.freeform-tool-code pre,
.freeform-terminal-code pre {
  margin: 0;
  overflow-x: auto;
  overflow-y: hidden;
  border: unset;
  border-radius: unset;
  padding: unset;
  color: var(--text);
  background: unset;
  font: inherit;
  line-height: 1.22;
  scrollbar-width: none;
  white-space: pre;
}

.freeform-terminal-code {
  width: max-content;
  max-width: 100%;
  position: relative;
  border: unset;
  border-radius: unset;
  background: color-mix(in srgb, var(--brand-black) 88%, var(--surface) 12%);
  overflow: hidden;
}

.freeform-terminal-code figcaption {
  padding: 2px 4px 0;
  color: color-mix(in srgb, var(--accent-neutral) 64%, var(--text));
  background: transparent;
  text-align: right;
  text-transform: lowercase;
}
`
