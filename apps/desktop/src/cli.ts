#!/usr/bin/env node
// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Entry point for Chariox Desktop:
// - Accepts explicit `--open-with <path>` + `--open-with-app <installationId>` OR native OS open-document
//   positional file paths / `file://` URIs (resolved via `desktop-open-with.json` associations).
// - When files target a `dataDir` already owned by a running Desktop instance, mutually authenticates
//   the running host over HMAC-SHA256 before reading/forwarding files and exits 0 once queued;
//   otherwise starts the loopback host, launches restricted Chromium, and tears down cleanly.
import { spawn } from "node:child_process"
import { resolve } from "node:path"
import { fileURLToPath } from "node:url"

import { defaultDesktopDataDir } from "./chromium-launcher.js"
import {
  forwardOpenWithToRunningDesktop,
  readLiveControlRecord,
  startDesktopHost,
  type DesktopOpenWithStartup,
  type RunningDesktopHost,
} from "./desktop-host.js"
import {
  defaultOsApplicationsDir,
  installPlatformFileAssociations,
  loadDesktopFileAssociations,
  normalizeExtension,
  normalizeOsFileArg,
  resolveInstallationForOsFiles,
  saveDesktopFileAssociations,
} from "./file-associations.js"

const currentCliPath = fileURLToPath(import.meta.url)
const defaultWebDist = resolve(fileURLToPath(new URL("../../ui/dist", import.meta.url)))

export interface ParsedDesktopCliArgs {
  readonly headless: boolean
  readonly detach: boolean
  readonly webDistRoot: string
  readonly dataDir?: string
  readonly openWith?: DesktopOpenWithStartup
  /** Positional OS open-document file paths / `file://` URIs supplied without `--open-with-app` (resolved via `desktop-open-with.json`). */
  readonly osOpenFiles?: readonly string[]
  readonly openWithWindowId?: string
  readonly installFileAssociations: boolean
  readonly noInstallOsHandler: boolean
  readonly applicationsDir?: string
  readonly registerAssociation?: {
    readonly installationId: string
    readonly extensions: readonly string[]
    readonly setDefault: boolean
  }
}

/** Parses Chariox Desktop CLI flags, `--open-with` + `--open-with-app`, `--register-open-with-app`, `--install-file-associations`, and positional OS open-document files (`-- %F`). */
export function parseDesktopCliArgs(argv: readonly string[], fallbackWebDist = defaultWebDist): ParsedDesktopCliArgs {
  let headless = false
  let detach = false
  let webDistRoot = fallbackWebDist
  let dataDir: string | undefined
  const openWithPaths: string[] = []
  const positionalFiles: string[] = []
  let openWithApp: string | undefined
  let openWithWindow: string | undefined
  let registerApp: string | undefined
  const registerExts: string[] = []
  let installFileAssociations = false
  let noInstallOsHandler = false
  let applicationsDir: string | undefined
  let afterDoubleDash = false

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!
    if (afterDoubleDash) {
      if (arg.trim()) positionalFiles.push(normalizeOsFileArg(arg))
      continue
    }
    if (arg === "--") {
      afterDoubleDash = true
    } else if (arg === "--headless") {
      headless = true
    } else if (arg === "--detach") {
      detach = true
    } else if (arg === "--install-file-associations") {
      installFileAssociations = true
    } else if (arg === "--no-install-os-handler") {
      noInstallOsHandler = true
    } else if (arg.startsWith("--applications-dir=")) {
      const value = arg.slice("--applications-dir=".length).trim()
      if (value) applicationsDir = resolve(value)
    } else if (arg === "--applications-dir" && argv[i + 1]) {
      const value = argv[++i]!.trim()
      if (value) applicationsDir = resolve(value)
    } else if (arg.startsWith("--web-dist=")) {
      webDistRoot = resolve(arg.slice("--web-dist=".length))
    } else if (arg === "--web-dist" && argv[i + 1]) {
      webDistRoot = resolve(argv[++i]!)
    } else if (arg.startsWith("--data-dir=")) {
      const value = arg.slice("--data-dir=".length).trim()
      if (value) dataDir = resolve(value)
    } else if (arg === "--data-dir" && argv[i + 1]) {
      const value = argv[++i]!.trim()
      if (value) dataDir = resolve(value)
    } else if (arg.startsWith("--open-with=")) {
      const value = arg.slice("--open-with=".length).trim()
      if (value) openWithPaths.push(normalizeOsFileArg(value))
    } else if (arg === "--open-with" && argv[i + 1]) {
      const value = argv[++i]!.trim()
      if (value) openWithPaths.push(normalizeOsFileArg(value))
    } else if (arg.startsWith("--open-with-app=")) {
      const value = arg.slice("--open-with-app=".length).trim()
      if (value) openWithApp = value
    } else if (arg === "--open-with-app" && argv[i + 1]) {
      const value = argv[++i]!.trim()
      if (value) openWithApp = value
    } else if (arg.startsWith("--open-with-window=")) {
      const value = arg.slice("--open-with-window=".length).trim()
      if (value) openWithWindow = value
    } else if (arg === "--open-with-window" && argv[i + 1]) {
      const value = argv[++i]!.trim()
      if (value) openWithWindow = value
    } else if (arg.startsWith("--register-open-with-app=")) {
      const value = arg.slice("--register-open-with-app=".length).trim()
      if (value) registerApp = value
    } else if (arg === "--register-open-with-app" && argv[i + 1]) {
      const value = argv[++i]!.trim()
      if (value) registerApp = value
    } else if (arg.startsWith("--ext=")) {
      for (const raw of arg.slice("--ext=".length).split(",")) {
        const ext = normalizeExtension(raw)
        if (ext) registerExts.push(ext)
      }
    } else if (arg === "--ext" && argv[i + 1]) {
      for (const raw of argv[++i]!.split(",")) {
        const ext = normalizeExtension(raw)
        if (ext) registerExts.push(ext)
      }
    } else if (!arg.startsWith("-") && arg.trim()) {
      positionalFiles.push(normalizeOsFileArg(arg))
    }
  }

  if (openWithPaths.length > 0 && !openWithApp) {
    throw new Error("--open-with requires --open-with-app <installationId>")
  }

  const allExplicitFiles = openWithApp ? [...openWithPaths, ...positionalFiles] : openWithPaths
  const unresolvedOsFiles = !openWithApp && positionalFiles.length > 0 ? positionalFiles : undefined

  return {
    headless,
    detach,
    webDistRoot,
    installFileAssociations,
    noInstallOsHandler,
    ...(applicationsDir ? { applicationsDir } : {}),
    ...(dataDir ? { dataDir } : {}),
    ...(allExplicitFiles.length > 0 && openWithApp
      ? {
        openWith: {
          installationId: openWithApp,
          filePaths: allExplicitFiles,
          ...(openWithWindow ? { targetWindowId: openWithWindow } : {}),
        },
      }
      : {}),
    ...(unresolvedOsFiles ? { osOpenFiles: unresolvedOsFiles } : {}),
    ...(openWithWindow ? { openWithWindowId: openWithWindow } : {}),
    ...(registerApp
      ? {
        registerAssociation: {
          installationId: registerApp,
          extensions: registerExts,
          setDefault: registerExts.length === 0,
        },
      }
      : {}),
  }
}

function stripDetachFlag(argv: readonly string[]): string[] {
  const out: string[] = []
  let afterDoubleDash = false
  for (const arg of argv) {
    if (arg === "--") {
      afterDoubleDash = true
      out.push(arg)
      continue
    }
    if (!afterDoubleDash && arg === "--detach") continue
    out.push(arg)
  }
  return out
}

async function spawnDetachedDesktopHost(
  argv: readonly string[],
  resolvedDataDir: string,
  chromiumExecutablePath?: string,
  readyTimeoutMs = 10_000,
): Promise<{ readonly pid: number; readonly port: number; readonly racedWithExistingHost: boolean }> {
  const childArgs = stripDetachFlag(argv)
  const child = spawn(process.execPath, [currentCliPath, ...childArgs], {
    detached: true,
    stdio: "ignore",
    env: chromiumExecutablePath
      ? { ...process.env, CHARIOX_DESKTOP_CHROMIUM: chromiumExecutablePath }
      : process.env,
  })
  const state: {
    spawnError: Error | null
    exitedEarly: { readonly code: number | null; readonly signal: NodeJS.Signals | null; readonly at: number } | null
  } = { spawnError: null, exitedEarly: null }
  child.once("error", err => { state.spawnError = err })
  child.once("exit", (code, signal) => { state.exitedEarly = { code, signal, at: Date.now() } })
  child.unref()

  const deadline = Date.now() + readyTimeoutMs
  const raceGraceMs = Math.min(readyTimeoutMs, 3_000)
  while (Date.now() < deadline) {
    if (state.spawnError) throw state.spawnError
    const live = await readLiveControlRecord(resolvedDataDir)
    if (live) {
      return { pid: live.pid, port: live.port, racedWithExistingHost: state.exitedEarly !== null || (child.pid !== undefined && live.pid !== child.pid) }
    }
    if (state.exitedEarly && Date.now() - state.exitedEarly.at >= raceGraceMs) {
      throw new Error(
        `Detached Chariox Desktop host exited before becoming ready (code=${state.exitedEarly.code}, signal=${state.exitedEarly.signal})`,
      )
    }
    await new Promise(resolveWait => setTimeout(resolveWait, 40))
  }
  if (state.exitedEarly) {
    throw new Error(
      `Detached Chariox Desktop host exited before becoming ready (code=${state.exitedEarly.code}, signal=${state.exitedEarly.signal})`,
    )
  }
  throw new Error(`Timed out waiting for detached Chariox Desktop host to bind control plane in ${resolvedDataDir}`)
}

export type DesktopCliLaunchResult =
  | {
    readonly mode: "registered"
    readonly configPath: string
    readonly installedManifestPath?: string
    readonly installedExecutablePath?: string
    readonly installedBundlePath?: string
  }
  | { readonly mode: "forwarded"; readonly deliveryId: string; readonly port: number; readonly installationId: string }
  | { readonly mode: "detached"; readonly pid: number; readonly port: number; readonly installationId?: string }
  | { readonly mode: "already_running"; readonly pid: number; readonly port: number }
  | { readonly mode: "started"; readonly host: RunningDesktopHost }

export async function runDesktopCli(
  argv: readonly string[],
  options?: { readonly chromiumExecutablePath?: string; readonly platform?: "darwin" | "linux" },
): Promise<DesktopCliLaunchResult> {
  const parsed = parseDesktopCliArgs(argv)
  const resolvedDataDir = parsed.dataDir ?? defaultDesktopDataDir()
  const resolvedPlatform = options?.platform ?? (process.platform === "darwin" ? "darwin" : process.platform === "linux" ? "linux" : null)

  if (parsed.registerAssociation || parsed.installFileAssociations) {
    const existing = await loadDesktopFileAssociations(resolvedDataDir)
    const nextByExt: Record<string, string> = { ...(existing.byExtension ?? {}) }
    if (parsed.registerAssociation) {
      for (const ext of parsed.registerAssociation.extensions) {
        nextByExt[ext] = parsed.registerAssociation.installationId
      }
    }
    const defaultInstallationId = parsed.registerAssociation?.setDefault
      ? parsed.registerAssociation.installationId
      : existing.defaultInstallationId
    const nextAssociations = {
      ...(defaultInstallationId ? { defaultInstallationId } : {}),
      byExtension: nextByExt,
    }
    const shouldInstallOsHandler =
      (parsed.installFileAssociations || !parsed.noInstallOsHandler)
      && resolvedPlatform !== null

    if (shouldInstallOsHandler) {
      const targetDir = parsed.applicationsDir ?? defaultOsApplicationsDir(resolvedPlatform)
      const installed = await installPlatformFileAssociations({
        platform: resolvedPlatform,
        dataDir: resolvedDataDir,
        targetDir,
        cliPath: currentCliPath,
        associations: nextAssociations,
      })
      return {
        mode: "registered",
        configPath: installed.associationsPath,
        installedManifestPath: installed.manifestPath,
        ...(installed.executablePath ? { installedExecutablePath: installed.executablePath } : {}),
        ...(installed.bundlePath ? { installedBundlePath: installed.bundlePath } : {}),
      }
    }

    const configPath = await saveDesktopFileAssociations(resolvedDataDir, nextAssociations)
    return { mode: "registered", configPath }
  }

  let resolvedOpenWith = parsed.openWith
  if (!resolvedOpenWith && parsed.osOpenFiles && parsed.osOpenFiles.length > 0) {
    const associations = await loadDesktopFileAssociations(resolvedDataDir)
    const installationId = resolveInstallationForOsFiles(parsed.osOpenFiles, associations)
    resolvedOpenWith = {
      installationId,
      filePaths: parsed.osOpenFiles,
      ...(parsed.openWithWindowId ? { targetWindowId: parsed.openWithWindowId } : {}),
    }
  }

  if (resolvedOpenWith) {
    const forwarded = await forwardOpenWithToRunningDesktop(resolvedDataDir, resolvedOpenWith)
    if (forwarded.forwarded) {
      return {
        mode: "forwarded",
        deliveryId: forwarded.deliveryId,
        port: forwarded.port,
        installationId: resolvedOpenWith.installationId,
      }
    }
  } else if (parsed.detach) {
    const live = await readLiveControlRecord(resolvedDataDir)
    if (live) {
      return { mode: "already_running", pid: live.pid, port: live.port }
    }
  }

  if (parsed.detach) {
    const detached = await spawnDetachedDesktopHost(argv, resolvedDataDir, options?.chromiumExecutablePath)
    if (detached.racedWithExistingHost) {
      if (resolvedOpenWith) {
        const forwarded = await forwardOpenWithToRunningDesktop(resolvedDataDir, resolvedOpenWith)
        if (forwarded.forwarded) {
          return {
            mode: "forwarded",
            deliveryId: forwarded.deliveryId,
            port: forwarded.port,
            installationId: resolvedOpenWith.installationId,
          }
        }
        throw new Error(`Chariox Desktop started concurrently on 127.0.0.1:${detached.port} but could not accept forwarded Open With files`)
      }
      return { mode: "already_running", pid: detached.pid, port: detached.port }
    }
    return {
      mode: "detached",
      pid: detached.pid,
      port: detached.port,
      ...(resolvedOpenWith ? { installationId: resolvedOpenWith.installationId } : {}),
    }
  }

  const host = await startDesktopHost({
    webDistRoot: parsed.webDistRoot,
    dataDir: resolvedDataDir,
    headless: parsed.headless,
    ...(options?.chromiumExecutablePath ? { chromiumExecutablePath: options.chromiumExecutablePath } : {}),
    ...(resolvedOpenWith ? { openWith: resolvedOpenWith } : {}),
  })
  return { mode: "started", host }
}

async function main(): Promise<void> {
  const result = await runDesktopCli(process.argv.slice(2))
  if (result.mode === "registered") {
    console.log(`Saved Desktop file associations in ${result.configPath}`)
    return
  }
  if (result.mode === "forwarded") {
    console.log(`Forwarded Open With delivery ${result.deliveryId} (${result.installationId}) to running Chariox Desktop on 127.0.0.1:${result.port}`)
    return
  }
  if (result.mode === "already_running") {
    console.log(`Chariox Desktop is already running on 127.0.0.1:${result.port} (PID ${result.pid})`)
    return
  }
  if (result.mode === "detached") {
    console.log(`Started detached Chariox Desktop on 127.0.0.1:${result.port} (PID ${result.pid})`)
    return
  }
  const { host } = result
  console.log(`Chariox Desktop listening on ${host.loopback.origin} (Chromium PID ${host.browser.pid})`)

  const shutdown = () => {
    void host.close().finally(() => process.exit(0))
  }
  process.once("SIGINT", shutdown)
  process.once("SIGTERM", shutdown)

  const launchedAt = Date.now()
  const exit = await host.browser.exited
  if (exit.code === 0 && exit.signal === null && Date.now() - launchedAt < 2_000) {
    console.error("Chariox Desktop is already open in another window (Chromium handed off to an existing process). Close that window and try again.")
    process.exitCode = 1
  }
  await host.close()
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  void main().catch(error => {
    console.error(error instanceof Error ? error.message : String(error))
    process.exitCode = 1
  })
}
