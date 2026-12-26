// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const freeformStylesPart001 = `.freeform-agent-pane,
.freeform-agent-pending-pane {display: grid;grid-template-rows: minmax(0, 1fr) auto auto auto;container-type: inline-size;height: 100%;min-width: 0;min-height: 0;overflow: clip;background:
linear-gradient(180deg, color-mix(in srgb, var(--panel) 92%, transparent), color-mix(in srgb, var(--page) 62%, var(--panel))),
var(--panel);}
.freeform-agent-pane.focused {outline: var(--px) solid color-mix(in srgb, var(--accent) 72%, transparent);outline-offset: calc(var(--px)*-1);}
@keyframes freeform-empty-spinner {to {transform: rotate(360deg);}}
.freeform-live-output {display: flex;position: absolute;inset: var(--density-gap) 0;box-sizing: border-box;flex-direction: column;gap: calc(var(--px)*3);margin: 0;min-height: 0;overflow-x: hidden;overflow-y: auto;overflow-anchor: none;padding: var(--density-radius) calc(var(--px)*14) var(--density-gap);overscroll-behavior: none;color: var(--text);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1.45;white-space: pre-wrap;word-break: break-word;overflow-wrap: anywhere;scrollbar-color: transparent transparent;scrollbar-width: thin;transition: scrollbar-color var(--desk-slide-duration);}
.freeform-live-output::-webkit-scrollbar {width: var(--ap-gap-small);height: var(--ap-gap-small);}
.freeform-live-output::-webkit-scrollbar-track {background: transparent;}
.freeform-live-output::-webkit-scrollbar-thumb {border-radius: calc(var(--px)*594);background: transparent;}
.freeform-live-output::before {content: "";margin-top: auto;}
.freeform-message {align-self: stretch;width: 100%;min-width: 0;overflow-wrap: anywhere;margin: 0;}
.freeform-message p {margin: 0;color: inherit;line-height: 1.22;}
.freeform-user-prompt {display: flow-root;flex: 0 0 auto;justify-self: stretch;align-self: stretch;align-content: start;box-sizing: border-box;width: 100%;max-width: none;height: auto;min-block-size: 0;border: var(--rule);border-radius: var(--ap-gap-small);padding: calc(var(--px)*3);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 86%, var(--ink) 8%);line-height: 1.22;white-space: normal;}
.freeform-user-prompt p {display: block;margin: 0;min-height: 0;color: inherit;line-height: 1.22;white-space: pre-wrap;}
.freeform-agent-message-header {margin: 0 0 var(--density-radius);color: var(--muted);font-size: var(--ui-text-small);line-height: 1.2;}
.freeform-agent-message-header strong {color: var(--text);font-weight: 600;}
.freeform-agent-output {display: block;padding: 0;color: var(--text);line-height: 1.22;}
.freeform-agent-output code,
.freeform-user-prompt code {border-radius: var(--tooltip-radius);padding: 0 calc(var(--px)*3);color: color-mix(in srgb, var(--accent) 70%, var(--text));background: color-mix(in srgb, var(--surface-selected) 74%, transparent);font: inherit;overflow-wrap: anywhere;}
.freeform-code-reference {display: inline;border-radius: var(--tooltip-radius);margin: 0 var(--px);padding: 0 calc(var(--px)*3);color: color-mix(in srgb, var(--accent) 70%, var(--text));background: color-mix(in srgb, var(--surface-selected) 74%, transparent);box-decoration-break: clone;-webkit-box-decoration-break: clone;font: inherit;text-decoration: underline;text-decoration-color: color-mix(in srgb, var(--accent) 48%, transparent);text-underline-offset: var(--density-pad-block);overflow-wrap: anywhere;cursor: var(--cursor-default);}
.freeform-code-reference:focus-visible {outline: var(--px) solid color-mix(in srgb, var(--accent) 58%, transparent);outline-offset: calc(var(--px)*2);}
.freeform-agent-output strong,
.freeform-user-prompt strong {color: var(--text);font-weight: 700;}
.freeform-reasoning-output {color: var(--muted);}
.freeform-status-output {color: var(--muted);container-type: inline-size;}
.freeform-error-output {color: var(--danger);}
.freeform-collapsible-output {white-space: normal;}
.freeform-blob-header {display: grid;grid-template-columns: auto minmax(0, 1fr) calc(var(--px)*16);width: 100%;min-width: 0;align-items: baseline;gap: var(--tooltip-pad-inline);border: 0;padding: 0;color: inherit;background: transparent;font: inherit;line-height: 1.22;text-align: left;cursor: var(--cursor-pointer);}
.freeform-blob-header:hover .freeform-blob-title,
.freeform-blob-header:focus-visible .freeform-blob-title {color: var(--text);}
.freeform-blob-header:focus-visible {outline: var(--px) solid color-mix(in srgb, var(--line) 84%, transparent);outline-offset: calc(var(--px)*2);}
.freeform-blob-title {min-width: 0;overflow: hidden;color: var(--text);font-weight: 700;text-overflow: ellipsis;white-space: nowrap;}
.freeform-blob-header[data-tool-icon] {grid-template-columns: calc(var(--px)*14) auto minmax(0, 1fr) calc(var(--px)*16);}
.freeform-blob-icon {display: inline-grid;width: calc(var(--px)*14);height: calc(var(--px)*14);align-self: center;place-items: center;color: var(--muted);}
.freeform-blob-icon svg {width: calc(var(--px)*14);height: calc(var(--px)*14);}
.freeform-tool-chip .freeform-blob-icon {margin-right: var(--density-radius);vertical-align: calc(var(--px)*-2);}
.freeform-blob-title[data-running="true"] {display: inline-block;color: var(--text);will-change: opacity;animation: freeform-title-shimmer calc(var(--ms)*1800) ease-in-out infinite;}
@keyframes freeform-title-shimmer {0%, 100% {opacity: 1;}
50% {opacity: .48;}}
@media (prefers-reduced-motion: reduce) {.freeform-blob-title[data-running="true"] {animation: none;will-change: auto;opacity: .75;color: var(--muted);}}
.freeform-blob-action {min-width: 0;overflow: hidden;color: var(--muted);text-overflow: ellipsis;white-space: nowrap;}
.freeform-status-output > .freeform-blob-header > .freeform-blob-action {overflow: visible;text-overflow: clip;white-space: normal;overflow-wrap: break-word;}
@container (max-width: 18em) {.freeform-status-output > .freeform-blob-header {grid-template-columns: minmax(0, 1fr) calc(var(--px)*16);row-gap: var(--density-pad-block);}.freeform-status-output > .freeform-blob-header[data-tool-icon] {grid-template-columns: calc(var(--px)*14) minmax(0, 1fr) calc(var(--px)*16);}.freeform-status-output > .freeform-blob-header > .freeform-blob-title {grid-row: 1;grid-column: 1;}.freeform-status-output > .freeform-blob-header[data-tool-icon] > .freeform-blob-title {grid-column: 2;}.freeform-status-output > .freeform-blob-header > .freeform-blob-chevron {grid-row: 1;grid-column: -2 / -1;}.freeform-status-output > .freeform-blob-header > .freeform-blob-action {grid-row: 2;grid-column: 1 / -1;overflow-wrap: anywhere;}}
.freeform-blob-chevron {display: inline-grid;width: calc(var(--px)*16);height: calc(var(--px)*16);place-items: center;color: var(--text);}
.freeform-blob-chevron svg {width: var(--ap-gap);height: var(--ap-gap);transition: transform calc(var(--ms)*130) ease;}
.freeform-blob-header[aria-expanded="true"] .freeform-blob-chevron svg {transform: rotate(90deg);}
.freeform-blob-body {margin-top: var(--ap-chrome-small);}
.freeform-blob-body[hidden] {display: none;}`
