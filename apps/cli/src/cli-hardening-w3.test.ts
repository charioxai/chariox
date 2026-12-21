import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { chmod, mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { delimiter, join } from "node:path"
import test from "node:test"

import { CloudClientAuthError, cloudClientRequest } from "./cloud-client-http.js"
import { transferWindowed } from "./kernel-file-window.js"
import { startLocalKernelSetup } from "./local-kernel-setup.js"
import {
  loadPreferences,
  publicRelayCloudProfile,
  type RelayCloudProfile,
} from "./preferences.js"

const clipboardModuleUrl = new URL("./clipboard.js", import.meta.url).href

test("transferWindowed rejects zero-byte answers instead of looping and tolerates NaN roundTripMs", async () => {
  let zeroCalls = 0
  await assert.rejects(
    () => transferWindowed({
      size: 16,
      from: 0,
      roundTripMs: 10,
      now: () => 100,
      request: async () => {
        zeroCalls += 1
        if (zeroCalls > 3) throw new Error("INFINITE_LOOP_DETECTED")
        return { length: 0 }
      },
      accept: async () => {},
    }),
    /moved 0 bytes|invalid transfer length/i,
  )

  let tick = 100
  let moved = 0
  await transferWindowed({
    size: 128 * 1024,
    from: 0,
    roundTripMs: Number.NaN,
    now: () => { tick += 20; return tick },
    request: async (_offset, length) => ({ length }),
    accept: async (answer) => { moved += answer.length },
  })
  assert.equal(moved, 128 * 1024)
})

test("cloudClientRequest rejects protocol-relative/cross-origin pathnames and malformed apiUrl before fetch", async () => {
  const originalFetch = globalThis.fetch
  let fetched = false
  globalThis.fetch = (async () => {
    fetched = true
    throw new Error("fetch must not be called for cross-origin pathname")
  }) as typeof fetch
  try {
    await assert.rejects(
      () => cloudClientRequest("https://api.chariox.test", "//attacker.example/steal", { accessToken: "secret-tok" }),
      (error: unknown) => error instanceof CloudClientAuthError && error.code === "insecure_auth_endpoint",
    )
    await assert.rejects(
      () => cloudClientRequest("https://api.chariox.test", "https://attacker.example/steal", { accessToken: "secret-tok" }),
      (error: unknown) => error instanceof CloudClientAuthError && error.code === "insecure_auth_endpoint",
    )
    await assert.rejects(
      () => cloudClientRequest("not-a-valid-url", "/auth/client/refresh"),
      (error: unknown) => error instanceof CloudClientAuthError && error.code === "insecure_auth_endpoint",
    )
    assert.equal(fetched, false)
  } finally {
    globalThis.fetch = originalFetch
  }
})

test("preferences loadPreferences and publicRelayCloudProfile normalize non-object JSON safely", async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w3-prefs-"))
  const prevHome = process.env.CHARIOX_HOME
  try {
    process.env.CHARIOX_HOME = dir
    await writeFile(join(dir, "config.json"), JSON.stringify("corrupt-string"), { mode: 0o600 })
    assert.deepEqual(await loadPreferences(), {})

    await writeFile(join(dir, "config.json"), JSON.stringify(["not", "an", "object"]), { mode: 0o600 })
    assert.deepEqual(await loadPreferences(), {})

    assert.equal(publicRelayCloudProfile("bad" as never), null)
    assert.equal(publicRelayCloudProfile([] as never), null)
  } finally {
    if (prevHome === undefined) delete process.env.CHARIOX_HOME
    else process.env.CHARIOX_HOME = prevHome
    await rm(dir, { recursive: true, force: true })
  }
})

test("startLocalKernelSetup rejects null or malformed install.json cleanly without TypeError", async () => {
  const home = await mkdtemp(join(tmpdir(), "chariox-cli-w3-setup-"))
  const priorHome = process.env.HOME
  const priorExec = process.execPath
  try {
    process.env.HOME = home
    const root = join(home, ".local/share/chariox/machines/local")
    const bin = join(root, "releases", "a".repeat(64), "bin")
    await mkdir(bin, { recursive: true })
    await symlink(`releases/${"a".repeat(64)}`, join(root, "current"))
    await writeFile(join(bin, "chariox"), "fixture CLI")
    await writeFile(join(root, "install.json"), "null", { mode: 0o600 })
    process.execPath = join(root, "current/bin/chariox")

    const profile = { apiUrl: "https://chariox.test", userId: "owner" } as RelayCloudProfile
    await assert.rejects(
      () => startLocalKernelSetup(profile),
      /Chariox install marker has an invalid identity or port/,
    )

    await writeFile(join(root, "install.json"), "{broken json", { mode: 0o600 })
    await assert.rejects(
      () => startLocalKernelSetup(profile),
      /Chariox install marker has an invalid identity or port/,
    )
  } finally {
    process.execPath = priorExec
    if (priorHome === undefined) delete process.env.HOME
    else process.env.HOME = priorHome
    await rm(home, { recursive: true, force: true })
  }
})

test("clipboard helper clears its 2s timeout when stdin errors on immediate helper exit", { skip: process.platform === "win32" }, async () => {
  const dir = await mkdtemp(join(tmpdir(), "chariox-cli-w3-clip-"))
  try {
    for (const cmd of ["xclip", "xsel", "wl-copy", "pbcopy"]) {
      const bin = join(dir, cmd)
      await writeFile(bin, "#!/bin/sh\nexec 0<&-\nsleep 3\n")
      await chmod(bin, 0o700)
    }
    const script = `
      import { copyTextToClipboard } from ${JSON.stringify(clipboardModuleUrl)};
      const payload = "x".repeat(512 * 1024);
      const result = await copyTextToClipboard(payload, { copyToClipboardOSC52: () => true }, { remote: false });
      console.log("CLIP_RESULT=" + result);
    `
    const started = Date.now()
    const run = spawnSync(process.execPath, ["--input-type=module", "-e", script], {
      encoding: "utf8",
      env: {
        ...process.env,
        PATH: `${dir}${delimiter}${process.env.PATH ?? ""}`,
        DISPLAY: ":99",
        WAYLAND_DISPLAY: "",
      },
    })
    const elapsedMs = Date.now() - started
    assert.equal(run.status, 0, run.stderr)
    assert.match(run.stdout, /CLIP_RESULT=requested/)
    assert.ok(elapsedMs < 1_500, `clipboard helper leaked 2s timeout after EPIPE (elapsed ${elapsedMs}ms)`)
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
})
