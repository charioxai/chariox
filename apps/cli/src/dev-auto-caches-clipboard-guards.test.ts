import assert from "node:assert/strict"
import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import { createConnection } from "node:net"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"
import { locateAppPackageBinary, packAppPackage, runAppDeveloperCommand } from "./app-developer.js"
import {
  automationSnapshotMatches,
  startCliAutomationServer,
  stopCliAutomationServer,
} from "./cli-automation.js"
import { readClientInventory, writeClientInventory } from "./client-inventory-cache.js"

test("app-developer rejects array/prototype responses, blank pack metadata, and NUL binary path", async () => {
  await assert.rejects(
    runAppDeveloperCommand(["inspect", "a.cxapp"], {
      locateBinary: async () => "/bin/true",
      execute: async () => ({ status: 0, stdout: "[]" }),
      write: () => {},
    }),
    /invalid response/,
  )
  await assert.rejects(
    packAppPackage(
      { bundle: "b", manifest: "m", output: "o" },
      {
        locateBinary: async () => "/bin/true",
        execute: async () => ({
          status: 0,
          stdout: JSON.stringify({ ok: true, result: { manifest: { appId: "   ", version: "1.0.0" }, packageDigest: `sha256:${"a".repeat(64)}` } }),
        }),
      },
    ),
    /invalid pack result/,
  )
  await assert.rejects(
    locateAppPackageBinary({ CHARIOX_APP_PACKAGE_BIN: "/usr/bin/bad\0bin" }),
    /absolute executable path/,
  )
})

test("cli-automation rejects non-object JSON lines and NaN shellEntryCount without crashing server", async () => {
  assert.equal(automationSnapshotMatches({ shell: { entries: [] } }, { shellEntryCount: Number.NaN }), false)

  const dir = await mkdtemp(join(tmpdir(), "chx-auto-guard-"))
  const socketPath = join(dir, "auto.sock")
  const server = await startCliAutomationServer({
    socketPath,
    formatError: e => (e instanceof Error ? e.message : String(e)),
    handleRequest: async req => ({ got: req.action }),
  })
  const client = createConnection(socketPath)
  client.setEncoding("utf8")
  try {
    await new Promise<void>((resolve, reject) => {
      client.once("connect", resolve)
      client.once("error", reject)
    })
    const readLine = () => new Promise<Record<string, unknown>>(resolve => {
      let buf = ""
      const onData = (chunk: string) => {
        buf += chunk
        const nl = buf.indexOf("\n")
        if (nl >= 0) {
          client.off("data", onData)
          resolve(JSON.parse(buf.slice(0, nl)))
        }
      }
      client.on("data", onData)
    })
    client.write("null\n")
    const nullResp = await readLine()
    assert.equal(nullResp.ok, false)
    assert.match(String(nullResp.error), /expected a JSON object/)

    client.write("[]\n")
    const arrResp = await readLine()
    assert.equal(arrResp.ok, false)

    client.write(`${JSON.stringify({ id: "ok-1", action: "ping" })}\n`)
    const okResp = await readLine()
    assert.deepEqual(okResp, { id: "ok-1", ok: true, data: { got: "ping" } })
  } finally {
    client.destroy()
    stopCliAutomationServer(server, socketPath)
    await rm(dir, { recursive: true, force: true })
  }
})

test("client-inventory-cache ignores world-readable files, malformed rows, and invalid records", async () => {
  const home = await mkdtemp(join(tmpdir(), "chx-inv-guard-"))
  const prevHome = process.env.CHARIOX_HOME
  process.env.CHARIOX_HOME = home
  try {
    await writeClientInventory({ key: "", owner: "u1", savedAt: 1, value: { ok: true } })
    await writeClientInventory({ key: "k1", owner: "u1", savedAt: Number.NaN, value: { ok: true } })
    assert.equal(await readClientInventory("k1", "u1"), null)

    const cacheDir = join(home, "client-cache")
    await mkdir(cacheDir, { recursive: true, mode: 0o700 })
    const filePath = join(cacheDir, "inventories.json")
    await writeFile(filePath, JSON.stringify([null, { key: "k1", owner: "u1", savedAt: 1, value: { x: 1 } }]), { mode: 0o600 })
    assert.deepEqual((await readClientInventory<{ x: number }>("k1", "u1"))?.value, { x: 1 })

    await chmod(filePath, 0o644)
    assert.equal(await readClientInventory("k1", "u1"), null)
  } finally {
    if (prevHome === undefined) delete process.env.CHARIOX_HOME
    else process.env.CHARIOX_HOME = prevHome
    await rm(home, { recursive: true, force: true })
  }
})
