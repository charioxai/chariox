// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// (PANE-09): Mermaid is loaded by URL on the first ```mermaid fence and never part of the first paint.
// It draws in strict mode with SVG text labels, so the diagram can be shown through an <img>, where it runs nothing.
import mermaid from "mermaid"

import { diagramTheme } from "./diagram-theme.js"

let queue: Promise<unknown> = Promise.resolve()
let sequence = 0

/** The diagram as a standalone SVG with its own size, or null when the source is not a diagram Mermaid can draw. */
export function renderMermaid(source: string, dark: boolean): Promise<string | null> {
  // Mermaid's configuration is global: one diagram at a time.
  const run = queue.then(() => draw(source, dark))
  queue = run.catch(() => null)
  return run
}

async function draw(source: string, dark: boolean): Promise<string | null> {
  mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: "base", themeVariables: diagramTheme(dark), htmlLabels: false, fontFamily: "Helvetica, Arial, sans-serif" })
  if (!await mermaid.parse(source, { suppressErrors: true })) return null
  const id = `chariox-mermaid-${++sequence}`
  try {
    return sized((await mermaid.render(id, source)).svg)
  } catch {
    return null
  } finally {
    // A failed render can leave its scratch element in the page.
    for (const scratch of [id, `d${id}`]) document.getElementById(scratch)?.remove()
  }
}

/** Mermaid sizes its SVG to its container; an image of it needs the diagram's own width and height. */
function sized(svg: string): string | null {
  const document = new DOMParser().parseFromString(svg, "image/svg+xml")
  const root = document.documentElement
  const box = root.getAttribute("viewBox")?.trim().split(/[\s,]+/).map(Number)
  if (root.nodeName !== "svg" || !box || box.length !== 4 || !box.every(Number.isFinite)) return null
  root.setAttribute("width", String(Math.ceil(box[2]!)))
  root.setAttribute("height", String(Math.ceil(box[3]!)))
  root.removeAttribute("style")
  return new XMLSerializer().serializeToString(root)
}
