// Row 1449: verify restoreAfterCard for an older card never wipes a newer active card's beforeCard state.
import test from "node:test"
import assert from "node:assert/strict"
import { createRequire } from "node:module"
import path from "node:path"
import { fileURLToPath } from "node:url"

const here = path.dirname(fileURLToPath(import.meta.url))
const root = path.resolve(here, "../../..")
const require = createRequire(import.meta.url)
const esbuild = require(process.env.ESBUILD_MODULE || path.join(root, "node_modules/esbuild"))

async function loadForegroundClaimModule() {
  const built = await esbuild.build({
    entryPoints: [path.join(root, "packages/ui-shell/src/kernel-browser/foreground-claim.ts")],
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

test("Row 1449: closing an earlier card does not wipe a newer card's restore target", async () => {
  const { claimForeground, rememberBeforeCard, restoreAfterCard, resetForegroundClaim } = await loadForegroundClaimModule()
  resetForegroundClaim()
  const shown = []
  const client = {
    localDaemonProtocolVersion: 2000,
    async send(req) {
      shown.push(req.KernelBrowser.command.tab_id)
      return { KernelBrowser: { result: { active_tab_id: req.KernelBrowser.command.tab_id } } }
    },
  }

  // User starts on tab-1, opens card A (tab-a), then switches to tab-2 and opens card B (tab-b).
  await claimForeground(client, "tab-1", 1, true)
  rememberBeforeCard("tab-a")
  await claimForeground(client, "tab-a", 1, true)
  await claimForeground(client, "tab-2", 1, true)
  rememberBeforeCard("tab-b")
  await claimForeground(client, "tab-b", 1, true)

  // Card A's delayed teardown calls restoreAfterCard(['tab-a']) while card B is active.
  await restoreAfterCard(client, ["tab-a"])
  assert.deepEqual(shown, ["tab-1", "tab-a", "tab-2", "tab-b"], "card A teardown must not steal foreground from card B")

  // Card B now closes: it must still restore tab-2!
  await restoreAfterCard(client, ["tab-b"])
  assert.deepEqual(shown, ["tab-1", "tab-a", "tab-2", "tab-b", "tab-2"], "card B teardown restores tab-2")

  // Also verify closing a card after user manually switched to another tab clears its own beforeCard and doesn't steal focus.
  rememberBeforeCard("tab-c")
  await claimForeground(client, "tab-c", 1, true)
  await claimForeground(client, "tab-3", 1, true)
  await restoreAfterCard(client, ["tab-c"])
  assert.equal(shown[shown.length - 1], "tab-3", "card C closing after user switched to tab-3 leaves tab-3 active")
  resetForegroundClaim()
})
