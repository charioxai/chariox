// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const workflowStylesPart003 = `

/* A read-only field (a schedule's summary, an App event trigger's source):
   its value is muted text. */

.workflow-settings-prompt {
  display: grid;
  gap: var(--density-gap);
}

.workflow-settings-prompt .ds-button {
  justify-self: stretch;
}

.workflow-extension-toggle {
  display: grid;
  grid-template-columns: calc(var(--px) * 16) minmax(0, 1fr);
  gap: var(--density-gap);
  align-items: start;
  padding: var(--density-pad-block) 0;
  cursor: var(--cursor-pointer);
}

.workflow-extension-toggle input {
  margin-top: var(--density-pad-block);
}

.workflow-extension-toggle strong,
.workflow-extension-toggle em {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.workflow-extension-toggle strong {
  color: var(--text);
  font: 700 var(--ui-text-small)/1.25 var(--ui-font);
}

.workflow-extension-toggle em {
  color: var(--muted);
  font: var(--ap-kind)/1.25 var(--ui-font);
  font-style: normal;
}

@keyframes workflowInspectorSlideIn {
  from {
    transform: translateX(calc(var(--px) * 14));
    opacity: 0.72;
  }
  to {
    transform: translateX(0);
    opacity: 1;
  }
}

`
