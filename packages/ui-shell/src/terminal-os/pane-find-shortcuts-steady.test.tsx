// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import React, { act } from "react"
import { createRoot } from "react-dom/client"
import { renderToStaticMarkup } from "react-dom/server"
import { defaultShortcutBindings } from "@chariox/terminal-os-model"
import { overviewStyles } from "./overview-styles.js"
import { PaneFind } from "./pane-find.js"
import { ShortcutHelp } from "./shortcut-help.js"

Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true })

test("PaneFind keeps the match-count slot mounted when empty so typing does not shrink the input", () => {
  const html = renderToStaticMarkup(
    React.createElement(PaneFind, {
      scroll: { current: null },
      request: 1,
      close: () => {},
    }),
  )
  assert.match(
    html,
    /<span class="pane-find-count"[^>]*aria-hidden="true"[^>]*><\/span>/,
    "PaneFind must keep .pane-find-count mounted (and aria-hidden) when query is empty so typing does not resize the input",
  )
})

test("Shortcut sheet keeps a fixed height while filtering, renders an empty-search line with the footer intact, and uses a compact steady key column", async t => {
  assert.match(
    overviewStyles,
    /\.terminal-os \.shortcut-sheet:not\(\[data-phone-sheet\]\)\s*\{[^}]*height:\s*min\(calc\(var\(--room-panel-w\) \* 3\.2\), 78vh\);/,
    ".terminal-os .shortcut-sheet:not([data-phone-sheet]) must hold a fixed desktop height so filtering shortcuts does not collapse the modal or jump its footer",
  )
  assert.match(
    overviewStyles,
    /\.terminal-os \.key-binding\s*\{[^}]*min-width:\s*max\(calc\(var\(--prompt-h\) \+ var\(--text-fade-width\)\), calc\(11ch \+ var\(--density-pad-inline\) \* 2 \+ var\(--px\) \* 4\)\);/,
    ".terminal-os .key-binding must reserve compact width for the capture prompt in monospace on desktop",
  )
  const phoneBlock = overviewStyles.match(/@media \(max-width: 700px\) \{([\s\S]*)/)?.[1] ?? ""
  assert.match(
    phoneBlock,
    /\.terminal-os \.shortcut-sheet \.key-binding\s*\{[^}]*min-width:\s*calc\(var\(--px\) \* 116\);[^}]*max-width:\s*calc\(var\(--px\) \* 116\);/,
    "phone .shortcut-sheet .key-binding must keep a compact 116px steady column so shortcut names stay readable and rebinding never shifts rows",
  )

  document.body.innerHTML = '<div class="terminal-os"><div class="shell"><div id="mount"></div></div></div>'
  const root = createRoot(document.getElementById("mount")!)
  t.after(async () => {
    await act(async () => root.unmount())
    document.body.innerHTML = ""
  })

  await act(async () => {
    root.render(
      React.createElement(ShortcutHelp, {
        shortcuts: { bindings: defaultShortcutBindings("linux"), rebind: () => ({ rebound: true as const }) },
        initialQuery: "",
        onCapture: () => {},
        onClose: () => {},
      }),
    )
  })
  const firstBinding = document.querySelector<HTMLButtonElement>('.shortcut-sheet [data-action="change-shortcut"]')
  assert.ok(firstBinding, "shortcut key-binding button must render")
  await act(async () => { firstBinding.click() })
  assert.equal(firstBinding.textContent?.trim(), "Press keys…", "capture prompt must use compact 'Press keys…' copy so buttons stay narrow and steady")

  await act(async () => {
    root.render(
      React.createElement(ShortcutHelp, {
        shortcuts: { bindings: defaultShortcutBindings("linux"), rebind: () => ({ rebound: true as const }) },
        initialQuery: "zzzz-no-match",
        onCapture: () => {},
        onClose: () => {},
      }),
    )
  })
  assert.equal(
    document.querySelector('.shortcut-list [data-empty="search"]')?.textContent?.trim(),
    "No matching shortcuts.",
    "empty shortcut filter must show 'No matching shortcuts.'",
  )
  assert.match(
    document.querySelector(".shortcut-help")?.textContent ?? "",
    /Select a key binding/,
    "footer help line must remain rendered when filter has no matches",
  )
})
