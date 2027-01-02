// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const designSystemStyles = `.ds-button:focus-visible,
.ds-input:focus-visible,
.ds-select-native:focus-visible,
.ds-menu-trigger:focus-visible,
.ds-menu-item:focus-visible,
.ds-toast-close:focus-visible,
.ds-modal-close:focus-visible {outline: calc(var(--px)*2) solid var(--accent);outline-offset: calc(var(--px)*2);}
.ds-button {display: inline-flex;align-items: center;justify-content: center;gap: var(--ap-gap-small);min-height: var(--density-row);border: var(--px) solid transparent;border-radius: var(--agent-pane-radius);padding: 0 var(--ap-gap);color: var(--text);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1;cursor: var(--cursor-pointer);transition:
border-color var(--desk-slide-duration),
background var(--desk-slide-duration),
color var(--desk-slide-duration);}
.ds-button[data-size="sm"] {min-height: calc(var(--px)*24);padding: 0 var(--density-gap);font-size: var(--ui-text-small);border-radius: var(--tooltip-radius);}
.ds-button[data-size="lg"] {min-height: calc(var(--px)*36);padding-inline: calc(var(--px)*16);font-size: var(--ui-text);}
.ds-button[data-variant="secondary"] {border-color: color-mix(in srgb, var(--line) 78%, transparent);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);}
.ds-button[data-variant="ghost"] {border-color: var(--line);background: transparent;}
.ds-button[data-variant="minimal"] {color: var(--muted);}
.ds-button[data-variant="primary"] {border-color: var(--action-fill);background: var(--action-fill);color: var(--action-label);font-weight: 600;box-shadow: var(--window-shadow);}
.ds-button[data-variant="primary"]:hover:not(:disabled) {border-color: var(--text);background: var(--text);color: var(--page);box-shadow: var(--window-shadow);}
.ds-button:not([data-variant="primary"]):hover:not(:disabled),
.ds-button:not([data-variant="primary"])[aria-pressed="true"],
.ds-button:not([data-variant="primary"])[aria-current="page"] {border-color: color-mix(in srgb, var(--line) 80%, transparent);color: var(--text);background: color-mix(in srgb, var(--surface-selected) 70%, transparent);}
.ds-button[aria-current="page"] {border-color: color-mix(in srgb, var(--accent) 72%, var(--line));}
.ds-button:disabled {opacity: 0.5;cursor: var(--cursor-default);}
.ds-button-icon {display: inline-flex;flex-shrink: 0;align-items: center;}
.ds-badge {display: inline-flex;position: relative;align-items: center;gap: var(--ap-gap-small);min-height: calc(var(--px)*18);border: var(--rule);border-radius: var(--tooltip-radius);padding: var(--px) var(--ap-gap-small);overflow: hidden;color: var(--muted);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);line-height: 1;white-space: nowrap;}
.ds-badge[data-tone="working"] {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));color: var(--accent);background: color-mix(in srgb, var(--accent) 6%, transparent);box-shadow: var(--window-shadow);}
.ds-badge[data-tone="ready"] {border-color: color-mix(in srgb, var(--status-idle) 52%, var(--line));color: var(--status-idle);background: color-mix(in srgb, var(--status-idle) 8%, transparent);}
.ds-badge[data-tone="idle"] {border-color: color-mix(in srgb, var(--status-idle) 44%, var(--line));color: color-mix(in srgb, var(--status-idle) 70%, var(--muted));}
.ds-badge[data-tone="done"] {border-color: color-mix(in srgb, var(--status-unread) 58%, var(--line));color: var(--status-unread);background: color-mix(in srgb, var(--status-unread) 8%, transparent);}
.ds-badge[data-tone="error"] {border-color: color-mix(in srgb, var(--danger) 58%, var(--line));color: var(--danger);background: color-mix(in srgb, var(--danger) 8%, transparent);}
.ds-badge[data-tone="warning"] {border-color: color-mix(in srgb, var(--warning) 64%, var(--line));color: var(--warning);background: color-mix(in srgb, var(--warning) 8%, transparent);}
.ds-badge[data-tone="collaborator"] {border-color: color-mix(in srgb, var(--status-unread) 54%, var(--line));color: var(--status-unread);background: color-mix(in srgb, var(--status-unread) 8%, transparent);}
.ds-badge[data-tone="warn"] {border-color: color-mix(in srgb, var(--warning) 64%, var(--line));color: var(--warning);background: color-mix(in srgb, var(--warning) 8%, transparent);}
.ds-badge[data-tone="unknown"] {border-color: color-mix(in srgb, var(--muted) 58%, var(--line));color: var(--muted);opacity: 0.8;}
.ds-badge[data-animated="true"][data-tone="working"]::before {content: "";position: absolute;top: calc(var(--px)*-1);bottom: calc(var(--px)*-1);left: 0;width: 100%;background: linear-gradient(90deg, transparent 0%, color-mix(in srgb, var(--accent) 22%, transparent) 50%, transparent 100%) center / var(--ds-badge-sweep-width, calc(var(--px)*54)) 100% no-repeat;pointer-events: none;animation: freeformBadgeWorkingSweep var(--ap-shimmer-duration) linear infinite;}
.ds-input {box-sizing: border-box;min-width: 0;width: 100%;min-height: var(--density-row);border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: 0 var(--density-gap);color: var(--text);background: color-mix(in srgb, var(--panel) 82%, transparent);font-family: var(--ui-font);font-size: var(--ui-text-small);outline: none;}
.ds-input:focus-visible {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));}
.ds-input::placeholder {color: var(--muted);}
.ds-input:disabled {opacity: 0.5;cursor: var(--cursor-default);}
.ds-input[data-variant="inline"] {background: transparent;border-color: transparent;padding: var(--density-pad-block) var(--ap-gap-small);min-height: calc(var(--ui-text-small) * 2);}
.ds-input[data-variant="inline"]:hover {border-color: color-mix(in srgb, var(--line) 70%, transparent);}
.ds-input[data-variant="inline"]:focus-visible {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));background: color-mix(in srgb, var(--panel) 86%, transparent);}
.ds-textarea {resize: none;padding-top: var(--ap-gap-small);padding-bottom: var(--ap-gap-small);min-height: unset;line-height: 1.45;}
.ds-panel {display: grid;height: 100%;min-height: 0;grid-template-rows: auto minmax(0, 1fr);gap: var(--density-gap);overflow: hidden;}
.ds-panel-header {display: flex;min-width: 0;align-items: baseline;justify-content: space-between;gap: var(--ap-gap);font-family: var(--ui-font);}
.ds-panel-title {min-width: 0;overflow: hidden;color: var(--text);font-size: var(--ui-text);font-weight: 700;text-overflow: ellipsis;white-space: nowrap;}
.ds-panel-meta {flex-shrink: 0;overflow: hidden;color: var(--muted);font-size: var(--ui-text-small);text-overflow: ellipsis;text-transform: lowercase;white-space: nowrap;}
.ds-panel-actions {display: flex;flex-shrink: 0;align-items: center;gap: var(--ap-gap-small);}
.ds-panel-body {display: flex;flex-direction: column;min-height: 0;overflow: hidden;}
.ds-panel-footer {padding-top: var(--ap-gap-small);border-top: var(--px) solid color-mix(in srgb, var(--line) 58%, transparent);}
.ds-scroll {overflow: auto;scrollbar-color: color-mix(in srgb, var(--accent) 38%, transparent) transparent;scrollbar-gutter: stable;scrollbar-width: thin;}
.ds-skeleton {display: block;width: 100%;height: 1em;border-radius: var(--tooltip-radius);background: color-mix(in srgb, var(--line) 62%, transparent);background-size: 200% 100%;background-image: linear-gradient(
90deg,
transparent 0%,
color-mix(in srgb, var(--ink) 10%, transparent) 42%,
color-mix(in srgb, var(--ink) 18%, transparent) 50%,
color-mix(in srgb, var(--ink) 10%, transparent) 58%,
transparent 100%
);animation: dsSkeletonSweep calc(var(--ms)*1600) ease-in-out infinite;}
.ds-skeleton[data-radius="md"] { border-radius: var(--agent-pane-radius); }
.ds-skeleton[data-radius="full"] { border-radius: calc(var(--px)*594); }
.ds-skeleton-text {display: grid;gap: var(--density-gap);}
@keyframes dsSkeletonSweep {0% { background-position: 200% 0; }
100% { background-position: -200% 0; }}
.ds-select {position: relative;display: inline-grid;min-width: 0;}
.ds-select-native {box-sizing: border-box;width: 100%;min-height: var(--density-row);border: var(--px) solid color-mix(in srgb, var(--line) 78%, transparent);border-radius: var(--tooltip-radius);padding: 0 calc(var(--px)*24) 0 var(--density-gap);color: var(--text);background: color-mix(in srgb, var(--panel) 82%, transparent);font-family: var(--ui-font);font-size: var(--ui-text-small);outline: none;appearance: none;}
.ds-select-native:focus-visible {border-color: color-mix(in srgb, var(--accent) 62%, var(--line));}
.ds-select-native:disabled {opacity: 0.5;cursor: var(--cursor-default);}
.ds-select-caret {position: absolute;right: var(--density-gap);top: 50%;width: var(--ap-kind);height: var(--density-radius);transform: translateY(-50%);pointer-events: none;color: var(--muted);}
.ds-select-caret::before {content: "";display: block;width: 0;height: 0;border-left: var(--density-pad-inline) solid transparent;border-right: var(--density-pad-inline) solid transparent;border-top: var(--density-pad-inline) solid currentColor;}
.ds-form-field {display: grid;gap: var(--ap-gap-small);}
.ds-form-label {display: flex;gap: var(--ap-gap-small);color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);letter-spacing: 0.04em;text-transform: uppercase;cursor: var(--cursor-default);user-select: none;}
.ds-form-required {color: var(--danger);}
.ds-form-description {color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.ds-form-error {color: var(--danger);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.ds-form-field[data-invalid="true"] .ds-input,
.ds-form-field[data-invalid="true"] .ds-select-native,
.ds-form-field[data-invalid="true"] .ds-textarea {border-color: color-mix(in srgb, var(--danger) 62%, var(--line));}
dialog.ds-modal {position: fixed;inset: 0;z-index: var(--z-modal);display: grid;place-items: center;width: 100%;max-width: 100%;height: 100%;max-height: 100%;padding: calc(var(--px)*24);border: none;background: transparent;color: var(--text);box-sizing: border-box;overflow: visible;}
dialog.ds-modal::backdrop {background: color-mix(in srgb, black 58%, transparent);animation: dsModalBackdropIn var(--desk-slide-duration) ease;}
dialog.ds-modal:not([open]) {display: none;}
dialog.ds-modal[data-modeless][open] {inset: calc(calc(var(--px)*16) + calc(var(--px)*24) + var(--density-gap)) calc(var(--px)*16) auto auto;display: block;width: min(calc(var(--px)*560), calc(100% - 2 * calc(var(--px)*16)));height: auto;padding: 0;}
dialog.ds-modal[data-modeless] .ds-modal-inner {width: 100%;max-height: min(45vh, calc(var(--px)*420));}
.ds-modal-inner {display: flex;flex-direction: column;width: min(calc(var(--px)*560), 100%);max-height: min(80vh, calc(var(--px)*700));border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: var(--agent-pane-radius);background: var(--surface-selected);box-shadow: var(--window-shadow);animation: dsModalIn var(--desk-slide-duration) ease;will-change: transform;overflow: hidden;}
dialog.ds-modal[data-size="sm"] .ds-modal-inner { width: min(calc(var(--px)*380), 100%); }
dialog.ds-modal[data-size="lg"] .ds-modal-inner { width: min(calc(var(--px)*760), 100%); }
.ds-modal-header {display: flex;align-items: center;justify-content: space-between;gap: var(--ap-gap);padding: var(--ap-gap) var(--ap-gap);border-bottom: var(--px) solid color-mix(in srgb, var(--line) 58%, transparent);}
.ds-modal-title {font-family: var(--ui-font);font-size: var(--ui-text);font-weight: 600;}
.ds-modal-close {appearance: none;display: inline-flex;align-items: center;justify-content: center;flex-shrink: 0;width: calc(var(--px)*24);height: calc(var(--px)*24);border: var(--px) solid transparent;border-radius: calc(var(--px)*3);padding: 0;color: var(--muted);background: transparent;font-size: var(--ui-text);line-height: 1;cursor: var(--cursor-pointer);transition: color var(--desk-slide-duration), background var(--desk-slide-duration);}
.ds-modal-close:hover {color: var(--text);background: color-mix(in srgb, var(--surface-selected) 80%, transparent);}
.ds-modal-description {flex: none;margin: 0;padding: var(--ap-gap) var(--ap-gap) 0;color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.ds-modal-body {flex: 1 1 auto;min-height: 0;overflow-y: auto;padding: var(--ap-gap);scrollbar-width: thin;scrollbar-color: color-mix(in srgb, var(--accent) 38%, transparent) transparent;}
.ds-modal-footer {flex: none;display: flex;align-items: center;justify-content: flex-end;gap: var(--density-gap);padding: var(--density-gap) var(--ap-gap);border-top: var(--px) solid color-mix(in srgb, var(--line) 58%, transparent);}
@keyframes dsModalIn {from { opacity: 0; transform: scale(0.96) translateY(calc(var(--px)*-8)); }
to   { opacity: 1; transform: none; }}
@keyframes dsModalBackdropIn {from { opacity: 0; }
to   { opacity: 1; }}
.ds-tooltip-host {position: relative;display: inline-flex;align-items: center;}
.ds-tooltip {position: absolute;z-index: var(--z-dropdown);left: 50%;bottom: calc(100% + var(--density-radius));transform: translateX(-50%);max-width: calc(var(--px)*220);padding: calc(var(--px)*3) var(--density-gap);border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: var(--tooltip-radius);background: color-mix(in srgb, var(--surface-selected) 96%, transparent);box-shadow: var(--window-shadow);color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text-small);font-weight: 400;line-height: 1.4;white-space: nowrap;pointer-events: none;opacity: 0;transition: opacity var(--desk-slide-duration);}
.ds-tooltip-host[data-side="bottom"] > .ds-tooltip {top: calc(100% + var(--density-radius));bottom: auto;}
.ds-tooltip-host[data-side="left"] > .ds-tooltip {right: calc(100% + var(--density-radius));left: auto;bottom: 50%;transform: translateY(50%);}
.ds-tooltip-host[data-side="right"] > .ds-tooltip {left: calc(100% + var(--density-radius));bottom: 50%;transform: translateY(50%);}
.ds-tooltip-host:hover > .ds-tooltip,
.ds-tooltip-host:focus-within > .ds-tooltip {opacity: 1;}
.ds-tooltip-host[data-tooltip-trigger="hover"]:focus-within:not(:hover) > .ds-tooltip {opacity: 0;}
.ds-info-popover-host {position: relative;display: inline-flex;align-items: center;}
.ds-info-trigger {display: inline-flex;align-items: center;justify-content: center;width: calc(var(--px)*24);height: calc(var(--px)*24);padding: 0;border: none;border-radius: 50%;background: transparent;color: var(--muted);cursor: var(--cursor-pointer);transition: color var(--desk-slide-duration), background var(--desk-slide-duration);}
.ds-info-trigger:hover,
.ds-info-trigger:focus-visible,
.ds-info-trigger[aria-expanded="true"] {color: var(--ink, var(--text));background: color-mix(in srgb, var(--ink, var(--text)) 8%, transparent);}
.ds-info-trigger:focus-visible {outline: var(--px) solid var(--accent);outline-offset: var(--px);}
.ds-info-icon {display: block;width: calc(var(--px)*14);height: calc(var(--px)*14);flex: none;}
.ds-info-popover {position: fixed;z-index: var(--z-menu, var(--z-dropdown));width: max-content;max-width: min(calc(var(--px)*290), calc(100vw - calc(var(--px)*24)));padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block));border: var(--px) solid color-mix(in srgb, var(--line) 82%, transparent);border-radius: var(--tooltip-radius);background: var(--panel, var(--surface-selected));box-shadow: var(--window-shadow);color: var(--ink, var(--text));font-family: var(--ui-font);font-size: var(--ui-text-small);font-weight: 400;line-height: 1.45;text-align: left;white-space: normal;overflow-wrap: break-word;pointer-events: auto;}
.ds-info-popover a {color: var(--accent, var(--ink));text-decoration: underline;text-underline-offset: calc(var(--px)*2);}
.ds-info-popover a:focus-visible {outline: var(--px) solid var(--accent);outline-offset: var(--px);border-radius: calc(var(--px)*2);}
@media (max-width: 700px) {
  .ds-info-trigger {min-width: var(--touch-target);min-height: var(--touch-target);}
}
.ds-radio {appearance: none;-webkit-appearance: none;display: inline-block;flex: none;width: calc(var(--px)*16);height: calc(var(--px)*16);min-width: calc(var(--px)*16);min-height: calc(var(--px)*16);margin: 0;border: calc(var(--px)*1.5) solid color-mix(in srgb, var(--line) 82%, var(--ink));border-radius: 50%;background: transparent;cursor: var(--cursor-pointer);transition: border-color var(--desk-slide-duration), background var(--desk-slide-duration), box-shadow var(--desk-slide-duration);}
.ds-radio:hover:not(:disabled) {border-color: var(--ink, var(--text));}
.ds-radio:checked {border-color: var(--accent);background: var(--accent);box-shadow: inset 0 0 0 calc(var(--px)*3) var(--paper, var(--panel));}
.ds-radio:focus-visible {outline: calc(var(--px)*2) solid var(--accent);outline-offset: calc(var(--px)*2);}
.ds-radio:disabled {opacity: 0.45;cursor: var(--cursor-default);}
.ds-toast-region {position: fixed;bottom: calc(var(--px)*16);right: calc(var(--px)*16);z-index: var(--z-toast);display: flex;flex-direction: column;gap: var(--density-gap);max-width: min(calc(var(--px)*400), calc(100vw - calc(var(--px)*32)));max-height: calc(100dvh - var(--density-gap) * 4);overflow: auto;pointer-events: auto;}
.ds-toast-region > [aria-live] {flex-shrink: 0;display: flex;flex-direction: column;gap: var(--density-gap);}
.ds-toast {display: flex;align-items: flex-start;gap: var(--density-gap);padding: var(--density-gap) var(--ap-gap);border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: var(--agent-pane-radius);background: color-mix(in srgb, var(--surface-selected) 96%, transparent);box-shadow: var(--window-shadow);color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text-small);pointer-events: auto;animation: dsToastIn var(--desk-slide-duration) ease;}
.ds-toast[data-tone="success"] {border-color: color-mix(in srgb, var(--status-idle) 52%, var(--line));color: var(--status-idle);background: color-mix(in srgb, var(--status-idle) 8%, var(--surface-selected));}
.ds-toast[data-tone="error"] {border-color: color-mix(in srgb, var(--danger) 58%, var(--line));color: var(--danger);background: color-mix(in srgb, var(--danger) 8%, var(--surface-selected));}
.ds-toast[data-tone="warning"] {border-color: color-mix(in srgb, var(--warning) 64%, var(--line));color: var(--warning);background: color-mix(in srgb, var(--warning) 8%, var(--surface-selected));}
.ds-toast-message {flex: 1;min-width: 0;white-space: pre-wrap;overflow-wrap: anywhere;}
.ds-toast-close {flex-shrink: 0;display: inline-flex;align-items: center;justify-content: center;width: calc(var(--px)*18);height: calc(var(--px)*18);border: none;border-radius: calc(var(--px)*3);padding: 0;color: inherit;background: transparent;font-size: var(--ui-text);line-height: 1;opacity: 0.6;cursor: var(--cursor-pointer);}
.ds-toast-close:hover { opacity: 1; }
@keyframes dsToastIn {from { opacity: 0; transform: translateX(var(--nav-section-height)) scale(0.96); }
50%  { transform: translateX(calc(var(--px)*-2)) scale(1.005); }
to   { opacity: 1; transform: none; }}
.ds-menu-host {position: relative;display: inline-flex;}
.ds-menu-trigger {display: inline-flex;align-items: center;justify-content: center;gap: var(--ap-gap-small);min-height: calc(var(--px)*28);border: var(--rule);border-radius: var(--agent-pane-radius);padding: 0 var(--ap-gap);color: var(--text);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);cursor: var(--cursor-pointer);transition: border-color var(--desk-slide-duration), background var(--desk-slide-duration);}
.ds-menu-trigger:hover,
.ds-menu-trigger[aria-expanded="true"] {border-color: color-mix(in srgb, var(--line) 80%, transparent);background: color-mix(in srgb, var(--surface-selected) 70%, transparent);}
.ds-menu {position: absolute;top: calc(100% + var(--ap-gap-small));left: 0;z-index: var(--z-dropdown);display: grid;min-width: max(calc(var(--px)*160), 100%);gap: var(--density-pad-block);padding: var(--ap-gap-small);border: var(--px) solid color-mix(in srgb, var(--line) 74%, transparent);border-radius: var(--agent-pane-radius);background: color-mix(in srgb, var(--surface-selected) 96%, transparent);box-shadow: var(--window-shadow);animation: dsMenuIn var(--desk-slide-duration) ease;}
.ds-menu-item {display: flex;align-items: center;gap: var(--density-gap);min-height: calc(var(--px)*28);border: none;border-radius: calc(var(--px)*3);padding: 0 var(--density-gap);color: var(--text);background: transparent;font-family: var(--ui-font);font-size: var(--ui-text-small);text-align: left;cursor: var(--cursor-pointer);transition: background var(--desk-slide-duration), color var(--desk-slide-duration);}
.ds-menu-item:hover,
.ds-menu-item:focus-visible {background: color-mix(in srgb, var(--surface-selected) 80%, transparent);color: var(--text);outline: none;}
.ds-menu-item:disabled {opacity: 0.45;cursor: var(--cursor-default);}
.ds-menu-separator {margin: var(--ap-gap-small) 0;border: none;border-top: var(--px) solid color-mix(in srgb, var(--line) 58%, transparent);}
@keyframes dsMenuIn {from { opacity: 0; transform: translateY(calc(var(--px)*-4)); }
to   { opacity: 1; transform: none; }}`
