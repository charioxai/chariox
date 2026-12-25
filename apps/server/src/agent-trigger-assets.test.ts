import test from "node:test"
import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
const assets = join(dirname(fileURLToPath(import.meta.resolve("@chariox/agent-trigger-gateway/server"))), "agent-trigger-assets")
/** A page's script with the shared parts it imports before it runs. */
async function loadedAtOnce(name: string, seen = new Set<string>()): Promise<string> {
  if (seen.has(name)) return ""
  seen.add(name)
  const text = await readFile(join(assets, name), "utf8")
  const parts = [...text.matchAll(/(?:from|import)\s*"\.\/([^"]+\.js)"/g)].map(match => match[1]!)
  return [text, ...await Promise.all(parts.map(part => loadedAtOnce(part, seen)))].join("\n")
}
test("MP-08/MP-10: the trigger page bundle ships and points at the lazy math and code renderers", async () => {
  for (const page of ["viewer.js", "public-viewer.js"]) {
    const script = await loadedAtOnce(page)
    assert.ok(script.includes("./math-renderer.js") && script.includes("./code-highlighter.js"), `${page} must know where its renderers are served`)
    assert.ok(script.includes('new URL("./math.css",import.meta.url)') && !script.includes("./assets/math.css"), `${page} finds the style of formulas beside itself, wherever that is`)
  }
  assert.match(await readFile(join(assets, "math.css"), "utf8"), /katex/)
  assert.match(await readFile(join(assets, "math-renderer.js"), "utf8"), /renderMath/)
  assert.match(await readFile(join(assets, "code-highlighter.js"), "utf8"), /highlight/i)
})
