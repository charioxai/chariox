// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Real Chromium proof for Row 1774: a transient network failure on a deferred chunk
// recovers quietly via cache-busted retry instead of sticking in Chrome's failed module map.
import assert from "node:assert/strict"
import fs from "node:fs"
import http from "node:http"
import path from "node:path"
import { fileURLToPath } from "node:url"
import { createRequire } from "node:module"

const __dirname = path.dirname(fileURLToPath(import.meta.url))
const distDir = path.resolve(__dirname, "../dist")
const req = createRequire(import.meta.url)
const pwPath = req.resolve("playwright-core", { paths: [path.resolve(__dirname, "../../.."), path.resolve(__dirname, "..")] })
const pw = await import(pwPath)
const chromium = pw.chromium ?? pw.default?.chromium

const deferredChunkJs = fs.readFileSync(path.join(distDir, "terminal-os/deferred-chunk.js"), "utf8")
  .replace(/from\s+"react"/g, 'from "/stub-react.js"')
  .replace(/from\s+"\.\/ui-error\.js"/g, 'from "/stub-ui-error.js"')

let chunkRequests = []
const server = http.createServer((request, res) => {
  const url = new URL(request.url || "/", "http://127.0.0.1")
  if (url.pathname === "/") {
    res.writeHead(200, { "content-type": "text/html; charset=utf-8" })
    res.end(`<!doctype html><html><body><script type="module">
      import { deferredChunk } from "/deferred-chunk.js";
      window.__runRetryDrill = async () => {
        const chunk = deferredChunk("room-window.load", () => import("/assets/part.ROOMDRILL.js"));
        const mod = await chunk.load();
        return { state: typeof chunk.state() === "object" ? "loaded" : chunk.state(), ok: mod.ok, reported: window.__uiErrors };
      };
      window.__runExhaustDrill = async () => {
        const chunk = deferredChunk("room-window.load", () => import("/assets/part.ALWAYSFAIL.js"));
        let failed = false;
        try { await chunk.load(); } catch { failed = true; }
        return { state: chunk.state(), failed, reported: window.__uiErrors };
      };
    </script></body></html>`)
    return
  }
  if (url.pathname === "/stub-react.js") {
    res.writeHead(200, { "content-type": "application/javascript" })
    res.end("export const useEffect = () => {}; export const useSyncExternalStore = () => 'loading';")
    return
  }
  if (url.pathname === "/stub-ui-error.js") {
    res.writeHead(200, { "content-type": "application/javascript" })
    res.end("window.__uiErrors = []; export const reportUiError = (scope, err) => window.__uiErrors.push(scope + ':' + String(err));")
    return
  }
  if (url.pathname === "/deferred-chunk.js") {
    res.writeHead(200, { "content-type": "application/javascript" })
    res.end(deferredChunkJs)
    return
  }
  if (url.pathname === "/assets/part.ROOMDRILL.js") {
    chunkRequests.push(request.url)
    if (chunkRequests.length === 1) {
      // Simulate transient fetch failure (HTTP 503) so Chrome rejects the initial dynamic import() instead of silently retrying at TCP level
      res.writeHead(503, { "content-type": "text/plain", "cache-control": "no-store" })
      res.end("transient fetch failure")
      return
    }
    res.writeHead(200, { "content-type": "application/javascript", "cache-control": "no-store" })
    res.end("export const ok = 'room-loaded-after-retry';")
    return
  }
  if (url.pathname === "/assets/part.ALWAYSFAIL.js") {
    chunkRequests.push(request.url)
    res.writeHead(503, { "content-type": "text/plain", "cache-control": "no-store" })
    res.end("persistent fetch failure")
    return
  }
  res.writeHead(404)
  res.end("not found")
})

await new Promise(resolve => server.listen(0, "127.0.0.1", resolve))
const { port } = server.address()
const chromeBin = process.env.CHROME_BIN || (fs.existsSync("/usr/bin/google-chrome") ? "/usr/bin/google-chrome" : "/usr/bin/google-chrome-stable")
const browser = await chromium.launch({
  executablePath: chromeBin,
  headless: true,
  args: ["--no-sandbox", "--disable-dev-shm-usage"],
})

try {
  const page = await browser.newPage()
  await page.goto(`http://127.0.0.1:${port}/`, { waitUntil: "load" })

  // 1. Transient failure on first fetch recovers quietly via ?load_retry=1 with 0 reported UI errors
  chunkRequests = []
  const recovered = await page.evaluate(() => window.__runRetryDrill())
  assert.equal(recovered.state, "loaded", `Expected chunk to recover in Chrome: ${JSON.stringify(recovered)}`)
  assert.equal(recovered.ok, "room-loaded-after-retry")
  assert.deepEqual(recovered.reported, [], "Quiet recovery must not report a UI failure")
  assert.deepEqual(chunkRequests, ["/assets/part.ROOMDRILL.js", "/assets/part.ROOMDRILL.js?load_retry=1"])

  // 2. Persistent network failure exhausts 1 + 2 retries, settles failed, and reports once
  chunkRequests = []
  const exhausted = await page.evaluate(() => window.__runExhaustDrill())
  assert.equal(exhausted.state, "failed")
  assert.equal(exhausted.failed, true)
  assert.equal(exhausted.reported.length, 1)
  assert.deepEqual(chunkRequests, [
    "/assets/part.ALWAYSFAIL.js",
    "/assets/part.ALWAYSFAIL.js?load_retry=1",
    "/assets/part.ALWAYSFAIL.js?load_retry=2",
  ])

  console.log("DEFERRED_CHUNK_RETRY_BROWSER_TEST PASS")
} finally {
  await browser.close()
  server.close()
}
