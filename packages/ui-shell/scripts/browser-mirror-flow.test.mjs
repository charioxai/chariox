// Row 1449: verify BrowserMirrorFlow keeps observed epoch monotonic when advance() and readBehind()
// complete out of order, and waits for all active reads before admitting relative wheel input.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadMirrorTransportModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/mirror-transport.ts")],
    bundle: true,
    write: false,
    format: "esm",
    platform: "neutral",
    target: "es2022",
    mainFields: ["module", "main"],
    plugins: [{
      name: "workspace-ts",
      setup(build) {
        build.onResolve({ filter: /^@chariox\/kernel-transport\/(.+)$/ }, args => ({
          path: path.join(root, "packages/kernel-transport/src", args.path.slice("@chariox/kernel-transport/".length) + ".ts"),
        }))
        build.onResolve({ filter: /\.js$/ }, args => {
          if (!args.path.startsWith(".")) return null
          return { path: path.resolve(args.resolveDir, args.path.slice(0, -3) + ".ts") }
        })
      },
    }],
  })
  const encoded = Buffer.from(built.outputFiles[0].text, "utf8").toString("base64")
  return import(`data:text/javascript;base64,${encoded}`)
}

const pkt = (sequence, document_id = "doc-1") => ({
  subscription_id: "sub-1",
  tab_id: "tab-1",
  generation: 1,
  document_id,
  sequence,
  fallback: false,
  nodes: [],
})

const flush = () => new Promise(r => setImmediate(r))

test("Row 1449: out-of-order advance() after readBehind() never regresses observed sequence or document_id", async () => {
  const { BrowserMirrorFlow } = await loadMirrorTransportModule()
  const sent = []
  const resolvers = []
  const flow = new BrowserMirrorFlow(
    async req => { sent.push(req); return { ok: true } },
    () => new Promise(resolve => { resolvers.push(resolve) }),
  )

  // First read (seq 5, doc-1) in flight, then readBehind (seq 6, doc-2) overlaps.
  const first = flow.advance()
  flow.readBehind()
  assert.equal(resolvers.length, 2)

  // Newer readBehind resolves first, then older first read resolves second.
  resolvers[1](pkt(6, "doc-2"))
  await flush()
  resolvers[0](pkt(5, "doc-1"))
  await first
  await flush()

  // Subsequent input on the newer document/sequence must succeed instead of failing MirrorAttachmentChanged.
  await flow.request({
    KernelBrowser: {
      command: {
        op: "mirror_input",
        subscription_id: "sub-1",
        tab_id: "tab-1",
        generation: 1,
        document_id: "doc-2",
        sequence: 6,
        action: { kind: "key", key: "a" },
      },
    },
  })
  assert.equal(sent.length, 1)
  assert.equal(sent[0].KernelBrowser.command.document_id, "doc-2")
  assert.equal(sent[0].KernelBrowser.command.sequence, 6)
})

test("Row 1449: wheel input waits for an earlier overlapping advance() even if readBehind() resolved first", async () => {
  const { BrowserMirrorFlow } = await loadMirrorTransportModule()
  const sent = []
  const resolvers = []
  const flow = new BrowserMirrorFlow(
    async req => { sent.push(req); return { ok: true } },
    () => new Promise(resolve => { resolvers.push(resolve) }),
  )

  const first = flow.advance()
  flow.readBehind()
  assert.equal(resolvers.length, 2)

  // readBehind resolves first while first advance() is still in flight.
  resolvers[1](pkt(6, "doc-1"))
  await flush()

  const wheelPromise = flow.request({
    KernelBrowser: {
      command: {
        op: "mirror_input",
        subscription_id: "sub-1",
        tab_id: "tab-1",
        generation: 1,
        document_id: "doc-1",
        sequence: 6,
        action: { kind: "scroll", dx: 0, dy: 120 },
      },
    },
  })
  await flush()
  assert.equal(sent.length, 0, "wheel input must wait while earlier advance() read is still active")

  // Once the earlier read finishes, wheel dispatches cleanly on seq 6.
  resolvers[0](pkt(5, "doc-1"))
  await first
  await wheelPromise
  assert.equal(sent.length, 1)
  assert.equal(sent[0].KernelBrowser.command.sequence, 6)
})
