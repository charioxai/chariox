import assert from "node:assert/strict"
import test from "node:test"
import { classifyImageSource, handleMarkdownImageLoadClick, renderMarkdownImage, setMarkdownWorkspaceImageLoader } from "./markdown-images.js"
import { tableMarkdown } from "./markdown-interactions.js"

const escapeHtml = (value: string) => value.replace(/[&<>"']/g, char => `&#${char.charCodeAt(0)};`)

// Review #1263: the trigger viewer sets no workspace loader, so a chart written as a workspace PNG read "loading…" for ever.
test("a workspace picture says loading only where a loader will fill it", () => {
  setMarkdownWorkspaceImageLoader(null)
  const unloaded = renderMarkdownImage("charts/cost.png", "Cost", escapeHtml)
  assert.doesNotMatch(unloaded, /loading/)
  assert.match(unloaded, /workspace · cost\.png/, "the reader still names the file")
  assert.match(unloaded, /data-md-image-state="pending"/, "a loader set later can still fill it")
  setMarkdownWorkspaceImageLoader(async () => ({ dataUrl: "data:image/png;base64,AA==" }) as never)
  assert.match(renderMarkdownImage("charts/cost.png", "Cost", escapeHtml), /loading…/)
  setMarkdownWorkspaceImageLoader(null)
})

test("inline image validation rejects empty or malformed base64, preserves remote URLs with raw %, and refuses non-http load clicks", () => {
  assert.equal(classifyImageSource("data:image/png;base64,   ").kind, "unsupported")
  assert.equal(classifyImageSource("data:image/png;base64,==").kind, "unsupported")
  assert.equal(classifyImageSource("data:image/png;base64,AA=BB").kind, "unsupported")
  assert.equal(classifyImageSource("data:image/png;base64,AA==").kind, "inline")

  const remote = classifyImageSource("https://example.com/chart%ZZ.png")
  assert.equal(remote.kind, "remote")
  if (remote.kind === "remote") assert.equal(remote.file, "chart%ZZ.png")

  const badContainer = { dataset: { mdImageSrc: "javascript:alert(1)" } } as unknown as HTMLElement
  const fakeButton = { closest: () => badContainer } as unknown as HTMLElement
  assert.equal(handleMarkdownImageLoadClick(fakeButton), false)

  const emptyTable = { rows: [{ cells: [] }] } as unknown as HTMLTableElement
  assert.equal(tableMarkdown(emptyTable), "")
  const crTable = { rows: [{ cells: [{ textContent: "a\rb" }] }] } as unknown as HTMLTableElement
  assert.equal(tableMarkdown(crTable), "| a b |\n| --- |")
})
