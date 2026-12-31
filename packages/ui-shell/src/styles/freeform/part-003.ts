// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const freeformStylesPart003 = `.freeform-attachment-strip {display: flex;flex-wrap: wrap;gap: var(--density-radius);min-width: 0;}
.freeform-attachment-strip[data-context="sent"] {margin-bottom: var(--tooltip-pad-inline);}
.freeform-attachment-strip[data-context="sent"]:last-child {margin-bottom: 0;}
.freeform-attachment-chip {position: relative;display: grid;grid-template-columns: auto minmax(0, 1fr) auto;align-items: center;max-width: min(calc(var(--px)*250), 100%);min-width: 0;gap: var(--tooltip-pad-inline);border: var(--px) solid color-mix(in srgb, var(--line) 70%, transparent);border-radius: var(--agent-pane-radius);padding: var(--ap-gap-small) var(--density-pad-inline) var(--ap-gap-small) var(--ap-gap-small);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 66%, transparent);}
.freeform-attachment-strip[data-context="pending"] .freeform-attachment-chip:is([data-kind="image"], [data-kind="note"]) {display: block;width: calc(var(--px)*64);height: calc(var(--px)*52);padding: 0;box-sizing: border-box;}
.freeform-attachment-chip[data-kind="image"] {grid-template-columns: calc(var(--px)*52) auto;gap: var(--ap-gap-small);padding: calc(var(--px)*3);}
.freeform-attachment-strip[data-context="pending"] .freeform-attachment-chip:is([data-kind="image"], [data-kind="note"]) .freeform-attachment-thumb {width: 100%;height: 100%;padding: 0;}
.freeform-attachment-chip > .ds-tooltip-host {display: block;width: 100%;height: 100%;}
.freeform-attachment-strip[data-context="sent"] .freeform-attachment-chip {max-width: calc(var(--px)*210);background: color-mix(in srgb, var(--page) 18%, transparent);}
.freeform-attachment-strip[data-context="sent"] .freeform-attachment-chip[data-kind="note"] {max-width: 100%;}
.freeform-attachment-thumb {display: grid;position: relative;min-width: var(--top-h);width: auto;height: calc(var(--px)*30);border: 0;padding: 0 var(--ap-gap-small);overflow: hidden;place-items: center;border-radius: calc(var(--px)*3);color: var(--accent);background: color-mix(in srgb, var(--page) 42%, var(--panel));font-size: var(--ui-text-small);font-weight: 700;}
.freeform-attachment-thumb:not(:disabled) {cursor: var(--cursor-pointer);}
.freeform-attachment-thumb:focus-visible {outline: var(--px) solid var(--accent);outline-offset: calc(var(--px)*2);}
.freeform-attachment-chip[data-kind="image"] .freeform-attachment-thumb {width: calc(var(--px)*52);height: calc(var(--px)*42);padding: 0;}
.freeform-attachment-thumb img {width: 100%;height: 100%;object-fit: cover;}
.freeform-attachment-file {padding: 0;overflow-wrap: normal;white-space: nowrap;}
.freeform-attachment-progress {display: grid;position: absolute;inset: 0;place-items: center;color: var(--text);background: color-mix(in srgb, black 54%, transparent);font-size: var(--ui-text-small);}
.freeform-attachment-meta {display: grid;min-width: 0;gap: var(--px);}
.freeform-attachment-meta span,
.freeform-attachment-meta em {min-width: 0;overflow: hidden;text-overflow: ellipsis;white-space: nowrap;}
.freeform-attachment-meta span {font-size: var(--ui-text-small);}
.freeform-attachment-meta em {color: var(--muted);font-size: var(--ui-text-small);font-style: normal;}
.freeform-attachment-remove {position: absolute;top: var(--density-pad-block);right: var(--density-pad-block);z-index: var(--z-raised);opacity: 0;display: inline-flex;align-items: center;justify-content: center;width: var(--nav-section-height);height: var(--nav-section-height);border: 0;border-radius: calc(var(--px)*3);color: var(--muted);background: var(--panel);font: inherit;cursor: var(--cursor-pointer);}
.freeform-attachment-chip:hover .freeform-attachment-remove,
.freeform-attachment-chip:focus-within .freeform-attachment-remove {opacity: 1;}
@media (hover: none), (pointer: coarse) {.freeform-attachment-remove { opacity: 1; width: calc(var(--px)*24); height: calc(var(--px)*24); }}
.freeform-attachment-remove:focus-visible {outline: calc(var(--px)*2) solid var(--accent);outline-offset: var(--px);}
.freeform-attachment-remove:hover,
.freeform-attachment-remove:focus-visible {color: var(--text);background: color-mix(in srgb, var(--panel) 72%, transparent);}
@keyframes freeform-spin {to {transform: rotate(360deg);}}`
