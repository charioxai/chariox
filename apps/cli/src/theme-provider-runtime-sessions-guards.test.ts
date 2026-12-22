import assert from "node:assert/strict"
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises"
import os from "node:os"
import path from "node:path"
import test from "node:test"

import { LocalIpcError } from "./ipc.js"
import { catalogModelOptions, selectConfiguredModel, type ProviderCatalog } from "./provider-catalog.js"
import { createProviderLoginLinkOpener, providerLoginUrl } from "./provider-login-link.js"
import { describeCliError, getPollRecoveryDecision } from "./runtime.js"
import { formatSessionDisplayLabel, formatSessionList, sessionBrowserTitle } from "./sessions.js"
import { themeDirectories, themeFiles } from "./theme-file-source.js"

test("theme-file-source preserves literal workspace paths with trailing spaces, rejects NUL paths, and skips blank directories", async () => {
  const previous = process.env.XDG_CONFIG_HOME
  const root = await mkdtemp(path.join(os.tmpdir(), "chx-theme-ws-"))
  const spacedWorkspace = path.join(root, "demo ")
  const spacedThemes = path.join(spacedWorkspace, ".chariox", "themes")
  try {
    await mkdir(spacedThemes, { recursive: true })
    await writeFile(path.join(spacedThemes, "custom.json"), "{}")

    process.env.XDG_CONFIG_HOME = "  /tmp/chx-xdg-clean  "
    const dirs = themeDirectories(spacedWorkspace)
    assert.deepEqual(dirs, [
      "/tmp/chx-xdg-clean/chariox/themes",
      spacedThemes,
    ])
    assert.deepEqual(await themeFiles(dirs[1]!), [path.join(spacedThemes, "custom.json")])

    assert.deepEqual(themeDirectories("   "), [
      "/tmp/chx-xdg-clean/chariox/themes",
    ])
    assert.deepEqual(themeDirectories("/tmp/bad\0ws"), [
      "/tmp/chx-xdg-clean/chariox/themes",
    ])
    process.env.XDG_CONFIG_HOME = "/tmp/bad\0xdg"
    assert.ok(!themeDirectories(null)[0]!.includes("\0"))
  } finally {
    if (previous === undefined) delete process.env.XDG_CONFIG_HOME
    else process.env.XDG_CONFIG_HOME = previous
    await rm(root, { recursive: true, force: true })
  }

  assert.deepEqual(await themeFiles("   "), [])
  assert.deepEqual(await themeFiles("/tmp/bad\0dir"), [])
})

test("providerLoginUrl rejects C1 control chars and createProviderLoginLinkOpener deduplicates concurrent opens", async () => {
  assert.equal(providerLoginUrl("https://auth.example.com/\u009b31m"), null)
  assert.equal(providerLoginUrl("https://"), null)

  let openCalls = 0
  let releaseOpen!: (ok: boolean) => void
  const opener = createProviderLoginLinkOpener({
    localDesktop: () => true,
    openUrl: async () => {
      openCalls += 1
      return new Promise<boolean>((resolve) => {
        releaseOpen = resolve
      })
    },
  })

  const url = "https://auth.example.com/device"
  const first = opener(url, { autoOpen: true })
  const duplicate = opener(url, { autoOpen: true })
  assert.equal(await duplicate, false, "concurrent duplicate autoOpen must not spawn a second browser")
  releaseOpen(false)
  assert.equal(await first, false)
  assert.equal(openCalls, 1)

  // Because the first open failed, a later retry is permitted
  const retry = opener(url, { autoOpen: true })
  releaseOpen(true)
  assert.equal(await retry, true)
  assert.equal(openCalls, 2)
})

test("provider-catalog tolerates malformed models/variants and ignores prototype keys in defaults", () => {
  const malformed = {
    all: [
      {
        id: "toString",
        name: "Vendor",
        remote_machine_aliases: ["  edge  ", 123 as unknown as string, ""],
        models: {
          m1: { id: "m1", name: "Model 1", status: "active", variants: ["bad"] as unknown as Record<string, unknown> },
        },
      },
      {
        id: "broken",
        name: "Broken",
        models: null as unknown as Record<string, never>,
      },
    ],
    default: {},
    connected: ["toString", "broken"],
  } as unknown as ProviderCatalog

  const options = catalogModelOptions(malformed)
  assert.equal(options.length, 1)
  assert.equal(options[0]?.providerName, "Vendor (edge)")
  assert.deepEqual(options[0]?.variants, [])

  const selected = selectConfiguredModel(malformed, null)
  assert.equal(selected?.id, "toString/m1")
})

test("runtime guards prototype provider names and clamps non-positive and stops on non-finite failure counts", () => {
  assert.equal(
    describeCliError(new Error("constructor account `x`: not authenticated")),
    "Constructor is signed out. Choose Sign in in Provider Accounts, then try again.",
  )
  assert.equal(
    describeCliError(new Error("toString account `x`: not authenticated")),
    "Tostring is signed out. Choose Sign in in Provider Accounts, then try again.",
  )

  const err = new LocalIpcError("poll", "transient")
  for (const lostCount of [Number.NaN, Number.POSITIVE_INFINITY]) {
    assert.equal(getPollRecoveryDecision("polling", err, lostCount).retry, false)
  }
  for (const badCount of [0, -3]) {
    const decision = getPollRecoveryDecision("polling", err, badCount)
    assert.equal(decision.retry, true)
    assert.equal(decision.delayMs, 250)
    assert.match(decision.message, /retrying \(1\/4\)/)
  }
})

test("sessions formatting ignores blank aliases and normalizes invalid counts/fields", () => {
  assert.equal(formatSessionDisplayLabel({ id: "s-1", alias: "   " }), "s-1")
  assert.equal(sessionBrowserTitle({ id: "s-1", alias: "   " }), "s-1")

  const rendered = formatSessionList([
    {
      id: "s-1",
      alias: "   ",
      worktree_id: null as unknown as string,
      status: null as unknown as string,
      connected_cli_count: Number.NaN,
    },
    {
      id: "s-2",
      alias: null,
      worktree_id: "/tmp/repo",
      status: "Active",
      connected_cli_count: -4,
    },
  ])
  assert.match(rendered, /- `s-1` - unknown - 0 CLIs -/)
  assert.match(rendered, /- `s-2` - active - 0 CLIs - repo/)
})
