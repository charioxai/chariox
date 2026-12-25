export const freeformStylesPart003 = `

.freeform-terminal-code pre {
  border: 0;
  border-radius: 0;
  padding: 2px 4px;
  background: transparent;
  scrollbar-width: thin;
}

.freeform-tool-code code,
.freeform-terminal-code code {
  border-radius: 0;
  padding: 0;
  color: inherit;
  background: transparent;
}

.freeform-tool-code pre::-webkit-scrollbar {
  display: none;
  width: 0;
  height: 0;
}

.freeform-terminal-code pre::-webkit-scrollbar {
  height: 6px;
}

.freeform-terminal-code pre::-webkit-scrollbar-thumb {
  border-radius: 999px;
  background: color-mix(in srgb, var(--subtle) 46%, transparent);
}

.freeform-tool-patch {
  display: block;
}

.freeform-tool-table {
  width: 100%;
  margin: 0;
  border-collapse: collapse;
  color: var(--text);
}

.freeform-tool-table th,
.freeform-tool-table td {
  border-bottom: 1px solid color-mix(in srgb, var(--line) 52%, transparent);
  padding: 2px var(--space-1);
  text-align: left;
}

/* MP-08 / MP-09 / MP-10 / MP-11 A12: the goal row keeps its state readable. */
[data-freeform-root-workflow-task][data-goal-revision] {
  grid-template-columns: minmax(0, 1fr);
}
[data-goal-revision] [data-goal-status] {
  grid-column: 1 / -1;
  white-space: pre-line;
  overflow-wrap: anywhere;
  color: var(--muted);
}
[data-goal-revision] [data-goal-status] [data-react-text-region] {
  white-space: inherit;
  color: inherit;
}
[data-goal-interval] { width: 6ch; }

.freeform-turn-actions {
  display: none;
  flex: 0 0 auto;
  align-items: center;
  gap: 4px;
  min-width: 0;
  white-space: nowrap;
}

.freeform-turn-actions[hidden] {
  display: none;
}

.freeform-turn-action {
  display: inline-flex;
  min-height: 22px;
  align-items: center;
  justify-content: center;
  gap: 4px;
  border: 1px solid color-mix(in srgb, var(--line) 78%, transparent);
  border-radius: 6px;
  background: color-mix(in srgb, var(--surface) 82%, transparent);
  color: inherit;
  font-size: var(--text-2xs);
  line-height: 1;
  cursor: pointer;
}

.freeform-turn-undo {
  padding: 0 7px;
}

.freeform-turn-fork {
  padding: 0 7px;
}

.freeform-turn-action svg {
  width: 14px;
  height: 14px;
}

.freeform-turn-action:disabled {
  cursor: default;
  opacity: 0.45;
}

[data-freeform-inline-value][data-tone="danger"] {
  color: var(--color-danger);
}

[data-freeform-inline-value][data-tone="warning"] {
  color: var(--color-warning);
}

.freeform-attachment-strip {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
  min-width: 0;
}

.freeform-attachment-strip[data-context="sent"] {
  margin-bottom: 7px;
}

.freeform-attachment-chip {
  display: grid;
  grid-template-columns: 34px minmax(0, 1fr) auto;
  align-items: center;
  max-width: min(250px, 100%);
  min-width: 0;
  gap: 7px;
  border: 1px solid color-mix(in srgb, var(--line-strong) 70%, transparent);
  border-radius: var(--radius-md);
  padding: var(--space-1) 5px var(--space-1) var(--space-1);
  color: var(--text);
  background: color-mix(in srgb, var(--surface-raised) 66%, transparent);
}

.freeform-attachment-chip[data-kind="image"] {
  grid-template-columns: 52px auto;
  gap: 4px;
  padding: 3px;
}

.freeform-attachment-strip[data-context="sent"] .freeform-attachment-chip {
  max-width: 210px;
  background: color-mix(in srgb, var(--brand-black) 18%, transparent);
}

.freeform-attachment-thumb {
  display: grid;
  position: relative;
  width: 34px;
  height: 30px;
  border: 0;
  padding: 0;
  overflow: hidden;
  place-items: center;
  border-radius: var(--radius-xs);
  color: var(--accent-neutral);
  background: color-mix(in srgb, var(--brand-black) 42%, var(--surface));
  font-size: var(--text-2xs);
  font-weight: 700;
}

.freeform-attachment-thumb:not(:disabled) {
  cursor: pointer;
}

.freeform-attachment-thumb:focus-visible {
  outline: 1px solid var(--accent-neutral);
  outline-offset: 2px;
}

.freeform-attachment-chip[data-kind="image"] .freeform-attachment-thumb {
  width: 52px;
  height: 42px;
}

.freeform-attachment-thumb img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.freeform-attachment-file {
  padding: 0 3px;
}

.freeform-attachment-progress {
  display: grid;
  position: absolute;
  inset: 0;
  place-items: center;
  color: var(--text);
  background: rgb(0 0 0 / 54%);
  font-size: var(--text-2xs);
}

.freeform-attachment-meta {
  display: grid;
  min-width: 0;
  gap: 1px;
}

.freeform-attachment-meta span,
.freeform-attachment-meta em {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.freeform-attachment-meta span {
  font-size: var(--text-xs);
}

.freeform-attachment-meta em {
  color: var(--subtle);
  font-size: var(--text-2xs);
  font-style: normal;
}

.freeform-attachment-remove {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 20px;
  height: 20px;
  border: 0;
  border-radius: var(--radius-xs);
  color: var(--muted);
  background: transparent;
  font: inherit;
  cursor: pointer;
}

.freeform-attachment-chip[data-kind="image"] .freeform-attachment-remove {
  align-self: start;
}

.freeform-attachment-remove:hover,
.freeform-attachment-remove:focus-visible {
  color: var(--text);
  background: color-mix(in srgb, var(--surface) 72%, transparent);
  outline: none;
}
`
