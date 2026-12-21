// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Dedicated Chromium launcher for Chariox Desktop (Stage 1 Plan Section 4.3.1).
// Supports durable private profiles (`0o700`), private `0o600` POST bootstrap files (zero credentials
// on Chromium's command line), AV1 hardening preferences, and exact-child teardown.
import { spawn, type ChildProcess } from "node:child_process"
import { randomBytes } from "node:crypto"
import { access, chmod, mkdir, mkdtemp, readFile, rm, stat, writeFile } from "node:fs/promises"
import { constants as fsConstants } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { isAbsolute, join, relative, resolve } from "node:path"
import { fileURLToPath, pathToFileURL } from "node:url"

import {
  buildDesktopShellChromiumArgs,
  CLIENT_VIEW_CHROMIUM_ARGS,
  CLIENT_VIEW_CHROMIUM_PREFERENCES,
} from "./av1-chromium-policy.js"

const macChromiumCandidates = [
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
  "/Applications/Chromium.app/Contents/MacOS/Chromium",
]

const linuxChromiumCandidates = [
  "/opt/google/chrome/chrome",
  "/usr/bin/google-chrome",
  "/usr/bin/google-chrome-stable",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
]

async function isExecutable(candidate: string): Promise<boolean> {
  try {
    await access(candidate, fsConstants.X_OK)
    return true
  } catch {
    return false
  }
}

/** Finds an executable Chromium/Chrome binary on the host machine. An explicit path never silently falls back to another binary. */
export async function findChromiumExecutable(explicitPath?: string): Promise<string | null> {
  if (explicitPath) {
    return (await isExecutable(explicitPath)) ? explicitPath : null
  }
  const candidates = [
    ...(process.env.CHARIOX_DESKTOP_CHROMIUM ? [process.env.CHARIOX_DESKTOP_CHROMIUM] : []),
    ...(process.platform === "darwin" ? macChromiumCandidates : linuxChromiumCandidates),
  ]
  for (const candidate of candidates) {
    if (await isExecutable(candidate)) return candidate
  }
  return null
}

/** Default private durable storage root for Chariox Desktop profile and loopback state. */
export function defaultDesktopDataDir(): string {
  const configured = process.env.CHARIOX_DESKTOP_DATA_DIR?.trim()
  return configured ? resolve(configured) : join(homedir(), ".chariox", "desktop")
}

function mergePreferences(existing: Record<string, unknown>, overrides: Record<string, unknown>): Record<string, unknown> {
  const merged: Record<string, unknown> = { ...existing }
  for (const [key, value] of Object.entries(overrides)) {
    const current = merged[key]
    if (
      value !== null
      && typeof value === "object"
      && !Array.isArray(value)
      && current !== null
      && typeof current === "object"
      && !Array.isArray(current)
    ) {
      merged[key] = mergePreferences(current as Record<string, unknown>, value as Record<string, unknown>)
    } else {
      merged[key] = value
    }
  }
  return merged
}

/** Ensures a durable private (`0o700`) Chromium profile directory and merges AV1 Preferences without clobbering IndexedDB/storage. */
export async function preparePersistentProfile(profileDir: string): Promise<string> {
  const resolved = resolve(profileDir)
  const defaultDir = join(resolved, "Default")
  await mkdir(defaultDir, { recursive: true, mode: 0o700 })
  await chmod(resolved, 0o700).catch(() => undefined)
  await chmod(defaultDir, 0o700).catch(() => undefined)
  const prefsPath = join(defaultDir, "Preferences")
  let existing: Record<string, unknown> = {}
  try {
    const parsed = JSON.parse(await readFile(prefsPath, "utf8")) as unknown
    if (parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)) {
      existing = parsed as Record<string, unknown>
    }
  } catch {
    // First run or unreadable preferences: write fresh AV1 defaults.
  }
  const nextPrefs = mergePreferences(existing, CLIENT_VIEW_CHROMIUM_PREFERENCES as unknown as Record<string, unknown>)
  await writeFile(prefsPath, JSON.stringify(nextPrefs, null, 2) + "\n", { encoding: "utf8", mode: 0o600 })
  return resolved
}

/** Creates a fresh ephemeral private profile directory pre-seeded with the frozen AV1 Chromium Preferences. */
export async function prepareRestrictedProfile(baseDir: string = tmpdir()): Promise<string> {
  const profileDir = await mkdtemp(join(baseDir, "chariox-desktop-"))
  await chmod(profileDir, 0o700).catch(() => undefined)
  return preparePersistentProfile(profileDir)
}

function escapeHtmlAttr(value: string): string {
  return value
    .replaceAll("&", "&amp;")
    .replaceAll("\"", "&quot;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
}

/**
 * Writes a private `0o600` bootstrap HTML file inside a `0o700` private directory that auto-submits
 * the one-use launch nonce to the loopback host via POST, keeping all credentials off Chromium's argv.
 */
export async function writeLaunchBootstrapFile(
  privateDir: string,
  launchEndpoint: string,
  launchNonce: string,
): Promise<string> {
  const parsed = new URL(launchEndpoint)
  if (parsed.protocol !== "http:" || parsed.hostname !== "127.0.0.1" || parsed.search || parsed.hash) {
    throw new Error("Desktop launch bootstrap endpoint must be a clean http://127.0.0.1:<port> URL")
  }
  const resolvedDir = resolve(privateDir)
  await mkdir(resolvedDir, { recursive: true, mode: 0o700 })
  await chmod(resolvedDir, 0o700).catch(() => undefined)
  const filePath = join(resolvedDir, `chariox-launch-${randomBytes(8).toString("hex")}.html`)
  const html = `<!doctype html><html><head><meta charset="utf-8"><title>Launching Chariox</title></head><body><form id="f" method="POST" action="${escapeHtmlAttr(launchEndpoint)}"><input type="hidden" name="nonce" value="${escapeHtmlAttr(launchNonce)}"></form><script>document.getElementById("f").submit();</script></body></html>`
  await writeFile(filePath, html, { encoding: "utf8", mode: 0o600 })
  return filePath
}

export interface ChromiumLaunchArgOptions {
  readonly profileDir: string
  /** Either a private `file://` bootstrap HTML path inside `profileDir` or a clean `http://127.0.0.1:<port>` URL (never carrying query credentials). */
  readonly launchUrl: string
  /** Optional parent directory permitted to contain the private `file://` bootstrap HTML. */
  readonly allowedBootstrapDir?: string
  /** When true, also include the wildcard DNS blackhole from `CLIENT_VIEW_CHROMIUM_ARGS` (offline view harness). */
  readonly isolateNetwork?: boolean
  /** Optional known relay/control-plane hostnames to exclude while keeping `MAP * ~NOTFOUND` DNS suppression active. */
  readonly allowedRelayHosts?: readonly string[]
  readonly headless?: boolean
  readonly extraArgs?: readonly string[]
}

function isContainedPath(rootDir: string, candidatePath: string): boolean {
  const rel = relative(resolve(rootDir), resolve(candidatePath))
  return rel !== "" && !rel.startsWith("..") && !isAbsolute(rel)
}

/** Builds the AV1-hardened Chromium argv targeting the private bootstrap file or loopback URL without any argv credentials. */
export function buildChromiumLaunchArgs(options: ChromiumLaunchArgOptions): string[] {
  const parsed = new URL(options.launchUrl)
  if (parsed.search || parsed.hash) {
    throw new Error("Chariox Desktop Chromium launch URL must not carry query or fragment parameters on argv")
  }
  if (parsed.protocol === "file:") {
    const filePath = fileURLToPath(parsed)
    const allowedRoot = options.allowedBootstrapDir ?? options.profileDir
    if (!isContainedPath(options.profileDir, filePath) && !isContainedPath(allowedRoot, filePath)) {
      throw new Error("Chariox Desktop file:// launch target must reside inside the private Desktop directory")
    }
  } else if (parsed.protocol !== "http:" || parsed.hostname !== "127.0.0.1") {
    throw new Error("Chariox Desktop Chromium may only launch against a private bootstrap file or 127.0.0.1 loopback URL")
  }
  const baseArgs = options.isolateNetwork
    ? CLIENT_VIEW_CHROMIUM_ARGS
    : buildDesktopShellChromiumArgs(options.allowedRelayHosts ? { allowedRelayHosts: options.allowedRelayHosts } : undefined)
  return [
    ...baseArgs,
    `--user-data-dir=${options.profileDir}`,
    ...(options.headless ? ["--headless=new", "--disable-gpu"] : []),
    ...(options.extraArgs ?? []),
    options.headless ? options.launchUrl : `--app=${options.launchUrl}`,
  ]
}

export interface LaunchedChromium {
  readonly pid: number
  readonly profileDir: string
  readonly persistentProfile: boolean
  readonly bootstrapFilePath?: string
  readonly executablePath: string
  readonly args: readonly string[]
  readonly child: ChildProcess
  readonly exited: Promise<{ readonly code: number | null; readonly signal: NodeJS.Signals | null }>
  close(graceMs?: number): Promise<void>
}

export interface LaunchChromiumOptions {
  /** Direct loopback URL without credentials (used when `launchBootstrap` is not provided). */
  readonly launchUrl?: string
  /** Private POST bootstrap target written as a `0o600` HTML file inside the private Desktop directory. */
  readonly launchBootstrap?: {
    readonly launchEndpoint: string
    readonly launchNonce: string
    readonly privateDir?: string
  }
  readonly executablePath?: string
  /** Durable Chromium `--user-data-dir` path (preserved across quit & restart). */
  readonly profileDir?: string
  /** Base directory for an ephemeral profile when `profileDir` is omitted (deleted on close). */
  readonly profileBaseDir?: string
  readonly isolateNetwork?: boolean
  readonly allowedRelayHosts?: readonly string[]
  readonly headless?: boolean
  readonly extraArgs?: readonly string[]
}

async function pathExists(target: string): Promise<boolean> {
  try {
    await stat(target)
    return true
  } catch {
    return false
  }
}

/** Spawns a dedicated hardened Chromium process with supervised teardown and private bootstrap cleanup. */
export async function launchRestrictedChromium(options: LaunchChromiumOptions): Promise<LaunchedChromium> {
  const executablePath = await findChromiumExecutable(options.executablePath)
  if (!executablePath) {
    throw new Error("Could not find a Chromium or Google Chrome executable; set CHARIOX_DESKTOP_CHROMIUM")
  }
  const persistentProfile = Boolean(options.profileDir)
  const profileExistedBefore = options.profileDir ? await pathExists(options.profileDir) : false
  const profileDir = options.profileDir
    ? await preparePersistentProfile(options.profileDir)
    : await prepareRestrictedProfile(options.profileBaseDir)

  let bootstrapFilePath: string | undefined
  let resolvedLaunchUrl: string
  try {
    if (options.launchBootstrap) {
      const bootstrapDir = options.launchBootstrap.privateDir ?? profileDir
      bootstrapFilePath = await writeLaunchBootstrapFile(
        bootstrapDir,
        options.launchBootstrap.launchEndpoint,
        options.launchBootstrap.launchNonce,
      )
      resolvedLaunchUrl = pathToFileURL(bootstrapFilePath).href
    } else if (options.launchUrl) {
      resolvedLaunchUrl = options.launchUrl
    } else {
      throw new Error("launchRestrictedChromium requires either launchBootstrap or launchUrl")
    }
  } catch (error) {
    if (!persistentProfile && !profileExistedBefore) {
      await rm(profileDir, { recursive: true, force: true }).catch(() => undefined)
    }
    throw error
  }

  const cleanupOnSpawnFailure = async () => {
    if (bootstrapFilePath) await rm(bootstrapFilePath, { force: true }).catch(() => undefined)
    if (!persistentProfile) await rm(profileDir, { recursive: true, force: true }).catch(() => undefined)
  }

  let args: string[]
  try {
    args = buildChromiumLaunchArgs({
      profileDir,
      launchUrl: resolvedLaunchUrl,
      allowedBootstrapDir: options.launchBootstrap?.privateDir ?? profileDir,
      ...(options.isolateNetwork !== undefined ? { isolateNetwork: options.isolateNetwork } : {}),
      ...(options.allowedRelayHosts ? { allowedRelayHosts: options.allowedRelayHosts } : {}),
      ...(options.headless !== undefined ? { headless: options.headless } : {}),
      ...(options.extraArgs !== undefined ? { extraArgs: options.extraArgs } : {}),
    })
  } catch (error) {
    await cleanupOnSpawnFailure()
    throw error
  }

  let child: ChildProcess
  try {
    child = spawn(executablePath, args, { stdio: "ignore", detached: false })
  } catch (error) {
    await cleanupOnSpawnFailure()
    throw error
  }

  // Wait for spawn vs asynchronous error immediately so a bad executable never emits an unhandled error event.
  try {
    await new Promise<void>((resolveSpawn, rejectSpawn) => {
      const onSpawn = () => {
        child.removeListener("error", onError)
        resolveSpawn()
      }
      const onError = (error: Error) => {
        child.removeListener("spawn", onSpawn)
        rejectSpawn(error)
      }
      child.once("spawn", onSpawn)
      child.once("error", onError)
    })
  } catch (error) {
    await cleanupOnSpawnFailure()
    throw error
  }

  const pid = child.pid
  if (!pid) {
    await cleanupOnSpawnFailure()
    throw new Error("Failed to start restricted Chromium process")
  }

  let finished = false
  const exited = new Promise<{ readonly code: number | null; readonly signal: NodeJS.Signals | null }>(resolveExit => {
    const done = (code: number | null, signal: NodeJS.Signals | null) => {
      if (finished) return
      finished = true
      resolveExit({ code, signal })
    }
    child.once("exit", (code, signal) => done(code, signal))
    child.once("error", () => done(-1, null))
  })

  let cleaned = false
  const close = async (graceMs = 3000): Promise<void> => {
    if (!finished) {
      try {
        child.kill("SIGTERM")
      } catch {
        // Already exited.
      }
      const escalated = setTimeout(() => {
        if (!finished) {
          try {
            child.kill("SIGKILL")
          } catch {
            // Already exited.
          }
        }
      }, graceMs)
      await exited
      clearTimeout(escalated)
    }
    if (!cleaned) {
      cleaned = true
      if (bootstrapFilePath) {
        await rm(bootstrapFilePath, { force: true }).catch(() => undefined)
      }
      if (!persistentProfile) {
        await rm(profileDir, { recursive: true, force: true }).catch(() => undefined)
      }
    }
  }

  return {
    pid,
    profileDir,
    persistentProfile,
    ...(bootstrapFilePath ? { bootstrapFilePath } : {}),
    executablePath,
    args,
    child,
    exited,
    close,
  }
}
