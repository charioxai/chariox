// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// (PANE-09): rich Markdown content in agent panes. The
// transcript container is `white-space: pre-wrap`; rendered Markdown carries its
// own block structure, so whitespace is normal inside it and preserved only in
// code frames.
export const freeformMarkdownStyles = `
.freeform-markdown {display: block;min-width: 0;white-space: normal;line-height: 1.45;}
.freeform-markdown > * {margin-top: 0.55em;margin-bottom: 0;}
.freeform-markdown li > :where(blockquote, details, div, figure, h1, h2, h3, h4, h5, h6, hr, ol, p, pre, table, ul),
.freeform-markdown blockquote > :where(blockquote, details, div, figure, h1, h2, h3, h4, h5, h6, hr, ol, p, pre, table, ul) {margin-top: 0.55em;}
.freeform-markdown > :where(:first-child),
.freeform-markdown li > :where(:first-child),
.freeform-markdown blockquote > :where(:first-child) {margin-top: 0;}
.freeform-markdown p {line-height: 1.45;}
.freeform-markdown h1,
.freeform-markdown h2,
.freeform-markdown h3,
.freeform-markdown h4,
.freeform-markdown h5,
.freeform-markdown h6 {margin-bottom: 0;color: var(--text);font-weight: 700;line-height: 1.25;}
.freeform-markdown h1 { font-size: var(--prose-h1); }
.freeform-markdown h2 { font-size: var(--prose-h2); }
.freeform-markdown h3 { font-size: var(--prose-h3); }
.freeform-markdown h4,
.freeform-markdown h5,
.freeform-markdown h6 { font-size: inherit; color: color-mix(in srgb, var(--text) 82%, var(--muted)); }
.freeform-markdown > :is(h1, h2, h3, h4, h5, h6) + :where(blockquote, details, div, figure, h1, h2, h3, h4, h5, h6, hr, ol, p, pre, table, ul) {margin-top: 0.35em;}
.freeform-markdown ul {margin: 0;padding-left: 1.5em;}
.freeform-markdown ol {margin: 0;padding-left: 2.75em;}
.freeform-markdown li + li {margin-top: 0.15em;}
.freeform-markdown li > ul,
.freeform-markdown li > ol {margin-top: 0.15em;}
.freeform-markdown li::marker {color: var(--muted);}
.freeform-markdown .freeform-md-task-list {padding-left: 0.2em;list-style: none;}
.freeform-markdown .freeform-md-task-item {list-style: none;}
.freeform-md-task {display: inline-block;position: relative;width: 0.95em;height: 0.95em;margin-right: 0.5em;border: var(--px) solid color-mix(in srgb, var(--muted) 72%, transparent);border-radius: var(--size-3);vertical-align: -0.14em;}
.freeform-md-task[data-checked="true"] {border-color: var(--accent);background: var(--accent);}
.freeform-md-task[data-checked="true"]::after {content: "";position: absolute;left: 30%;top: 8%;width: 28%;height: 56%;border: solid var(--on-accent);border-width: 0 var(--density-pad-block) var(--density-pad-block) 0;transform: rotate(45deg);}
.freeform-markdown blockquote {margin-left: 0;margin-right: 0;border-left: calc(var(--px)*3) solid var(--line);padding-left: 0.75em;color: var(--muted);}
.freeform-markdown hr {height: 0;border: 0;border-top: var(--px) solid var(--line);}
.freeform-md-link {color: inherit;text-decoration: underline;text-decoration-color: color-mix(in srgb, var(--accent) 55%, transparent);text-underline-offset: var(--density-pad-block);overflow-wrap: anywhere;}
.freeform-md-link:hover {text-decoration-color: currentColor;}
.freeform-md-link:focus-visible {outline: var(--px) solid color-mix(in srgb, var(--accent) 58%, transparent);outline-offset: calc(var(--px)*2);}
.freeform-md-link::after {content: "\\2197";margin-left: 0.12em;color: var(--muted);font-size: var(--ui-text-small);}
.freeform-md-link-inert {text-decoration: underline dotted;text-decoration-color: var(--muted);}
.freeform-markdown del,
.freeform-markdown s {color: var(--muted);}
.freeform-md-image {display: inline-flex;flex-direction: column;align-items: flex-start;gap: var(--ap-gap-small);max-width: 100%;vertical-align: top;}
.freeform-md-img {display: block;width: auto;height: auto;max-width: min(100%, calc(var(--px)*520));max-height: calc(var(--px)*360);object-fit: contain;border: var(--rule);border-radius: var(--size-3);background: color-mix(in srgb, var(--surface-selected) 60%, transparent);cursor: var(--cursor-zoom-in);}
.freeform-md-image[data-md-image-expanded="true"] .freeform-md-img {max-width: 100%;max-height: none;cursor: var(--cursor-pointer);}
.freeform-md-image-card {display: inline-flex;flex-wrap: wrap;align-items: baseline;gap: var(--density-pad-block) var(--ap-kind);max-width: 100%;border: var(--px) dashed var(--line);border-radius: var(--size-3);padding: var(--ap-gap-small) var(--density-gap);color: var(--muted);}
.freeform-md-image[data-md-image-state="loaded"] .freeform-md-image-card {border: 0;padding: 0;font-size: var(--ui-text-small);}
.freeform-md-image-alt {color: var(--text);}
.freeform-md-image-alt::before {content: "image ";color: var(--muted);}
.freeform-md-image-meta,
.freeform-md-image-status {color: var(--muted);overflow-wrap: anywhere;}
.freeform-md-image-actions {display: inline-flex;gap: var(--density-gap);}
.freeform-md-image-load {border: var(--px) solid var(--line);border-radius: var(--size-3);padding: 0 var(--density-radius);color: var(--text);background: transparent;font: inherit;cursor: var(--cursor-pointer);}
.freeform-md-image-load:hover {border-color: var(--accent);}
.freeform-md-copy {border: 0;border-radius: var(--size-3);padding: 0 var(--ap-gap-small);color: var(--muted);background: transparent;font: inherit;font-size: var(--ui-text-small);line-height: 1.5;text-transform: lowercase;cursor: var(--cursor-pointer);opacity: 0;transition: opacity var(--desk-slide-duration), color var(--desk-slide-duration);}
.freeform-terminal-code:hover .freeform-md-copy,
.freeform-md-table:hover .freeform-md-copy,
.freeform-md-copy:focus-visible {opacity: 1;}
.freeform-md-copy:hover {color: var(--text);}
.freeform-terminal-code figcaption {display: flex;justify-content: flex-end;align-items: center;gap: var(--density-radius);}
.freeform-md-table {width: max-content;max-width: 100%;min-width: 0;}
.freeform-md-table-bar {display: flex;justify-content: flex-end;}
.freeform-md-table-scroll {max-width: 100%;overflow-x: auto;border: var(--px) solid var(--line);border-radius: var(--size-3);scrollbar-width: thin;}
.freeform-md-table table {border-collapse: collapse;font-variant-numeric: tabular-nums;}
.freeform-md-table th,
.freeform-md-table td {border: var(--rule);padding: calc(var(--px)*3) var(--ap-chrome-small);text-align: left;vertical-align: top;white-space: nowrap;}
.freeform-md-table tr > :first-child { border-left: 0; }
.freeform-md-table tr > :last-child { border-right: 0; }
.freeform-md-table thead tr:first-child > * { border-top: 0; }
.freeform-md-table tbody tr:last-child > * { border-bottom: 0; }
.freeform-md-table th {color: var(--text);background: color-mix(in srgb, var(--surface-selected) 80%, transparent);font-weight: 700;}
.freeform-md-table tbody tr:nth-child(even) {background: color-mix(in srgb, var(--surface-selected) 38%, transparent);}
.freeform-md-math[data-math-state="pending"],
.freeform-md-math[data-math-state="error"] {color: var(--muted);font-family: var(--ui-font);}
.freeform-md-math-display {display: block;max-width: 100%;overflow-x: auto;overflow-y: hidden;scrollbar-width: thin;}
.freeform-md-math .katex {font-size: var(--prose-math);}
.freeform-md-math-display .katex-display {margin: 0.25em 0;text-align: left;}
.freeform-md-math-display .katex-display > .katex {text-align: left;}
.freeform-diff {display: flex;flex-direction: column;min-width: 0;max-width: 100%;white-space: normal;}
.freeform-diff-header,
.freeform-diff-file {color: var(--text);line-height: 1.45;overflow-wrap: anywhere;}
.freeform-diff-header {padding: var(--density-pad-block) var(--ap-gap-small);}
.freeform-diff-verb {font-weight: 700;}
.freeform-diff-file {padding: var(--density-pad-block) var(--ap-gap-small) 0;color: color-mix(in srgb, var(--text) 86%, var(--muted));}
.freeform-diff-file::before {content: "\\2514  ";color: var(--muted);}
.freeform-diff-stat {color: var(--muted);}
.freeform-diff-add {color: var(--pane-added);}
.freeform-diff-del {color: var(--danger);}
.freeform-diff-lines {display: grid;grid-template-columns: max-content max-content max-content;min-width: 0;max-width: 100%;overflow-x: auto;padding: var(--density-pad-block) 0 var(--ap-gap-small);scrollbar-width: thin;line-height: 1.35;}
.freeform-diff-row {display: contents;}
.freeform-diff-overflow {color: var(--muted);}
.freeform-diff-overflow > summary {cursor: var(--cursor-pointer);}
.freeform-diff-overflow > pre {max-width: 100%;overflow-x: auto;color: var(--text);scrollbar-width: thin;}
.freeform-diff-row > span {padding: 0 var(--ap-gap-small);white-space: pre;}
.freeform-diff-ln {color: var(--muted);text-align: right;user-select: none;}
.freeform-diff-sign {padding-right: 0;user-select: none;}
.freeform-diff-row[data-kind="added"] > span {color: var(--pane-added);background: color-mix(in srgb, var(--pane-added) 22%, transparent);}
.freeform-diff-row[data-kind="removed"] > span {color: var(--danger);background: color-mix(in srgb, var(--pane-removed) 22%, transparent);}
.freeform-diff-row[data-kind] > .freeform-diff-ln {color: var(--muted);}
.freeform-diff-gap,
.freeform-diff-meta {grid-column: 1 / -1;padding: 0 var(--ap-gap-small);color: var(--muted);}
.freeform-diff-meta {font-style: italic;}
.freeform-diff-figure > figcaption {position: absolute;top: var(--density-pad-block);right: var(--density-pad-block);padding: 0;}
.freeform-diff-figure .freeform-diff-header {padding-right: calc(var(--px)*48);}
.freeform-diff-figure > .freeform-diff {border-top: var(--px) solid color-mix(in srgb, var(--line) 62%, transparent);}
.freeform-tool-patch .freeform-diff {border: var(--rule);border-radius: var(--ap-gap-small);background: color-mix(in srgb, var(--page) 88%, var(--panel) 12%);}
.freeform-terminal-code code span {color: var(--hd, inherit);}
:root[data-theme="light"] .freeform-terminal-code:not(.app-shell[data-shell="terminal"] *) {background: color-mix(in srgb, var(--surface-selected) 72%, var(--panel));}
:root[data-theme="light"] .freeform-terminal-code:not(.app-shell[data-shell="terminal"] *) code span {color: var(--hl, inherit);}
@media (prefers-color-scheme: light) {:root:not([data-theme]) .freeform-terminal-code:not(.app-shell[data-shell="terminal"] *) {background: color-mix(in srgb, var(--surface-selected) 72%, var(--panel));}
:root:not([data-theme]) .freeform-terminal-code:not(.app-shell[data-shell="terminal"] *) code span {color: var(--hl, inherit);}}`
