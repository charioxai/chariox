// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export const freeformStylesPart005 = `.hero-panel,
.panel,
.metric,
.machine-row,
.timeline-item {border: var(--rule);border-radius: var(--agent-pane-radius);background: color-mix(in srgb, var(--panel) 88%, transparent);}
.hero-panel {display: grid;grid-template-columns: minmax(0, 1.2fr) minmax(calc(var(--px)*280), 0.8fr);gap: calc(var(--ui-text-small) * 2);padding: calc(var(--px)*28);}
.signed-out-notice {margin: 0 0 calc(var(--px)*16);padding: var(--ap-gap) calc(var(--px)*16);border: var(--rule);border-radius: var(--agent-pane-radius);background: color-mix(in srgb, var(--panel) 88%, transparent);}
.control-route-panel {align-items: stretch;}
.control-route-copy {display: grid;min-width: 0;align-content: start;gap: calc(var(--px)*16);}
.control-route-copy .status-pill,
.control-route-copy .button {gap: var(--density-gap);}
.control-route-copy h2,
.control-route-copy p {margin: 0;}
.control-route-facts {display: grid;min-width: 0;gap: var(--ap-gap);align-content: start;border-left: var(--rule);margin: 0;padding: calc(var(--px)*16);}
.control-route-facts div {display: grid;gap: var(--ap-gap-small);border: var(--px) solid color-mix(in srgb, var(--line) 72%, transparent);border-radius: var(--agent-pane-radius);padding: var(--ap-gap);background: color-mix(in srgb, var(--surface-selected) 72%, transparent);}
.control-route-facts dt {color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.control-route-facts dd {min-width: 0;margin: 0;overflow: hidden;color: var(--text);font-family: var(--ui-font);font-size: var(--ui-text);text-overflow: ellipsis;white-space: nowrap;}
.code-window {display: grid;gap: var(--ap-kind);align-content: start;border-left: var(--rule);padding: calc(var(--px)*16);background: transparent;}
.code-line {display: flex;min-width: 0;gap: var(--ap-kind);color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text);white-space: nowrap;overflow: hidden;text-overflow: ellipsis;}
.code-line strong {color: var(--accent);}
.grid {display: grid;grid-template-columns: repeat(3, minmax(0, 1fr));gap: calc(var(--px)*14);}
.panel,
.metric {padding: calc(var(--px)*18);}
.metric strong {display: block;margin-bottom: var(--ap-gap-small);font-family: var(--ui-font);font-size: calc(var(--px)*28);}
.status-pill {display: inline-flex;width: fit-content;align-items: center;border: var(--px) solid color-mix(in srgb, var(--accent) 42%, var(--line));border-radius: var(--agent-pane-radius);padding: var(--tooltip-pad-inline) var(--ap-kind);color: var(--accent);background: color-mix(in srgb, var(--accent) 8%, transparent);}
.field {display: grid;gap: var(--density-gap);color: var(--muted);font-family: var(--ui-font);font-size: var(--ui-text-small);}
.field input {min-height: calc(var(--px)*52);border: var(--rule);border-radius: var(--agent-pane-radius);padding: 0 calc(var(--px)*16);color: var(--text);background: var(--panel);outline: none;}
.field input:focus {border-color: var(--accent);}
.machine-list {display: grid;gap: var(--ap-kind);}
.machine-row p,
.timeline-item p,
.metric p,
.panel p,
.hero-panel p {margin-bottom: 0;}
.notice {min-height: calc(var(--px)*24);margin: 0;color: var(--accent);font-family: var(--ui-font);}
.notice:not([data-visible="true"]) {opacity: 0;}
.mono {font-family: var(--ui-font);}
@keyframes nodeFloat {from {opacity: 0;transform: translateY(calc(var(--px)*14)) scale(0.96);}
to {opacity: 1;transform: translateY(0) scale(1);}}
@keyframes fieldDrift {from {transform: rotate(-12deg) translate3d(0, 0, 0);}
to {transform: rotate(-9deg) translate3d(var(--ap-kind), calc(var(--px)*-8), 0);}}
@keyframes lineTrace {0%, 100% {opacity: 0.16;clip-path: inset(0 100% 0 0);}
45%, 70% {opacity: 0.72;clip-path: inset(0 0 0 0);}}
@keyframes dotPulse {0%, 100% {transform: scale(1);opacity: 0.55;}
50% {transform: scale(1.6);opacity: 1;}}
@keyframes terminalLine {to {opacity: 1;transform: translateY(0);}}
@keyframes freeformWorkingSweep {0% {transform: translateX(-175%);}
82% {transform: translateX(300%);}
100% {transform: translateX(300%);}}
@keyframes freeformBadgeWorkingSweep {0% {transform: translateX(calc(-50% - var(--ds-badge-sweep-width, calc(var(--px)*54)) / 2));}
82% {transform: translateX(calc(50% + var(--ds-badge-sweep-width, calc(var(--px)*54)) / 2));}
100% {transform: translateX(calc(50% + var(--ds-badge-sweep-width, calc(var(--px)*54)) / 2));}}
@media (prefers-reduced-motion: reduce) {.session-working-meter::before {animation: none;}}
@media (max-width: 980px) {.site-header {grid-template-columns: auto minmax(0, 1fr);gap: calc(var(--px)*16);}
.top-actions {justify-self: end;min-width: 0;}
.nav-list {grid-column: 1 / -1;order: 3;justify-content: flex-start;overflow-x: auto;min-width: 0;padding-bottom: var(--ap-gap);}
.workspace {padding: calc(var(--px)*42) var(--nav-section-height) calc(var(--px)*72);}
.landing-hero,
.hero-panel,
.terminal-grid,
.two-column {grid-template-columns: 1fr;}
.control-route-facts {border-top: var(--rule);border-left: 0;padding: calc(var(--px)*16) 0 0;}}
@media (max-width: 680px) {.site-header {padding: calc(var(--px)*14) calc(var(--px)*16) 0;}
.top-actions {position: fixed;top: var(--ap-kind);right: auto;left: calc(var(--px)*200);width: calc(var(--px)*106);gap: var(--density-gap);}
.top-actions .nav-action {display: none;}
.github-link {display: none;}
h2 {font-size: calc(var(--px)*36);line-height: 1.05;}
.hero-actions,
.button-row {align-items: stretch;flex-direction: column;}
.button {width: 100%;}
.nav-action {width: auto;min-width: calc(var(--px)*54);padding: 0 var(--ap-chrome-small);white-space: nowrap;}
.operating-strip,
.grid {grid-template-columns: 1fr;}
.terminal-workspace {grid-template-columns: 1fr;grid-template-rows: calc(var(--px)*58) minmax(0, 1fr);}
.terminal-menu-row {grid-template-columns: calc(var(--px)*18) minmax(calc(var(--px)*112), 0.5fr) minmax(0, 1fr);font-size: var(--ui-text-small);}}
@media (prefers-reduced-motion: reduce) {*,
*::before,
*::after {animation-duration: calc(var(--ms)*0.26) !important;animation-iteration-count: 1 !important;scroll-behavior: auto !important;transition-duration: calc(var(--ms)*0.26) !important;}}`
