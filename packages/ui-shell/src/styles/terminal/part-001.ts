// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const terminalStylesPart001 = `.session-tree-chevron {width: calc(var(--px)*14);height: calc(var(--px)*20);display: inline-grid;place-items: center;border: 0;border-radius: var(--tooltip-radius);color: var(--muted);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1;cursor: var(--cursor-pointer);}
.session-summary-label {display: inline-flex;min-width: 0;align-items: center;gap: calc(var(--px)*3);}
.session-summary-label > span:last-child {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.session-id-alias {display: inline-flex;max-width: 100%;min-width: 0;align-items: baseline;gap: calc(var(--px)*3);}
.session-id-text,
.session-alias-edit {flex: 0 1 auto;min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.session-alias-parens {flex: 0 0 auto;}
.session-alias-edit {color: var(--text);cursor: var(--cursor-pointer);}
.session-alias-edit:hover,
.session-alias-edit:focus-visible {color: var(--accent);outline: none;}
.session-alias-placeholder,
.session-alias-parens {color: var(--muted);}
.session-id-text + .session-alias-placeholder {margin-left: 1ch;}
.session-alias-input {min-width: calc(var(--px)*36);max-width: calc(var(--px)*120);border: 0;border-bottom: var(--px) solid color-mix(in srgb, var(--accent) 54%, var(--line));padding: 0;color: var(--text);background: transparent;font: inherit;outline: none;}
.session-create-alias-editor,
.session-create-alias-value {display: inline-flex;min-width: 0;}
.session-working-meter {position: relative;isolation: isolate;flex: 0 0 calc(var(--px)*18);min-width: calc(var(--px)*18);overflow: hidden;width: calc(var(--px)*18);height: calc(var(--px)*14);display: inline-flex;align-items: center;justify-content: center;margin: 0 var(--density-pad-block);border: var(--px) solid color-mix(in srgb, var(--accent) 62%, var(--line));border-radius: var(--tooltip-radius);color: var(--accent);background: color-mix(in srgb, var(--accent) 6%, transparent);box-shadow: var(--window-shadow);font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1;vertical-align: calc(var(--px)*-2);}
.session-working-meter.idle,
.session-working-meter[data-activity-badge="none"] {opacity: 0;}
.session-working-meter::before {content: "";position: absolute;top: calc(var(--px)*-1);bottom: calc(var(--px)*-1);left: 0;width: 56%;background: linear-gradient(90deg, transparent 0%, color-mix(in srgb, var(--accent) 24%, transparent) 50%, transparent 100%);pointer-events: none;transform: translateX(-175%);animation: freeformWorkingSweep var(--ap-shimmer-duration) linear infinite;}
.session-working-meter.idle::before,
.session-working-meter[data-activity-badge="none"]::before,
.session-working-meter[data-activity-badge="done"]::before,
.session-working-meter[data-activity-badge="queued"]::before,
.session-working-meter[data-activity-badge="mixedQueuedDone"]::before,
.session-working-meter[data-activity-badge="mixedWorkingDone"]::before {animation: none;opacity: 0;}
.session-working-meter span {position: relative;z-index: var(--z-raised);min-width: 0;}
.session-working-meter[data-activity-badge="done"] {border-color: color-mix(in srgb, var(--status-unread) 58%, var(--line));color: var(--status-unread);background: color-mix(in srgb, var(--status-unread) 8%, transparent);box-shadow: var(--window-shadow);}
.session-working-meter[data-activity-badge="queued"] {border-color: color-mix(in srgb, var(--warning) 64%, var(--line));color: var(--warning);background: color-mix(in srgb, var(--warning) 8%, transparent);box-shadow: var(--window-shadow);}
.session-working-meter[data-activity-badge="mixedWorkingDone"] {border-color: color-mix(in srgb, var(--text) 24%, var(--line));background:
linear-gradient(135deg,
color-mix(in srgb, var(--accent) 14%, transparent) 0 49%,
color-mix(in srgb, var(--status-unread) 14%, transparent) 51% 100%);box-shadow: var(--window-shadow);}
.session-working-meter[data-activity-badge="mixedQueuedDone"] {border-color: color-mix(in srgb, var(--text) 24%, var(--line));background:
linear-gradient(135deg,
color-mix(in srgb, var(--warning) 14%, transparent) 0 49%,
color-mix(in srgb, var(--status-unread) 14%, transparent) 51% 100%);box-shadow: var(--window-shadow);}
.session-working-meter[data-activity-badge="mixedQueuedDone"] span,
.session-working-meter[data-activity-badge="mixedWorkingDone"] span {position: absolute;inset: 0;}
.session-working-meter[data-activity-badge="mixedQueuedDone"] span::before,
.session-working-meter[data-activity-badge="mixedQueuedDone"] span::after,
.session-working-meter[data-activity-badge="mixedWorkingDone"] span::before,
.session-working-meter[data-activity-badge="mixedWorkingDone"] span::after {position: absolute;inset: 0;display: grid;place-items: center;font: inherit;}
.session-working-meter[data-activity-badge="mixedQueuedDone"] span::before {content: "Q";clip-path: polygon(0 0, 100% 0, 0 100%);color: var(--warning);}
.session-working-meter[data-activity-badge="mixedWorkingDone"] span::before {content: "W";clip-path: polygon(0 0, 100% 0, 0 100%);color: var(--accent);}
.session-working-meter[data-activity-badge="mixedQueuedDone"] span::after,
.session-working-meter[data-activity-badge="mixedWorkingDone"] span::after {content: "D";clip-path: polygon(100% 0, 100% 100%, 0 100%);color: var(--status-unread);}
.session-detail-tree {grid-column: 2 / -1;display: grid;gap: calc(var(--px)*3);padding: var(--px) 0 var(--density-pad-inline);}
.session-detail-section {display: grid;gap: var(--px);}
.session-detail-section-title {padding: var(--density-pad-block) 0 var(--px) calc(var(--px)*14);color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.session-detail-section-title.empty {color: var(--muted);}
.session-detail-item {display: grid;min-width: 0;}
.session-detail-row {display: inline-grid;min-width: 0;grid-template-columns: var(--ap-gap) calc(var(--ui-text-small) * 2) minmax(0, 1fr);gap: var(--density-pad-block);align-items: center;border: 0;border-radius: var(--tooltip-radius);padding: var(--density-pad-block) 0 var(--density-pad-block) var(--ap-kind);color: var(--text);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);text-align: left;cursor: var(--cursor-pointer);}
.session-detail-workflow-row {cursor: var(--cursor-default);}
.session-detail-chevron-button {display: inline-flex;width: calc(var(--px)*14);height: calc(var(--px)*18);align-items: center;justify-content: center;border: 0;padding: 0;color: var(--muted);background: transparent;font: inherit;cursor: var(--cursor-pointer);}
.session-detail-chevron-button:hover {color: var(--accent);}
.session-detail-row:hover,
.session-detail-row:focus-visible {color: var(--accent);background: color-mix(in srgb, var(--panel) 42%, transparent);outline: none;}
.session-detail-label {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.session-detail-agent-main {display: flex;min-width: 0;align-items: center;gap: var(--density-pad-inline);}
.session-detail-agent-main .session-id-alias {flex: 1 1 auto;}
.session-detail-agent-badges {display: inline-flex;min-width: 0;flex: 0 0 auto;align-items: center;gap: calc(var(--px)*3);}
.session-detail-agent-badges em {display: inline-block;max-width: calc(var(--px)*82);overflow: hidden;border: var(--px) solid color-mix(in srgb, var(--line) 74%, transparent);border-radius: calc(var(--px)*594);padding: 0 var(--density-pad-inline);color: var(--muted);font-size: var(--ui-text-small);font-style: normal;line-height: calc(var(--px)*14);text-overflow: ellipsis;white-space: nowrap;}
.session-detail-agent-badges em[data-tone="warn"] {border-color: color-mix(in srgb, var(--accent) 56%, transparent);color: var(--accent);}
.session-detail-config {display: grid;grid-template-columns: max-content minmax(0, 1fr);gap: var(--px);column-gap: var(--density-gap);padding: var(--px) 0 var(--ap-gap-small) calc(var(--density-row-compact) + var(--nav-section-height));color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.session-detail-config div {display: contents;min-width: 0;}
.session-detail-config-detail {display: contents;}
.session-detail-config-button {grid-column: 1 / -1;display: grid;min-width: 0;grid-template-columns: max-content minmax(0, 1fr);column-gap: var(--density-gap);border: 0;border-radius: var(--tooltip-radius);padding: 0;color: inherit;background: transparent;font: inherit;text-align: left;cursor: var(--cursor-pointer);}`
