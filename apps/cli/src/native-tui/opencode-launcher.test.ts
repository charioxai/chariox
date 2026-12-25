import assert from "node:assert/strict"
import { chmod, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import process from "node:process"
import test from "node:test"
import { runOpenCodeClient } from "./opencode-launcher.js"

// Row 989: the person decides when OpenCode updates, so a native OpenCode pane never updates it by itself.
test("the native OpenCode pane starts OpenCode with its self-updater off", async t => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-opencode-launcher-"))
  t.after(() => rm(dir, { recursive: true, force: true }))
  const seen = join(dir, "seen")
  const fake = join(dir, "opencode")
  await writeFile(fake, `#!/bin/sh\nprintf '%s %s' "$OPENCODE_DISABLE_AUTOUPDATE" "$*" > '${seen}'\n`)
  await chmod(fake, 0o755)
  const before = process.env.CHARIOX_OPENCODE_BIN
  process.env.CHARIOX_OPENCODE_BIN = fake
  t.after(() => { if (before === undefined) delete process.env.CHARIOX_OPENCODE_BIN; else process.env.CHARIOX_OPENCODE_BIN = before })
  await runOpenCodeClient({ proxyUrl: "http://127.0.0.1:1", password: "made-up", providerSessionId: "session", workingDirectory: dir })
  assert.equal(await readFile(seen, "utf8"), `true --server http://127.0.0.1:1 --session session ${dir}`)
})
