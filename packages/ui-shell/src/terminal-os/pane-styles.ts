// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Approved agent-pane proposal, using the shell tokens and existing row shapes.
// The line a search hit reveals (`agents-found`, reveal-line.ts) is outlined here, with the transcript: whichever browser tab shows the Room
// marks it, also one that never loaded the agents panel.
// CSS notes hoisted out of the shipped string so prose does not inflate the initial bundle:
// - The agent pane's type scale, rhythm and icon size are the registry's agent-pane tokens (--ap-*, tokens/registry.ts).
// - The shell's reset (.terminal-os button { font: inherit }) outranks a one-class rule, so a control in the transcript would read at the answer's size: its own size is set here, above the reset. A call's row is the work's text; answers and toggles are metadata.
// - Secondary text uses the skin's own muted colour, which keeps a readable contrast on the skin's surfaces.
// - Keep the latest answer laid out when it settles, so its scrolled tail never becomes an offscreen size estimate. The turns above it are laid out only near the viewport: the browser decides that before a newly opened transcript's first frame, so its first frame is already the settled view, and a Room of long answers lays out only its end.
// - The line under a person's prompt (when it was sent, how long the turn took, a pending prompt's state) sits under the bubble, on its right.
// - The running turn's status: what it does now and for how long, at its end, in the flow so it never covers the text it follows.
// - Edit and resend: a ghost button at the line's end, shown while the turn is hovered or holds focus (it stays reachable by keyboard).
// - A row's chevron sits at its far end, pointing right; opened, it points down.
// - A failed call says so in the colour of its words; a row has no mark.
// - A step that is running now: a soft light sweeps over its words. Only the background moves, so nothing shifts.
// - The same pane has a variable number of footer rows when carried; flex resolves their height budgets against the pane.
// - Keep scrollable controls inside the frame's 8px resize hit areas.
// - Keep each region usable; panes too short to show them together scroll their content.
// - Boundary gestures reach the pane's header and footer without scrolling the surrounding Room.
// - What a call returned is the work, not the answer: it reads in the work's size and colour.
// - A file name opens the file: a link set in code type.
// - A file name leads with the code icon; a web link whose words are not its address names its site after it, as text.
// - Inside code (a reply's block or a call's output) a path is part of the text: no icon.
// - Shadows at an edge with more table behind it say the box scrolls; they move with the scroll (local) and vanish at the ends.
// - A table of five to eight columns in the answer takes the pane's width beside the reading column, centred on it, so its cells are not squeezed to a few words a line while the pane stands empty on both sides. The answer never folds, so nothing clips it there.
// - An opened call's output reads as plain monospace under its command's box.
// - A turn spans the pane, padded back to the column: its text stays at reading width, and its box, where a settled turn paints (content-visibility), holds a wide table, which is the same while it streams and once settled. Every turn does, so no selector has to look inside a streaming answer (a "has" selector there cost long frames while a reply streamed).
// - In the margin right of the reading column, so it never sits on the text; a pane too narrow for that keeps it at its right edge.
// - The up chevron stacks above the down one while both show.
// - The transcript's own colour, which a focused pane changes: what covers or fades its lines (the pinned band, the strip over a prompt, edge fades) uses it.
// - A prompt sent into the running turn sits between the turn's steps, with room above and below.
// - The answer's box never clips what reaches past the column (a wide table).
// - The answer is the turn's result: set apart from the work above it.
// - A stopped answer ends where the stop cut it, often mid-word: its last line says so, in the work stack's word, so the cut is not read as the end of the answer. An answer that ends in code or a table (ap-ends-block) gets the mark on its own line.
// - Words between calls are the work's voice, in its colour; they keep the answer's size, since text written as it streams cannot know yet whether a call follows it, and words never shrink once written.
// - An image keeps its own aspect ratio inside the reading column and a viewport-sized height, with nothing drawn around it.
// - A drawn figure (an svg block, a Mermaid diagram) has text to read: it takes the reading column's width, so its labels grow with it, and a tall one keeps its shape inside the cap.
export const paneStyles = `
.shell :is(.ap-code, .ap-code *),
.shell .agent-pane .ap :is(.ap-code, .ap-code *, code, code *, .ap-mono, a.ap-path) { font-family: var(--ap-mono) !important; }
.terminal-os {
interpolate-size: allow-keywords;
}
.terminal-os .agent-terminal .ap-step-row, .terminal-os .agent-terminal .ap-ask-copy { font-size: var(--ap-small); }
.terminal-os .agent-terminal .ap-btn, .terminal-os .agent-terminal .ap-code-more { font-size: var(--ap-meta); }
.terminal-os .agent-terminal, .terminal-os .ap-image-preview { --danger: var(--pane-removed); }
.terminal-os .agent-terminal.ap { font-size: var(--ap-text); line-height: 1.6; }
.agent-terminal.ap {
--ap-move: 200ms;
position: relative;
padding: var(--density-pad-block) calc(var(--density-gap) * 2) calc(var(--density-gap) + var(--density-pad-block));
overflow-anchor: auto;
container-type: inline-size;
}
/* When earlier turns arrive or previews expand, the pane compensates layout itself. A second correction
   from the browser would be indistinguishable from the reader scrolling. */
.agent-terminal.ap[data-pane-anchor] { overflow-anchor: none; }
.ap-start { margin: var(--ap-gap) 0; color: var(--muted); font-size: var(--ap-meta); text-align: center; }
.ap-skeleton { margin: 0 0 var(--size-12); }
.ap-skeleton i { display: block; height: var(--size-24); margin-bottom: var(--size-6); border: var(--rule); border-radius: var(--radius-6); background: var(--pane-prompt-surface); }
.ap-skeleton b { display: block; width: 46%; height: var(--size-8); margin: 0 0 var(--size-8) var(--size-2); border-radius: var(--radius-4); background: color-mix(in srgb, var(--muted) 16%, transparent); }
.ap-skeleton b + b { width: 78%; }
.ap-skeleton { animation: deferred-placeholder-reveal calc(var(--ms) * 120) ease-out calc(var(--ms) * 300) both, ap-breathe calc(var(--ms) * 1600) ease-in-out calc(var(--ms) * 420) infinite; }
@keyframes ap-breathe { 50% { opacity: .55; } }
.ap-turn {
padding-top: var(--size-8);
content-visibility: auto;
contain-intrinsic-size: auto calc(var(--px) * 140);
}
.ap-turn.live, .ap-turn.latest { content-visibility: visible; }
/* Let each inserted turn bring its gap. The former first turn can be skipped
   by content-visibility, delaying a new top margin until after anchoring. */
.ap-turn:not(.latest):not(:has(+ [data-usage-continuation="true"])) { margin-bottom: var(--size-28); }
.ap-turn[data-usage-continuation="true"] { padding-top: 0; margin-top: 0; }
.terminal-os .agents-found { outline: var(--line-2) solid var(--accent); outline-offset: var(--line-2); border-radius: var(--radius-4); transition: outline-color calc(var(--ms) * 400); }
.ap-turn > .pane-transcript-prompt {
display: flex;
gap: var(--size-4);
align-items: flex-start;
margin-bottom: var(--ap-gap-small);
}
.ap-turn > .pane-transcript-prompt p { flex: 1; min-width: 0; }
.ap-info { margin: 0 0 var(--size-6); }
.ap-meta { display: flex; min-width: 0; align-items: center; justify-content: flex-end; gap: var(--size-7); padding: var(--size-2) 0 var(--size-4); color: var(--muted); font-size: var(--ap-meta); line-height: 1.3; }
.ap-meta svg { width: var(--ap-icon); height: var(--ap-icon); flex: 0 0 auto; }
.ap-meta-text { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ap-meta > .ap-meta-text + .ap-meta-text::before { content: "·"; margin-right: var(--size-7); }
.ap-meta-cancel { padding: 0; border: 0; background: none; color: inherit; cursor: var(--cursor-pointer); font: inherit; text-decoration: underline; text-underline-offset: var(--size-2); }
.ap-meta-cancel:hover { color: var(--ink); }
/* On a phone the line gives its words the whole width: what does not fit goes to a second line, never cut, and Edit sits before the clock with room between the two icons (rows 1722, 2220). */
@media (max-width: 700px) {
.ap-info > .ap-meta { flex-wrap: wrap; row-gap: 0; }
.ap-info > .ap-meta > .ap-meta-text + .ap-meta-text::before { content: none; }
.ap-info > .ap-meta > .ap-meta-text:has(+ .ap-meta-text)::after { content: "·"; margin-left: var(--size-7); }
.ap-info > .ap-meta > .ap-edit { order: -1; }
}
.ap .sr-only { position: absolute; width: var(--size-1); height: var(--size-1); margin: -1px; padding: 0; overflow: hidden; clip: rect(0, 0, 0, 0); white-space: nowrap; border: 0; }
.ap-clock {
display: flex;
flex-wrap: wrap;
width: max-content;
max-width: 100%;
min-width: 0;
box-sizing: border-box;
min-height: var(--size-26);
overflow: hidden;
align-items: center;
gap: var(--density-pad-block) var(--density-gap);
margin: var(--ap-gap) 0;
padding: var(--density-pad-block) var(--density-pad-inline);
border: var(--rule);
border-radius: calc(var(--px) * 13);
background: var(--ap-surface);
color: var(--ink);
font-size: var(--ap-meta);
line-height: 1.22;
pointer-events: none;
}
.ap-clock-step { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ap-clock-time { flex: 0 0 auto; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.ap-clock-quiet { flex: 0 0 auto; color: var(--muted); white-space: nowrap; }
.ap-clock[data-stalled="true"] .ap-clock-step, .ap-clock[data-stalled="true"] .ap-clock-quiet { color: var(--danger, var(--ink)); }
.ap-info .ap-edit { display: grid; place-items: center; margin-left: 0; border: 0; padding: var(--size-4); background: transparent; color: var(--muted); cursor: var(--cursor-pointer); opacity: 0; pointer-events: none; }
.ap-turn:hover .ap-info .ap-edit, .ap-turn:focus-within .ap-info .ap-edit { opacity: 1; pointer-events: auto; }
.ap-info .ap-edit:hover, .ap-info .ap-edit:focus-visible { color: var(--ink); outline: 0; }
.ap-edit .icon { width: var(--ap-icon); height: var(--ap-icon); }
@media (max-width: 700px), (hover: none) {
.ap-info .ap-edit { flex: 0 0 auto; width: var(--touch-target); height: var(--touch-target); min-width: var(--touch-target); min-height: var(--touch-target); margin: -10px -12px -10px -8px; padding: 0; border-radius: var(--density-radius); opacity: 1; pointer-events: auto; }
.ap-info .ap-edit:active { background: var(--surface-hover); color: var(--ink); }
}
.ap-steps { margin: var(--size-2) 0 0; }
.ap-step-row { display: flex; min-width: 0; align-items: center; gap: var(--size-5); padding: var(--size-3) var(--size-2); border-radius: var(--radius-4); color: var(--muted); font-size: var(--ap-meta); }
.ap-step-row .ap-what { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
button.ap-step-row { border: 0; background: transparent; font-family: inherit; cursor: var(--cursor-pointer); }
button.ap-step-row:hover .ap-what, button.ap-step-row[aria-expanded="true"] .ap-what { color: var(--ink); }
.ap-step-row > .icon-chevron { flex: 0 0 auto; width: var(--ap-icon); height: var(--ap-icon); margin-left: auto; }
button.ap-step-row[aria-expanded="true"] > .icon-chevron { transform: rotate(90deg); }
.ap-run > .ap-steps { margin: var(--density-pad-block) 0 0; border: var(--rule); border-radius: var(--radius-6); background: var(--panel); overflow: hidden; }
.ap-run > .ap-steps > .ap-step + .ap-step { border-top: var(--rule); border-top-color: color-mix(in srgb, var(--line) 65%, transparent); }
.ap-run > .ap-steps > .ap-step > .ap-step-row { padding: var(--density-pad-block) var(--density-pad-inline); border-radius: 0; color: var(--muted); }
.ap-run > .ap-steps > .ap-step.failed { background: color-mix(in srgb, var(--danger) 6%, transparent); }
.ap-run > .ap-steps > .ap-step > .ap-step-body { padding: 0 var(--density-pad-inline) var(--density-gap); }
.ap-step-row .ap-what code, .ap-mono { color: var(--ink); font-family: var(--ap-mono); font-size: var(--ap-code-size); }
.ap-step.failed > .ap-step-row .ap-what { color: var(--danger); }
.ap-step.live .ap-what { color: var(--ink); }
.ap-step.live > .ap-step-row .ap-what { display: inline-block; animation: ap-shimmer var(--ap-shimmer-duration) ease-in-out infinite; will-change: opacity; }
.ap-step-row > .ap-wait-stop { flex: 0 0 auto; margin-left: auto; }
button.ap-wait-what { min-width: 0; padding: 0; border: 0; background: transparent; color: inherit; font: inherit; text-align: left; cursor: var(--cursor-pointer); }
button.ap-wait-what:hover { color: var(--ink); }
.ap-wait-row { display: flex; flex-direction: column; width: 100%; box-sizing: border-box; margin: var(--size-2) 0 0; padding: 0; border: 0; background: transparent; container-type: inline-size; }
.ap-wait-row.ap-wait-stalled .ap-step-row { color: color-mix(in srgb, var(--status-waiting) 48%, var(--ink)); }
.ap-wait-row > .ap-step-row { flex: 0 0 auto; width: 100%; max-width: 100%; box-sizing: border-box; overflow: hidden; }
.ap-wait-toggle { display: flex; flex: 1 1 0; min-width: 0; align-items: center; gap: var(--size-5); padding: 0; border: 0; background: transparent; color: inherit; font: inherit; text-align: left; cursor: var(--cursor-pointer); }
.ap-wait-toggle:hover .ap-what, .ap-wait-toggle[aria-expanded="true"] .ap-what { color: var(--ink); }
.ap-wait-toggle > .icon-chevron { flex: 0 0 auto; width: var(--ap-icon); height: var(--ap-icon); margin-left: auto; }
.ap-wait-toggle[aria-expanded="true"] > .icon-chevron { transform: rotate(90deg); }
.ap-step.live > .ap-step-row .ap-what.ap-wait-summary, .ap-wait-summary { display: inline-flex; align-items: baseline; flex: 0 1 auto; min-width: 0; max-width: 100%; overflow: hidden; }
.ap-wait-primary { flex: 0 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ap-wait-due, .ap-wait-more { flex: 0 0 auto; white-space: pre; }
.ap-wait-row > .ap-step-row > .ap-wait-summary { flex: 1 1 0; }
.ap-wait-row > .ap-step-row > .ap-wait-stop { flex: 0 0 auto; margin: calc(var(--size-2) * -1) 0 calc(var(--size-2) * -1) auto; }
.ap-wait-row .ap-wait-events .ap-wait-stop { flex: 0 0 auto; margin-left: 0; }
.ap-wait-stop-spacer { flex: 0 0 auto; width: calc(var(--density-row-compact) - var(--density-pad-block)); height: calc(var(--density-row-compact) - var(--density-pad-block)); }
.ap-wait-row > .ap-steps { margin: var(--density-pad-block) 0 0; border: var(--rule); border-radius: var(--radius-6); background: var(--panel); overflow: hidden; }
.ap-wait-row > .ap-steps > .ap-wait-item { display: flex; align-items: center; gap: var(--density-gap); min-width: 0; width: 100%; box-sizing: border-box; padding: var(--density-pad-block) var(--density-pad-inline); font-size: var(--ap-small); color: var(--ink); }
.ap-wait-row > .ap-steps > .ap-wait-item + .ap-wait-item { border-top: var(--rule); border-top-color: color-mix(in srgb, var(--line) 65%, transparent); }
.ap-wait-item-main { display: flex; flex: 1 1 0; min-width: 0; align-items: baseline; justify-content: space-between; gap: var(--density-gap); }
.ap-wait-item-label { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--ink); }
.ap-wait-item-time { flex: 0 0 auto; color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.ap-wait-row > .ap-steps > .ap-wait-footer { display: flex; align-items: center; justify-content: flex-end; padding: var(--density-pad-block) var(--density-pad-inline); border-top: var(--rule); border-top-color: color-mix(in srgb, var(--line) 65%, transparent); }
.ap-wait-row > .ap-steps > .ap-wait-footer > .ap-wait-stop-all { padding: var(--size-2) var(--size-8); border: 0; border-radius: var(--radius-4); background: transparent; color: var(--muted); font: inherit; font-size: var(--ap-small); cursor: var(--cursor-pointer); }
.ap-wait-row > .ap-steps > .ap-wait-footer > .ap-wait-stop-all:hover:not(:disabled) { color: var(--danger); background: color-mix(in srgb, var(--danger) 8%, transparent); }
.ap-wait-row > .ap-steps > .ap-wait-footer > .ap-wait-stop-all:disabled { opacity: .5; cursor: var(--cursor-default); }
@container (max-width: 440px) {
.ap-wait-due-optional { display: none; }
.ap-wait-item-main { flex-direction: column; align-items: flex-start; gap: calc(var(--ap-gap-small) / 2); }
.ap-wait-item-label { white-space: normal; overflow-wrap: anywhere; }
}
@media (max-width: 700px), (hover: none) {
.ap-wait-row .ap-wait-events .ap-wait-stop { min-width: var(--touch-target); min-height: var(--touch-target); }
.ap-wait-row > .ap-steps > .ap-wait-footer > .ap-wait-stop-all { min-height: var(--touch-target); padding: var(--size-4) var(--size-12); }
}
.terminal-os .carry-panel { display: flex; flex-direction: column; }
.terminal-os .carry-panel-content { display: flex; flex: 1; flex-direction: column; min-height: 0; min-width: 0; margin: var(--size-8); overflow: hidden; }
.terminal-os :is(.agent-pane, .carry-panel-content) { overflow-y: auto; overscroll-behavior-y: contain; }
.terminal-os :is(.agent-pane, .carry-panel-content) > :is(.agent-terminal, .agent-work-stack) { overscroll-behavior-y: auto; }
.terminal-os :is(.agent-pane, .carry-panel-content) > .agent-terminal { min-height: calc(1lh + var(--size-8)); }
.terminal-os :is(.agent-pane, .carry-panel-content) > .agent-work-stack { min-height: calc(var(--px) * 36); }
.project-tree-row[data-sub-agent-status="Time limit ended"] .project-session-count { color: color-mix(in srgb, var(--status-waiting) 48%, var(--ink)); }
.project-tree-row[data-sub-agent-word="error"] .project-session-count { color: var(--danger); }
.ap-wait-events { margin: 0; padding: 0; list-style: none; }
.ap-wait-why { flex: 0 1 auto; min-width: 0; margin-left: auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--muted); font-size: var(--ap-small); }
@keyframes ap-shimmer { 0%, 100% { opacity: 1; } 50% { opacity: .48; } }
@media (prefers-reduced-motion: reduce) { .ap-step.live > .ap-step-row .ap-what { animation: none; will-change: auto; opacity: .75; } }
.ap-step-body { padding: var(--ap-gap-small) 0 var(--ap-gap-small) var(--size-2); }
.ap-step-body > :last-child { margin-bottom: 0; }
.ap-step-body .ap-md { color: var(--muted); font-size: var(--ap-small); }
.ap-thought { margin: var(--size-2) 0 var(--size-4) calc(var(--px) * 17); color: var(--muted); font-size: var(--ap-small); }
.ap-system-line { margin: 0 0 var(--ap-gap-small); color: var(--muted); font-size: var(--ap-meta); }
.ap-compaction { margin: var(--size-6) 0 var(--size-6) calc(var(--px) * 17); color: var(--muted); font-size: var(--ap-small); }
.ap-compaction > summary { cursor: var(--cursor-pointer); }
.ap-compaction-summary { margin: var(--size-4) 0 0; white-space: pre-wrap; overflow-wrap: anywhere; font: inherit; }
.ap-compaction-summary.missing { font-style: italic; }
.ap-turn .pane-transcript-reply { margin: 0; }
.ap-turn [data-answer-text] { white-space: pre-wrap; overflow-wrap: anywhere; }
.ap-md { overflow-wrap: anywhere; }
.ap-md > * { margin: 0 0 var(--ap-gap); }
.ap-md > :last-child { margin-bottom: 0; }
.ap-md :is(h1, h2, h3, h4, h5, h6) { margin: calc(2 * var(--ap-gap)) 0 calc(2 * var(--ap-gap-small)); color: var(--ink); font-weight: 600; line-height: 1.3; }
.ap-md h1 { font-size: var(--prose-h1); letter-spacing: -0.01em; }
.ap-md h2 { font-size: var(--prose-h2); }
.ap-md h3 { font-size: var(--prose-h3); }
.ap-md h4 { font-size: inherit; }
.ap-md h5 { font-size: var(--ap-small); }
.ap-md h6 { font-size: var(--ap-meta); }
.ap-md > :is(h1, h2, h3, h4, h5, h6):first-child { margin-top: var(--size-2); }
.ap-md strong { font-weight: 600; }
.ap-md ul { padding-left: 1.5em; }
.ap-md ol { padding-left: 2.75em; }
.ap-md li { margin: var(--ap-gap-small) 0; }
.ap-md li > :is(ul, ol) { margin: var(--ap-gap-small) 0 0; }
.ap-md li > p { margin: 0 0 var(--ap-gap-small); }
.ap-md li::marker { color: var(--muted); }
.ap-md blockquote { padding: var(--size-2) 0 var(--size-2) var(--size-12); border-left: calc(var(--px) * 3) solid var(--line); color: var(--muted); }
.ap-md hr { border: 0; border-top: var(--rule); margin: calc(2 * var(--ap-gap)) 0; }
.ap-md li.ap-task-item { list-style: none; }
.ap-md .ap-task { width: var(--size-13); height: var(--size-13); margin: 0 .5em 0 -1.4em; vertical-align: -2px; accent-color: var(--ap-link); }
.ap-md .ap-math .katex { font-size: var(--prose-math); }
.ap-md .ap-math-display { display: block; margin: var(--ap-gap) 0; overflow-x: auto; overflow-y: hidden; text-align: center; }
.ap-md .ap-math[data-math-state="pending"], .ap-md .ap-math[data-math-state="error"] { font-family: var(--ap-mono); font-size: var(--ap-small); color: var(--muted); }
.ap-md code.inline, .terminal-os .freeform-user-prompt code.inline {
padding: .1em .35em;
border-radius: var(--radius-4);
background: color-mix(in srgb, var(--ink) 9%, transparent);
color: var(--ink);
font-family: var(--ap-mono);
font-size: var(--ap-small);
overflow-wrap: anywhere;
box-decoration-break: clone;
-webkit-box-decoration-break: clone;
}
.ap-md, .ap-link { --ap-link: color-mix(in srgb, var(--status-unread) 78%, var(--ink)); }
.ap-md a, .ap-link { color: var(--ap-link); text-decoration: underline; text-decoration-color: color-mix(in srgb, var(--ap-link) 38%, transparent); text-underline-offset: var(--size-3); cursor: var(--cursor-pointer); }
.ap-md a:hover { text-decoration-color: currentColor; }
.ap-md a.ap-path { font-family: var(--ap-mono); font-size: var(--ap-small); }
.ap-md code.inline a.ap-path { font-size: inherit; }
.ap-md a.ap-ref { text-decoration: none; }
.ap-md a.ap-path .icon { display: inline-block; width: var(--ap-icon); height: var(--ap-icon); margin: 0 var(--size-3) -1px 0; }
.ap-md .ap-link-host { color: var(--muted); }
.ap-code a.ap-path .icon { display: none; }
.ap-md a.ap-ref .provider-icon { display: inline-block; width: var(--size-9); height: var(--size-9); margin: 0 var(--size-2) -1px 0; }
.ap-table-scroll {
max-width: 100%;
overflow-x: auto;
overscroll-behavior-x: contain;
scrollbar-width: thin;
background:
linear-gradient(to right, var(--panel) 40%, transparent) left / var(--size-28) 100% no-repeat local,
linear-gradient(to left, var(--panel) 40%, transparent) right / 28px 100% no-repeat local,
radial-gradient(farthest-side at 0 50%, color-mix(in srgb, var(--ink) 22%, transparent), transparent) left / 12px 100% no-repeat scroll,
radial-gradient(farthest-side at 100% 50%, color-mix(in srgb, var(--ink) 22%, transparent), transparent) right / 12px 100% no-repeat scroll;
}
.ap-final .ap-table-frame.ap-wide-frame { --ap-table-width: max(100%, min(100cqi - var(--size-32), calc(var(--px) * 1100))); width: var(--ap-table-width); max-width: none; margin-left: calc((100% - var(--ap-table-width)) / 2); }
.ap-table-scroll:focus-visible { outline: var(--line-2) solid var(--pane-focus-border); outline-offset: var(--line-2); }
.ap-table-frame { position: relative; width: fit-content; max-width: 100%; border: var(--rule); border-radius: var(--density-radius); background: var(--panel); overflow: hidden; }
.ap-table-frame[data-more]::before, .ap-table-frame[data-more]::after { content: none; position: absolute; top: 0; bottom: 0; width: calc(var(--px) * 56); pointer-events: none; }
.ap-table-frame:is([data-more="left"], [data-more="both"])::before { content: ""; left: 0; background: linear-gradient(to left, transparent, var(--ap-surface)); }
.ap-table-frame:is([data-more="right"], [data-more="both"])::after { content: ""; right: 0; background: linear-gradient(to right, transparent, var(--ap-surface)); }
.ap-table { width: 100%; border-collapse: collapse; font-size: var(--ap-small); line-height: 1.45; font-variant-numeric: tabular-nums; }
.ap-table:not(.ap-stacked) { width: auto; }
.ap-table:not(.ap-stacked) :is(th, td) { overflow-wrap: break-word; }
.ap-table code.inline { white-space: nowrap; }
.ap-table:not(.ap-stacked) :is(th, td) > span { display: inline-block; min-width: 6em; }
.ap-table th { background: color-mix(in srgb, var(--ink) 5%, var(--panel)); color: var(--ink); font-weight: 600; text-align: left; }
.ap-table th, .ap-table td { padding: var(--density-gap) calc(var(--density-pad-inline) + var(--density-pad-block)); border-bottom: var(--rule); vertical-align: top; overflow-wrap: anywhere; }
.ap-table tbody tr:last-child td { border-bottom: 0; }
.ap-table td:first-child { color: var(--ink); }
@container (max-width: 360px) {
.ap-table.ap-wide thead { display: none; }
.ap-table.ap-wide, .ap-table.ap-wide tbody, .ap-table.ap-wide tr, .ap-table.ap-wide td { display: block; width: auto; }
.ap-table.ap-wide tr { margin: 0 0 var(--size-4); padding: var(--size-4) var(--size-6); border: var(--rule); border-radius: var(--radius-6); background: var(--panel); }
.ap-table.ap-wide td { display: grid; grid-template-columns: minmax(calc(var(--px) * 64), 30%) minmax(0, 1fr); gap: var(--size-8); padding: var(--size-1) 0; border: 0; }
.ap-table.ap-wide td::before { content: attr(data-th); color: var(--muted); font-size: var(--ap-meta); padding-top: var(--size-1); }
}
.ap-table.ap-stacked thead { display: none; }
.ap-table.ap-stacked, .ap-table.ap-stacked tbody, .ap-table.ap-stacked tr, .ap-table.ap-stacked td { display: block; width: auto; }
.ap-table.ap-stacked tr { margin: 0 0 var(--size-4); padding: var(--size-4) var(--size-6); border: var(--rule); border-radius: var(--radius-6); background: var(--panel); }
.ap-table.ap-stacked td { display: grid; grid-template-columns: minmax(calc(var(--px) * 64), 30%) minmax(0, 1fr); gap: var(--size-8); padding: var(--size-1) 0; border: 0; }
.ap-table.ap-stacked td::before { content: attr(data-th); color: var(--muted); font-size: var(--ap-meta); padding-top: var(--size-1); }
.ap-code { margin: 0 0 var(--ap-gap); overflow: hidden; border: var(--rule); border-radius: var(--density-radius); background: var(--desktop); }
.ap-code-head { display: flex; align-items: center; gap: var(--density-gap); min-height: var(--density-row-compact); padding: 0 var(--density-pad-block) 0 var(--density-pad-inline); border-bottom: var(--rule); background: color-mix(in srgb, var(--ink) 3%, var(--desktop)); color: var(--muted); font-size: var(--ap-meta); }
.ap-code-head .ap-code-name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ap-code-head .ap-code-actions { display: flex; margin-left: auto; gap: var(--size-2); }
.ap-code pre {
margin: 0;
padding: var(--density-pad-block) var(--density-pad-inline) var(--density-gap) 0;
overflow: hidden;
font-family: var(--ap-mono);
font-size: var(--ap-code-size);
line-height: 1.5;
tab-size: 2;
counter-reset: ap-line;
}
.ap-code .l {
display: block;
position: relative;
padding-left: calc(1ch + (var(--i, 0) + 2) * 1ch);
text-indent: calc((var(--i, 0) + 2) * -1ch);
white-space: pre-wrap;
overflow-wrap: anywhere;
}
.ap-code.numbered .l { counter-increment: ap-line; padding-left: calc(5.5ch + (var(--i, 0) + 2) * 1ch); }
.ap-code.numbered .l::before {
content: counter(ap-line);
position: absolute;
left: 0;
width: 3.5ch;
padding-right: 1ch;
border-right: var(--rule);
color: var(--muted);
opacity: .75;
text-align: right;
text-indent: 0;
user-select: none;
}
.ap-code-more { display: block; width: 100%; padding: var(--density-pad-block) var(--density-pad-inline); border: 0; border-top: var(--rule); background: color-mix(in srgb, var(--ink) 3%, var(--desktop)); color: var(--muted); cursor: var(--cursor-pointer); font: inherit; font-size: var(--ap-meta); font-weight: 600; text-align: left; }
.ap-code-more.top { border-top: 0; border-bottom: var(--rule); }
.ap-code pre { position: relative; }
.ap-code.clipped-top pre::after { content: ""; position: absolute; inset: 0 0 auto; height: var(--size-24); pointer-events: none; background: linear-gradient(var(--ap-surface), transparent); }
.ap-code-more:hover { background: var(--surface-hover); color: var(--ink); }
.ap-code.clipped pre::after { content: ""; position: absolute; inset: auto 0 0; height: var(--size-24); pointer-events: none; background: linear-gradient(transparent, var(--desktop)); }
.terminal-os .ap a { color: var(--pane-link); }
.ap-code .k { color: var(--pane-keyword); }
.ap-code .s { color: var(--pane-string); }
.ap-code .c { color: var(--pane-comment); }
.ap-code .n { color: var(--pane-number); }
.ap-code .t { color: var(--pane-type); }
.ap-code .e { color: var(--pane-removed); }
.ap-code .d { color: var(--pane-comment); }
.ap-code.diff .l.add { color: var(--pane-added); background: linear-gradient(90deg, var(--pane-added) var(--line-2), transparent var(--line-2)), color-mix(in srgb, var(--pane-added) 15%, transparent); }
.ap-code.diff .l.del { color: var(--pane-removed); background: linear-gradient(90deg, var(--pane-removed) var(--line-2), transparent var(--line-2)), color-mix(in srgb, var(--pane-removed) 14%, transparent); }
.ap-code.diff .l.hunk { background: color-mix(in srgb, var(--ink) 4%, transparent); color: var(--muted); }
.ap-code.diff pre { padding: 0; }
.ap-code.diff .l { padding-block: var(--size-2); padding-right: var(--density-pad-inline); }
.ap-code.term .m { color: var(--pane-ansi-magenta); }
.ap-code.term .cy { color: var(--pane-ansi-cyan); }
.ap-code.term .w { color: var(--pane-ansi-white); }
.ap-code.term { background: var(--pane-terminal-surface); }
.ap-code.bare { border: 0; border-radius: 0; background: transparent; }
.ap-code.bare pre { padding-top: 0; }
.ap-code.term .g { color: var(--pane-ansi-green); }
.ap-code.term .r { color: var(--pane-ansi-red); }
.ap-code.term .y { color: var(--pane-ansi-yellow); }
.ap-code.term .b { color: var(--pane-ansi-blue); }
.ap-code.term .dim { color: var(--pane-ansi-black); }
.ap-figure { margin: var(--ap-gap) 0; }
.ap-figure img { display: block; max-width: 100%; height: auto; cursor: var(--cursor-zoom-in); }
.ap-figure figcaption { margin-top: var(--ap-gap-small); color: var(--muted); font-size: var(--ap-meta); }
.ap-ask-copy { display: -webkit-box; width: 100%; margin: 0 0 var(--size-6); padding: 0; overflow: hidden; border: 0; background: none; color: var(--ink); cursor: var(--cursor-pointer); font: inherit; font-size: var(--ap-small); line-height: 1.4; text-align: left; overflow-wrap: anywhere; -webkit-box-orient: vertical; -webkit-line-clamp: 4; }
.ap-ask-copy:hover { text-decoration: underline; }
.app-confirm-input { max-height: calc(var(--px) * 160); margin: 0 0 var(--size-8); padding: var(--size-5) var(--size-7); overflow: auto; border: var(--rule); border-radius: var(--radius-5); background: var(--desktop); font-family: var(--ap-mono); font-size: var(--ap-code-size); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; cursor: var(--cursor-text); }
.app-confirm-technical { margin: var(--density-gap) 0 0; }
.app-confirm-technical > summary { color: var(--muted); margin-bottom: var(--density-pad-block); }
.pay-rows { margin: 0 0 var(--size-8); display: grid; gap: var(--size-2); cursor: var(--cursor-default); }
.pay-rows:hover, .pay-note:hover { text-decoration: none; }
.pay-rows > div { display: grid; grid-template-columns: calc(var(--px) * 130) minmax(0, 1fr); gap: var(--size-8); }
.pay-rows dt { color: var(--muted); }
.pay-rows dd { margin: 0; overflow-wrap: anywhere; }
.pay-note { margin: var(--size-6) 0 0; color: var(--muted); cursor: var(--cursor-default); }
.ap-ask-text { margin: 0 0 var(--size-6); color: var(--ink); font-size: var(--ap-small); line-height: 1.4; overflow-wrap: anywhere; white-space: pre-wrap; }
.ap-plan { margin: var(--ap-gap) 0; padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 1.75); border: var(--line-1) solid color-mix(in srgb, var(--pane-focus-border) 34%, var(--line)); border-radius: var(--density-radius); background: color-mix(in srgb, var(--pane-focus-border) 6%, var(--panel)); }
.ap-plan > .ap-md { margin-bottom: var(--ap-gap); }
.ap-actions { display: flex; flex-wrap: wrap; gap: var(--density-gap); align-items: center; }
.ap-btn { display: inline-flex; align-items: center; height: var(--density-row-compact); padding: 0 calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--rule); border-color: color-mix(in srgb, var(--line) 86%, var(--ink)); border-radius: var(--density-radius); background: var(--panel); color: var(--ink); cursor: var(--cursor-pointer); font: inherit; font-size: var(--ap-meta); font-weight: 600; }
.ap-btn:hover { background: var(--surface-hover); }
.ap-btn.primary { border-color: var(--action-fill); background: var(--action-fill); color: var(--action-label); }
.ap-btn.primary:hover:not(:disabled) { opacity: .9; background: var(--action-fill); }
.ap-btn.danger { color: var(--danger); border-color: color-mix(in srgb, var(--danger) 36%, var(--line)); }
.ap-btn.danger:hover:not(:disabled) { background: color-mix(in srgb, var(--danger) 10%, transparent); }
.ap-btn:disabled { cursor: var(--cursor-default); opacity: 0.5; }
.ap-queue-notice { display: flex; width: fit-content; max-width: min(85%, calc(var(--px) * 640)); min-width: 0; align-items: flex-start; gap: var(--size-7); margin: 0 0 var(--size-6) auto; padding: var(--size-2) 0 var(--size-4); color: var(--muted); font-size: var(--ap-meta); line-height: 1.3; }
.ap-info > .ap-queue-notice { margin-bottom: 0; }
.ap-queue-notice .icon, .terminal-os .ap-queue-notice .icon { width: var(--ap-icon); height: var(--ap-icon); flex: 0 0 auto; margin-top: var(--size-1); }
.ap-queue-notice p { margin: 0; min-width: 0; overflow-wrap: anywhere; }
.pane-work-status { display: grid; align-items: center; grid-template-columns: auto minmax(0, 1fr) auto; gap: var(--density-gap); padding: calc(var(--density-pad-block) * 1.5) calc(var(--density-pad-inline) + var(--density-pad-block)); }
.work-goal-reason { color: var(--muted); }
.pane-operation-status[role="alert"], .pane-transcript-progress[role="alert"] { color: var(--danger); }
.terminal-os .agent-pane .pane-transcript-progress[data-room-open-error] { border-top: 0; padding: var(--size-4) 0; }
.ap-error-final { margin: var(--ap-gap) 0; padding: calc(var(--density-gap) * 1.25) calc(var(--density-gap) * 1.5); border: var(--line-1) solid color-mix(in srgb, var(--danger) 36%, var(--line)); border-radius: var(--density-radius); background: color-mix(in srgb, var(--danger) 6%, var(--panel)); font-size: var(--ap-small); }
.ap-error-final p { margin: 0 0 var(--size-6); overflow-wrap: anywhere; }
.ap-error-final > :last-child { margin-bottom: 0; }
.ap-error-final[data-usage-limit-card] { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: var(--density-gap) calc(var(--density-gap) * 1.5); }
.ap-error-final[data-usage-limit-card] > .ap-usage-copy { flex: 1 1 calc(var(--px) * 180); min-width: 0; margin: 0; }
.ap-error-final[data-usage-limit-card] > .ap-usage-actions { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--density-gap); flex: 0 0 auto; max-width: 100%; margin-left: auto; }
.terminal-os .agent-pane .ap-error-final[data-usage-limit-card] .ap-btn:not(.primary, .danger) { color: var(--ink); }
@container (max-width: 440px) {
  .ap-error-final[data-usage-limit-card] > .ap-usage-actions[data-usage-choices="multi"] { flex: 1 1 100%; width: 100%; margin-left: 0; flex-direction: column; align-items: stretch; }
  .ap-error-final[data-usage-limit-card] > .ap-usage-actions[data-usage-choices="multi"] .ap-btn { width: 100%; justify-content: center; text-align: center; white-space: normal; }
}
@media (max-width: 700px), (hover: none) {
  .ap-error-final[data-usage-limit-card] > .ap-usage-actions .ap-btn { min-height: var(--touch-target); height: auto; padding-inline: var(--size-16); }
}
.ap-error-final code.inline { padding: .1em .35em; border-radius: var(--radius-4); background: color-mix(in srgb, var(--ink) 9%, transparent); font-family: var(--ap-mono); font-size: var(--ap-small); }
.ap-error-final .ap-why { color: var(--muted); font-size: var(--ap-meta); }
.agent-terminal.ap.ap-column > :not(.ap-jump, .ap-clock) { max-width: calc(var(--px) * 760); margin-inline: auto; }
.agent-terminal.ap.ap-column > :is(.ap-turn, .ap-wait-row) { max-width: none; padding-inline: max(0px, calc((100cqi - calc(var(--px) * 760)) / 2)); }
.ap-reserve { pointer-events: none; }
.terminal-os .agent-terminal.ap[data-scrolled]::before { content: ""; display: block; position: sticky; top: calc(-1 * var(--density-pad-block)); z-index: var(--z-raised); height: 1.25em; margin-bottom: -1.25em; pointer-events: none; background: linear-gradient(to bottom, var(--ap-surface) 16%, transparent); }
.ap-jump {
position: sticky;
bottom: var(--size-10);
z-index: var(--z-lifted);
display: grid;
width: var(--size-30);
height: var(--size-30);
margin: -30px max(0px, calc((100% - calc(var(--px) * 760)) / 2 - calc(var(--px) * 38))) 0 auto;
place-items: center;
border: var(--rule);
border-radius: 50%;
background: var(--panel);
box-shadow: var(--window-shadow);
color: var(--ink);
cursor: var(--cursor-pointer);
opacity: 0;
transform: translateY(var(--size-4));
transition: opacity var(--motion-120) ease, transform var(--motion-120) cubic-bezier(.2, 0, 0, 1);
pointer-events: none;
}
.ap-jump.shown { opacity: 1; transform: none; pointer-events: auto; }
.ap-jump .icon { width: var(--size-14); height: var(--size-14); }
.ap-jump-up .icon { transform: rotate(180deg); }
.ap-jump:not(.ap-jump-up).shown ~ .ap-jump-up.shown { transform: translateY(-36px); }
.ap-jump.fresh::after { content: ""; position: absolute; top: var(--size-1); right: var(--size-1); width: var(--size-5); height: var(--size-5); border-radius: 50%; background: var(--status-unread); }
.agent-work-item.ap-enter, .pane-work-status.ap-enter { animation: ap-row-in calc(var(--ms) * 180) cubic-bezier(.2, 0, 0, 1) both; }
.agent-work-item.ap-leave, .pane-work-status.ap-leave { animation: ap-row-out calc(var(--ms) * 150) ease-in both; }
@keyframes ap-row-in { from { opacity: 0; transform: translateY(var(--size-6)); } }
@keyframes ap-row-out { to { opacity: 0; transform: translateY(-4px); } }
.agent-work-item .work-when { min-width: 3ch; color: var(--muted); font-size: var(--ap-small); font-variant-numeric: tabular-nums; text-align: right; }
.agent-work-item.stopped .work-copy span { color: var(--muted); }
.terminal-os .ap { --pane-prompt-surface: color-mix(in srgb, var(--panel) 88%, var(--accent-soft)); }
.terminal-os .agent-terminal.ap { --ap-surface: var(--pane-terminal-surface); }
.terminal-os :not(.strip-pane) > .agent-pane.pane-active .agent-terminal.ap { --ap-surface: var(--pane-active-surface); }
/* In a Room only what shows this colour gets the chosen pane's: every element inherits a variable of the conversation, so setting it there styles the whole conversation again at each switch. */
.terminal-os .strip-pane > .agent-pane.pane-active :is(.ap-clock, .pane-transcript-prompt),
.terminal-os .strip-pane > .agent-pane.pane-active .agent-terminal.ap::before,
.terminal-os .strip-pane > .agent-pane.pane-active .ap-table-frame::before,
.terminal-os .strip-pane > .agent-pane.pane-active .ap-table-frame::after,
.terminal-os .strip-pane > .agent-pane.pane-active .ap-code pre::after { --ap-surface: var(--pane-active-surface); }
.terminal-os .ap-turn { min-width: 0; }
.terminal-os .ap-info, .terminal-os [data-turn-prompt], .terminal-os .ap-reserve, .terminal-os .ap-skeleton { overflow-anchor: none; }
.terminal-os .ap-turn .pane-transcript-prompt { width: fit-content; max-width: min(85%, calc(var(--px) * 640)); margin-left: auto; padding: calc(var(--density-gap) + var(--density-pad-block) / 2) calc(var(--density-pad-inline) + var(--density-pad-block)); border: var(--line-1) solid color-mix(in srgb, var(--ink) 10%, transparent); border-radius: calc(var(--density-radius) + var(--density-pad-block)); background: color-mix(in srgb, var(--ink) 7%, var(--ap-surface)); color: var(--ink); }
.terminal-os .ap-entry .pane-transcript-prompt { margin-block: var(--size-6); }
.terminal-os .pane-transcript-prompt .freeform-user-prompt { margin: 0; border: 0; padding: 0; background: transparent; box-shadow: none; color: inherit; line-height: 1.5; }
.terminal-os .pane-transcript-prompt .freeform-user-prompt p { line-height: 1.5; }
.terminal-os .pane-transcript-prompt > [data-entry-key] { flex: 1; min-width: 0; }
.terminal-os .pane-transcript-prompt p { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
.terminal-os .ap .pane-transcript-reply, .terminal-os .ap .ap-md { color: var(--ink); }
.terminal-os .ap-entry.ap-final > div { overflow: visible; }
.terminal-os .ap-entry.ap-final .freeform-message { margin: 0; }
.terminal-os .ap-entry.ap-final { margin-top: var(--ap-gap); }
.terminal-os .ap-entry.ap-final .pane-transcript-reply > .ap-md { font-size: var(--ap-text); }
.terminal-os .ap-turn[data-turn-outcome="cancelled"] > .ap-final .ap-md:not(.ap-ends-block) > :is(p, h1, h2, h3, h4, h5, h6):last-child::after, .terminal-os .ap-turn[data-turn-outcome="cancelled"] > .ap-final .ap-md:not(.ap-ends-block) > :is(ul, ol):last-child > li:last-child::after, .terminal-os .ap-turn[data-turn-outcome="cancelled"] > .ap-final .ap-md.ap-ends-block::after { content: "… Stopped"; margin-left: .25em; color: var(--muted); font-size: var(--ap-meta); font-weight: 400; white-space: nowrap; }
.terminal-os .ap-turn[data-turn-outcome="cancelled"] > .ap-final .ap-md.ap-ends-block::after { content: "Stopped"; display: block; margin: var(--size-6) 0 0; }
.terminal-os .ap-entry.ap-work .pane-transcript-reply > .ap-md { color: var(--muted); }
.terminal-os .ap-entry { min-width: 0; }
.terminal-os .ap-entry > div { min-width: 0; }
.terminal-os .ap-entry [data-entry-key] { overflow-wrap: anywhere; }
.terminal-os .ap .freeform-markdown { font-size: var(--ap-text); }
.terminal-os .ap .ap-code code, .terminal-os .ap .ap-code pre { font-family: var(--ap-mono) !important; }
.terminal-os .ap .ap-code .l { min-height: 1.5em; }
.terminal-os .ap .ap-code-head .work-icon-action .icon { width: var(--ap-icon); height: var(--ap-icon); }
.terminal-os .ap .ap-table.ap-stacked { table-layout: fixed; }
.terminal-os .ap .ap-step-row { width: 100%; color: var(--muted); text-align: left; }
.terminal-os .ap .ap-step.live > .ap-step-row { color: var(--ink); }
@media (prefers-reduced-motion: reduce) { .ap-jump, .ap-nav { transition: none; } .ap-skeleton { animation: deferred-placeholder-reveal calc(var(--ms) * 1) linear calc(var(--ms) * 300) both; } .agent-work-item.ap-enter, .agent-work-item.ap-leave, .pane-work-status.ap-enter, .pane-work-status.ap-leave { animation: none; } }
.terminal-os .ap-figure { display: block; min-width: 0; }
.terminal-os .ap-thumbnail { display: block; width: fit-content; max-width: 100%; padding: 0; border: 0; border-radius: 0; background: none; box-shadow: none; color: var(--muted); font: inherit; cursor: var(--cursor-pointer); }
.terminal-os .ap-thumbnail img { display: block; width: auto; height: auto; max-width: 100%; max-height: min(calc(var(--px) * 480), 60vh); border: 0; border-radius: var(--radius-6); background: none; }
.terminal-os .ap-image-loading { width: min(100%, calc(var(--px) * 320)); aspect-ratio: 16 / 10; border-radius: var(--radius-6); background: color-mix(in srgb, var(--ink) 6%, transparent); animation: ap-breathe calc(var(--ms) * 1600) ease-in-out infinite; }
.terminal-os .ap-image-unavailable { display: flex; width: fit-content; max-width: 100%; align-items: flex-start; gap: var(--size-8); margin: 0 0 var(--ap-gap); padding: var(--size-8) var(--size-10); border: var(--rule); border-radius: var(--radius-6); background: color-mix(in srgb, var(--ink) 4%, transparent); color: var(--muted); font-size: var(--ap-small); line-height: 1.45; }
.terminal-os .ap-image-unavailable .icon { width: var(--size-16); height: var(--size-16); flex: 0 0 auto; margin-top: var(--size-1); }
.terminal-os .ap-image-unavailable b { color: var(--ink); font-weight: 600; }
.terminal-os .ap-turn > .ap-prompt-images { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--size-6); margin-top: var(--size-6); }
.terminal-os .ap-prompt-images .ap-figure { margin: 0; }
.terminal-os .ap-prompt-images .ap-thumbnail { width: calc(var(--px) * 160); height: calc(var(--px) * 120); aspect-ratio: auto; border-radius: var(--radius-8); overflow: hidden; }
.terminal-os .ap-prompt-images .ap-thumbnail img { width: 100%; height: 100%; max-height: none; object-fit: cover; border-radius: 0; }
.terminal-os .ap-figure.drawn .ap-thumbnail { width: 100%; }
.terminal-os .ap-figure.drawn .ap-thumbnail img { width: 100%; max-width: 100%; max-height: min(calc(var(--px) * 560), 70vh); object-fit: contain; object-position: left top; }
.terminal-os .ap-visual iframe { display: block; width: 100%; border: 0; background: transparent; }
.terminal-os .ap-image-caption { display: block; margin-top: var(--size-2); color: var(--muted); font-size: var(--ap-meta); }
.terminal-os .ap-image-preview { width: min(calc(var(--px) * 1100), calc(100vw - var(--size-48))); max-width: calc(100vw - var(--size-48)); }
.terminal-os .ap-preview-actions { display: flex; align-items: center; gap: var(--size-6); margin-left: auto; flex-shrink: 0; font-size: var(--ap-meta); }
.terminal-os .ap-preview-actions button:not(.window-action, .button-secondary, .button-inverted, .button-danger, .button-ghost) { border: var(--rule); border-radius: var(--radius-5); background: var(--panel); color: var(--ink); font: inherit; padding: var(--size-3) var(--size-6); cursor: var(--cursor-pointer); }
.terminal-os .ap-preview-actions .icon { width: var(--ap-icon); height: var(--ap-icon); }
.terminal-os .ap-preview-body { display: grid; place-items: center; height: min(75vh, calc(var(--px) * 900)); overflow: auto; background: var(--desktop); }
.terminal-os .ap-preview-body img { display: block; max-width: 100%; max-height: 100%; object-fit: contain; }
.terminal-os .ap-preview-body.actual { place-items: safe center; }
.terminal-os .ap-preview-body.actual img { max-width: none; max-height: none; }
`
