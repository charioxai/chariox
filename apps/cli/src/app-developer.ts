import { execFile } from "node:child_process"
import { constants } from "node:fs"
import { access, realpath, stat } from "node:fs/promises"
import { dirname, isAbsolute, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "@chariox/kernel-client"
import { releaseVersion } from "./release-build.js"

const commands = new Set(["create", "keygen", "manifest", "validate", "pack", "dev-pack", "inspect"])
const protocolCommands = new Set(["create", "manifest", "validate", "pack", "dev-pack"])
const maxOutputBytes = 2 * 1024 * 1024

export type AppDeveloperDeps = {
  locateBinary: () => Promise<string>
  execute: (binary: string, args: readonly string[]) => Promise<{ status: number, stdout: string }>
  write: (text: string) => void
}

export function isAppDeveloperCommand(action: string | undefined): boolean {
  return action !== undefined && commands.has(action)
}

export function defaultAppDeveloperDeps(write: (text: string) => void = (text) => { process.stdout.write(text) }): AppDeveloperDeps {
  return { locateBinary: () => locateAppPackageBinary(), execute: executePackageCommand, write }
}

/** No kernel connection, shell, dependency installation or implicit Cargo build. */
export async function runAppDeveloperCommand(
  args: readonly string[],
  deps: AppDeveloperDeps = defaultAppDeveloperDeps(),
): Promise<boolean> {
  const action = args[0]
  if (!isAppDeveloperCommand(action)) return false
  if (args.length > 64 || args.some((value) => Buffer.byteLength(value) > 4096 || value.includes("\0"))) {
    throw new Error("App developer command arguments exceed their bounds")
  }
  if (args.includes("--kernel-protocol") || args.some((value) => value.startsWith("--kernel-protocol="))) {
    throw new Error("The Chariox CLI supplies its current protocol; use chariox-app-package directly to select another contract.")
  }
  const command = [...args]
  if (protocolCommands.has(action!) && !args.includes("--help")) {
    command.push("--kernel-protocol", String(LOCAL_DAEMON_PROTOCOL_VERSION))
  }
  const response = await deps.execute(await deps.locateBinary(), command)
  if (Buffer.byteLength(response.stdout) > maxOutputBytes) throw new Error("App package tool exceeded its output limit")
  let value: unknown
  try { value = JSON.parse(response.stdout) } catch { throw new Error("App package tool returned an invalid response") }
  if (
    !value || typeof value !== "object" || Array.isArray(value)
    || !Object.hasOwn(value, "ok") || typeof (value as { ok?: unknown }).ok !== "boolean"
  ) {
    throw new Error("App package tool returned an invalid response")
  }
  const record = value as Record<string, unknown>
  if (response.status !== 0 || !record.ok) {
    const error = Object.hasOwn(record, "error") && record.error && typeof record.error === "object" && !Array.isArray(record.error)
      ? (record.error as Record<string, unknown>)
      : undefined
    if (error && Object.hasOwn(error, "code") && typeof error.code === "string" && Object.hasOwn(error, "message") && typeof error.message === "string") {
      throw new Error(`${error.code}: ${error.message}`)
    }
    throw new Error("App package command failed")
  }
  if (!Object.hasOwn(record, "result")) throw new Error("App package tool returned an invalid response")
  deps.write(`${JSON.stringify(record.result, null, 2)}\n`)
  return true
}

export type PackedAppPackage = { appId: string, version: string, packageDigest: string }

/**
 * `app pack` with the CLI's own protocol, returning its result instead of printing it.
 * The helper verifies the archive with the installer's verifier before writing it.
 */
export async function packAppPackage(
  options: { bundle: string, manifest: string, key?: string, output: string },
  deps: Omit<AppDeveloperDeps, "write"> = defaultAppDeveloperDeps(),
): Promise<PackedAppPackage> {
  let printed = ""
  await runAppDeveloperCommand(
    [options.key ? "pack" : "dev-pack", "--bundle", options.bundle, "--manifest", options.manifest, ...(options.key ? ["--key", options.key] : []), "--output", options.output],
    { ...deps, write: (text) => { printed += text } },
  )
  let raw: unknown
  try { raw = JSON.parse(printed) } catch { throw new Error("App package tool returned an invalid pack result") }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("App package tool returned an invalid pack result")
  }
  const result = raw as Record<string, unknown>
  const manifest = Object.hasOwn(result, "manifest") && result.manifest && typeof result.manifest === "object" && !Array.isArray(result.manifest)
    ? (result.manifest as Record<string, unknown>)
    : undefined
  const appId = manifest && Object.hasOwn(manifest, "appId") ? manifest.appId : undefined
  const version = manifest && Object.hasOwn(manifest, "version") ? manifest.version : undefined
  const packageDigest = Object.hasOwn(result, "packageDigest") ? result.packageDigest : undefined
  if (
    typeof appId !== "string" || !appId.trim()
    || typeof version !== "string" || !version.trim()
    || typeof packageDigest !== "string" || !/^sha256:[0-9a-f]{64}$/.test(packageDigest)
  ) {
    throw new Error("App package tool returned an invalid pack result")
  }
  return { appId, version, packageDigest }
}

async function executable(path: string): Promise<string | undefined> {
  try {
    const selected = await realpath(path)
    if (!(await stat(selected)).isFile()) return undefined
    await access(selected, constants.X_OK)
    return selected
  } catch { return undefined }
}

export async function locateAppPackageBinary(
  env: NodeJS.ProcessEnv = process.env,
  moduleUrl: string = import.meta.url,
  release: { version: string | undefined, executable: string } = { version: releaseVersion, executable: process.execPath },
): Promise<string> {
  const explicit = env.CHARIOX_APP_PACKAGE_BIN?.trim()
  if (explicit) {
    if (!isAbsolute(explicit) || explicit.includes("\0")) throw new Error("CHARIOX_APP_PACKAGE_BIN must be an absolute executable path")
    const selected = await executable(explicit)
    if (!selected) throw new Error("CHARIOX_APP_PACKAGE_BIN is not an executable file")
    return selected
  }
  // The compiled release executable uses the tool its release bundle ships beside it.
  if (release.version !== undefined) {
    const self = await realpath(release.executable).catch(() => undefined)
    const selected = self && await executable(join(dirname(self), "chariox-app-package"))
    if (selected) return selected
  }
  // A source checkout is derived from this module, never the user's cwd or PATH.
  const repository = fileURLToPath(new URL("../../../", moduleUrl))
  const checkout = await stat(join(repository, "packages/app-package/Cargo.toml")).then((entry) => entry.isFile(), () => false)
  const fromTarget = async (target: string) => {
    for (const profile of ["release", "debug"]) {
      const selected = await executable(join(target, profile, "chariox-app-package"))
      if (selected) return selected
    }
    return undefined
  }
  if (checkout && env.CARGO_TARGET_DIR?.trim()) {
    const selected = await fromTarget(resolve(repository, env.CARGO_TARGET_DIR.trim()))
    if (selected) return selected
  }
  const installed = await executable("/usr/local/bin/chariox-app-package")
  if (installed) return installed
  if (checkout) {
    const selected = await fromTarget(join(repository, "target"))
    if (selected) return selected
  }
  throw new Error("The App developer tool is not installed. Install the matching Chariox release, or build chariox-app-package in the source checkout and set CHARIOX_APP_PACKAGE_BIN to its absolute path.")
}

function executePackageCommand(binary: string, args: readonly string[]): Promise<{ status: number, stdout: string }> {
  return new Promise((resolve, reject) => {
    execFile(binary, [...args], { encoding: "utf8", maxBuffer: maxOutputBytes, timeout: 120_000 }, (error, stdout) => {
      if (error && typeof error.code !== "number") {
        reject(new Error("App package tool could not run or exceeded its output/time limit"))
      } else {
        resolve({ status: error ? Number(error.code) : 0, stdout })
      }
    })
  })
}
