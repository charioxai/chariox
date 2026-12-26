// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import "./test-dom.js"
import assert from "node:assert/strict"
import test from "node:test"
import { act } from "react"
import { createRoot } from "react-dom/client"

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

import { findStableMarkdownSplit, hasMarkdownRefDef } from "./streaming-markdown.js"
import { PaneMarkdown, PaneStreamingContext, parseMarkdownBlocksFull, renderMarkdownBlocksView } from "./pane-content.js"
import { loadMarkdownLibrary } from "./markdown-library-chunk.js"

test("Row 2476: findStableMarkdownSplit cuts only after safe blank-line boundaries outside fences, math, svg, lists, and tables", () => {
  assert.equal(findStableMarkdownSplit("single paragraph"), 0)
  const prose = "Para 1.\n\nPara 2.\n\nPara 3 streaming"
  const split = findStableMarkdownSplit(prose)
  assert.equal(prose.slice(0, split), "Para 1.\n\nPara 2.\n\n")
  assert.equal(prose.slice(split), "Para 3 streaming")

  // Unclosed code fence must not split inside the fence
  const openFence = "Intro.\n\n```ts\nconst a = 1\n\nconst b = 2"
  assert.equal(openFence.slice(0, findStableMarkdownSplit(openFence)), "Intro.\n\n")

  // Closed code fence followed by prose splits cleanly after fence
  const closedFence = "Intro.\n\n```ts\nconst a = 1\n\nconst b = 2\n```\n\nNext para"
  assert.equal(closedFence.slice(0, findStableMarkdownSplit(closedFence)), "Intro.\n\n```ts\nconst a = 1\n\nconst b = 2\n```\n\n")

  // Loose list items (blank line before next bullet) must not split mid-list
  const looseList = "Intro.\n\n- item 1\n\n- item 2"
  assert.equal(looseList.slice(0, findStableMarkdownSplit(looseList)), "Intro.\n\n")

  // Display math $$ block (including 1-3 space top-level indent) must not split inside math
  const openMath = "Intro.\n\n$$\nx = 1\n\ny = 2"
  assert.equal(openMath.slice(0, findStableMarkdownSplit(openMath)), "Intro.\n\n")
  const indentedOpenMath = "Intro.\n\nNext.\n\n  $$\nx = 1\n\ny = 2"
  assert.equal(indentedOpenMath.slice(0, findStableMarkdownSplit(indentedOpenMath)), "Intro.\n\n")

  // Raw <svg> block (including 1-3 space top-level indent) must not split inside svg
  const openSvg = "Intro.\n\n<svg viewBox=\"0 0 10 10\">\n\n<rect />"
  assert.equal(openSvg.slice(0, findStableMarkdownSplit(openSvg)), "Intro.\n\n")
  const indentedOpenSvg = "Intro.\n\nNext.\n\n  <svg viewBox=\"0 0 10 10\">\n\n<rect />"
  assert.equal(indentedOpenSvg.slice(0, findStableMarkdownSplit(indentedOpenSvg)), "Intro.\n\n")

  // Nested 4+ space list marker fence ("    - ```sh") must track open/close properly
  const openNestedMarkerFence = "Intro.\n\n- Outer:\n    - ```sh\n      echo a\n\nEOF"
  assert.equal(openNestedMarkerFence.slice(0, findStableMarkdownSplit(openNestedMarkerFence)), "Intro.\n\n")
  const closedNestedMarkerFence = "Intro.\n\n- Outer:\n    - ```sh\n      echo a\n\n      echo b\n      ```\n\nNext para"
  assert.equal(
    closedNestedMarkerFence.slice(0, findStableMarkdownSplit(closedNestedMarkerFence)),
    "Intro.\n\n- Outer:\n    - ```sh\n      echo a\n\n      echo b\n      ```\n\n",
  )

  // Reference definition detection
  assert.equal(hasMarkdownRefDef("normal text\n\nmore text"), false)
  assert.equal(hasMarkdownRefDef("see [link][id]\n\n[id]: https://example.com"), true)
})

test("Row 2476: PaneMarkdown incrementally parses only the active tail while streaming and matches settled output", async t => {
  const lib = await loadMarkdownLibrary()
  const host = document.createElement("div")
  document.body.append(host)
  const root = createRoot(host)
  t.after(async () => {
    await act(async () => { root.unmount() })
    host.remove()
  })

  const origParse = lib.paneMarkdown.parse.bind(lib.paneMarkdown)
  let totalParsedChars = 0
  lib.paneMarkdown.parse = ((src: string, env: Record<string, unknown>) => {
    totalParsedChars += src.length
    return origParse(src, env)
  }) as typeof lib.paneMarkdown.parse
  t.after(() => { lib.paneMarkdown.parse = origParse })

  const paras = Array.from({ length: 12 }, (_, i) => `Paragraph ${i + 1}: ` + "word ".repeat(30).trim())
  const full = paras.join("\n\n")
  // Stream 20 chunks at the end of the 12-paragraph reply
  const basePrefix = paras.slice(0, 11).join("\n\n") + "\n\n"
  const tailWords = paras[11]!.split(" ")

  // Initial render with prefix + first 5 words of para 12
  await act(async () => {
    root.render(
      <PaneStreamingContext.Provider value={true}>
        <PaneMarkdown text={basePrefix + tailWords.slice(0, 5).join(" ")} />
      </PaneStreamingContext.Provider>,
    )
  })
  totalParsedChars = 0

  // Stream 15 more chunks into para 12: incremental parse must only parse para 12 (~200 chars), never the ~2000-char prefix
  for (let i = 6; i <= 20; i++) {
    await act(async () => {
      root.render(
        <PaneStreamingContext.Provider value={true}>
          <PaneMarkdown text={basePrefix + tailWords.slice(0, i).join(" ")} />
        </PaneStreamingContext.Provider>,
      )
    })
  }
  const fullReparseCost = 15 * basePrefix.length
  assert.ok(totalParsedChars < fullReparseCost * 0.25, `expected incremental tail parse (<25% of full), got ${totalParsedChars} vs ${fullReparseCost}`)

  // Render final full text streaming vs settled and assert identical HTML
  await act(async () => {
    root.render(
      <PaneStreamingContext.Provider value={true}>
        <PaneMarkdown text={full} />
      </PaneStreamingContext.Provider>,
    )
  })
  const streamingHtml = host.innerHTML
  await act(async () => {
    root.render(
      <PaneStreamingContext.Provider value={false}>
        <PaneMarkdown text={full} />
      </PaneStreamingContext.Provider>,
    )
  })
  assert.equal(streamingHtml, host.innerHTML, "incremental streaming output must match settled full parse")
})

test("Row 2476: incremental streaming matches unsplit full parse at every single character across lists, tables, code blocks, quotes, fences in lists, inline backticks, and deferred link definitions", async t => {
  const lib = await loadMarkdownLibrary()
  const incHost = document.createElement("div")
  const fullHost = document.createElement("div")
  document.body.append(incHost, fullHost)
  const incRoot = createRoot(incHost)
  const refRoot = createRoot(fullHost)
  t.after(async () => {
    await act(async () => { incRoot.unmount(); refRoot.unmount() })
    incHost.remove()
    fullHost.remove()
  })

  const samples: ReadonlyArray<{ readonly name: string; readonly text: string }> = [
    {
      name: "lists-tables-code-quotes",
      text: [
        "Intro paragraph with **bold** and `inline`.",
        "",
        "- tight item one",
        "- tight item two",
        "",
        "1. loose item one",
        "",
        "   continuation paragraph",
        "",
        "2. loose item two",
        "",
        "| Name | Value |",
        "| --- | --- |",
        "| alpha | 10 |",
        "| beta | 20 |",
        "",
        "```ts",
        "const x = 1",
        "",
        "const y = x + 2",
        "```",
        "",
        "~~~sh",
        "echo hi",
        "",
        "echo done",
        "~~~",
        "",
        "> quoted line one",
        "",
        "> quoted line two",
        "",
        "Closing paragraph.",
      ].join("\n"),
    },
    {
      name: "deferred-link-reference-definition",
      text: [
        "Read the [guide][doc] before running the build.",
        "",
        "- See also [item link][ref-2]",
        "  - nested child",
        "",
        "  continued paragraph inside outer item",
        "",
        "- second outer item",
        "",
        "---",
        "",
        "Setext title",
        "===",
        "",
        "[doc]: https://example.com/guide",
        "[ref-2]: https://example.com/two",
      ].join("\n"),
    },
    {
      name: "list-with-indented-fence-and-marker-fence",
      text: [
        "Intro before numbered list.",
        "",
        "1. Run the command:",
        "",
        "   ```sh",
        "   echo first",
        "",
        "   echo second",
        "   ```",
        "",
        "1. Next auto-numbered item.",
        "",
        "10. Two-digit item with 4-space fence:",
        "",
        "    ```sh",
        "    cat <<EOF",
        "",
        "EOF",
        "    ```",
        "",
        "11. Following two-digit item.",
        "",
        "- ```sh",
        "  echo marker-line",
        "",
        "  echo done",
        "  ```",
        "",
        "- next bullet after marker fence",
      ].join("\n"),
    },
    {
      name: "inline-triple-backtick-before-bare-fence",
      text: [
        "Lead paragraph.",
        "",
        "```foo``` is inline code, not a fence.",
        "",
        "```",
        "line one",
        "",
        "line two",
        "```",
        "",
        "After real fence.",
      ].join("\n"),
    },
    {
      name: "nested-list-marker-fence",
      text: [
        "Intro paragraph.",
        "",
        "- Outer item:",
        "    - ```sh",
        "      echo nested one",
        "",
        "      echo nested two",
        "      ```",
        "",
        "After nested fence paragraph.",
        "",
        "```",
        "second line 1",
        "",
        "second line 2",
        "```",
        "",
        "Final paragraph.",
      ].join("\n"),
    },
    {
      name: "indented-top-level-math-and-svg",
      text: [
        "Lead paragraph.",
        "",
        "  $$",
        "  x = 1",
        "  $$",
        "",
        "Middle paragraph.",
        "",
        '  <svg width="20" height="20">',
        "",
        '<circle cx="10" cy="10" r="8" />',
        "  </svg>",
        "",
        "Trailing paragraph.",
      ].join("\n"),
    },
  ]

  const normHtml = (html: string) => html.replace(/blob:nodedata:[0-9a-f-]+/g, "blob:nodedata:BLOB")

  for (const sample of samples) {
    // Remount persistent streaming tree fresh per sample so its prefix cache starts empty.
    await act(async () => {
      incRoot.render(null)
    })
    for (let n = 1; n <= sample.text.length; n++) {
      const slice = sample.text.slice(0, n)
      // Persistent incremental render
      await act(async () => {
        incRoot.render(
          <PaneStreamingContext.Provider value={true}>
            <PaneMarkdown text={slice} />
          </PaneStreamingContext.Provider>,
        )
      })
      // True unsplit single-shot streaming reference parse (bypasses findStableMarkdownSplit & prefix cache)
      const fullBlocks = parseMarkdownBlocksFull(lib.paneMarkdown, slice, true)
      await act(async () => {
        refRoot.render(
          <PaneStreamingContext.Provider value={true}>
            {renderMarkdownBlocksView(fullBlocks, true)}
          </PaneStreamingContext.Provider>,
        )
      })
      assert.equal(
        normHtml(incHost.innerHTML),
        normHtml(fullHost.innerHTML),
        `${sample.name}: mismatch at char ${n}/${sample.text.length} (tail=${JSON.stringify(slice.slice(-28))})`,
      )
    }

    // Final settled render must also match full settled render byte-for-byte
    const incFinalStreaming = normHtml(incHost.innerHTML)
    await act(async () => {
      incRoot.render(
        <PaneStreamingContext.Provider value={false}>
          <PaneMarkdown text={sample.text} />
        </PaneStreamingContext.Provider>,
      )
    })
    const settledHtml = normHtml(incHost.innerHTML)
    assert.equal(incFinalStreaming, settledHtml, `${sample.name}: final streaming HTML must match settled HTML`)
  }
})
