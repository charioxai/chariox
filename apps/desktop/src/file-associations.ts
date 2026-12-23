// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Platform OS file-association manifests, native open-document launchers (macOS compiled `osacompile`
// Mach-O `.app` droplet bundle with `CFBundleDocumentTypes` + `on open` AppleEvent handler, Linux
// FreeDesktop `.desktop` `Exec=... %F`), and durable per-extension target App routing (`desktop-open-with.json`)
// for Chariox Desktop (FILES-OPEN-01).
import { execFile } from "node:child_process"
import { randomBytes } from "node:crypto"
import { chmod, mkdir, readFile, rename, rm, writeFile } from "node:fs/promises"
import { homedir } from "node:os"
import { extname, join, resolve } from "node:path"
import { fileURLToPath } from "node:url"
import { promisify } from "node:util"

const execFileAsync = promisify(execFile)

export const DESKTOP_FILE_ASSOCIATIONS_FILE = "desktop-open-with.json"

export function defaultOsApplicationsDir(platform: "darwin" | "linux"): string {
  if (platform === "darwin") return join(homedir(), "Applications")
  const xdgDataHome = process.env.XDG_DATA_HOME?.trim()
  return join(xdgDataHome || join(homedir(), ".local", "share"), "applications")
}

export interface DesktopDocumentTypeSpec {
  readonly name: string
  readonly extensions: readonly string[]
  readonly mimeTypes: readonly string[]
  readonly utis: readonly string[]
}

export const DESKTOP_SUPPORTED_DOCUMENT_TYPES: readonly DesktopDocumentTypeSpec[] = Object.freeze([
  { name: "Markdown Document", extensions: ["md"], mimeTypes: ["text/markdown"], utis: ["net.daringfireball.markdown", "public.plain-text"] },
  { name: "Plain Text Document", extensions: ["txt"], mimeTypes: ["text/plain"], utis: ["public.plain-text"] },
  { name: "CSV Table", extensions: ["csv"], mimeTypes: ["text/csv"], utis: ["public.comma-separated-values-text"] },
  { name: "JSON Document", extensions: ["json"], mimeTypes: ["application/json"], utis: ["public.json"] },
  { name: "HTML Document", extensions: ["html"], mimeTypes: ["text/html"], utis: ["public.html"] },
  { name: "PDF Document", extensions: ["pdf"], mimeTypes: ["application/pdf"], utis: ["com.adobe.pdf"] },
  { name: "Image Document", extensions: ["png", "jpg", "jpeg", "svg"], mimeTypes: ["image/png", "image/jpeg", "image/svg+xml"], utis: ["public.png", "public.jpeg", "public.svg-image"] },
])

export interface DesktopFileAssociationsConfig {
  readonly defaultInstallationId?: string
  /** Map from lowercase dot-prefixed extension (e.g. `.md`) to target App `installationId`. */
  readonly byExtension?: Readonly<Record<string, string>>
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;")
}

function quoteShellArg(value: string): string {
  return `'${value.replace(/'/g, "'\\''")}'`
}

function quoteDesktopExecArg(value: string): string {
  const escaped = value.replace(/([\\"`$])/g, "\\$1").replace(/%/g, "%%")
  return `"${escaped}"`
}

export function normalizeExtension(raw: string): string | null {
  const trimmed = raw.trim().toLowerCase()
  if (!trimmed) return null
  const prefixed = trimmed.startsWith(".") ? trimmed : `.${trimmed}`
  return /^\.[a-z0-9]{1,16}$/.test(prefixed) ? prefixed : null
}

/** Converts an OS file argument (either a POSIX path or a `file://` URI passed by desktop managers) to an absolute path. */
export function normalizeOsFileArg(raw: string): string {
  const trimmed = raw.trim()
  if (trimmed.startsWith("file://")) {
    return resolve(fileURLToPath(trimmed))
  }
  return resolve(trimmed)
}

export async function saveDesktopFileAssociations(
  dataDir: string,
  config: DesktopFileAssociationsConfig,
): Promise<string> {
  const resolvedDir = resolve(dataDir)
  await mkdir(resolvedDir, { recursive: true, mode: 0o700 })
  const normalizedByExt: Record<string, string> = {}
  if (config.byExtension) {
    for (const [rawExt, rawId] of Object.entries(config.byExtension)) {
      const ext = normalizeExtension(rawExt)
      const id = rawId.trim()
      if (ext && id) normalizedByExt[ext] = id
    }
  }
  const normalized: DesktopFileAssociationsConfig = {
    ...(config.defaultInstallationId?.trim() ? { defaultInstallationId: config.defaultInstallationId.trim() } : {}),
    ...(Object.keys(normalizedByExt).length > 0 ? { byExtension: normalizedByExt } : {}),
  }
  const configPath = join(resolvedDir, DESKTOP_FILE_ASSOCIATIONS_FILE)
  const tmpPath = `${configPath}.${process.pid}.${randomBytes(8).toString("hex")}.tmp`
  await writeFile(tmpPath, `${JSON.stringify(normalized, null, 2)}\n`, { mode: 0o600 })
  await chmod(tmpPath, 0o600).catch(() => undefined)
  try {
    await rename(tmpPath, configPath)
  } catch (error) {
    await rm(tmpPath, { force: true }).catch(() => undefined)
    throw error
  }
  return configPath
}

export async function loadDesktopFileAssociations(dataDir: string): Promise<DesktopFileAssociationsConfig> {
  const configPath = join(resolve(dataDir), DESKTOP_FILE_ASSOCIATIONS_FILE)
  try {
    const parsed = JSON.parse(await readFile(configPath, "utf8")) as Partial<DesktopFileAssociationsConfig>
    const byExtension: Record<string, string> = {}
    if (parsed.byExtension && typeof parsed.byExtension === "object") {
      for (const [rawExt, rawId] of Object.entries(parsed.byExtension)) {
        const ext = normalizeExtension(rawExt)
        if (ext && typeof rawId === "string" && rawId.trim()) {
          byExtension[ext] = rawId.trim()
        }
      }
    }
    return {
      ...(typeof parsed.defaultInstallationId === "string" && parsed.defaultInstallationId.trim()
        ? { defaultInstallationId: parsed.defaultInstallationId.trim() }
        : {}),
      ...(Object.keys(byExtension).length > 0 ? { byExtension } : {}),
    }
  } catch {
    return {}
  }
}

export function resolveInstallationForOsFiles(
  filePaths: readonly string[],
  config: DesktopFileAssociationsConfig,
): string {
  const matched = new Set<string>()
  for (const filePath of filePaths) {
    const ext = normalizeExtension(extname(filePath))
    const mapped = (ext && config.byExtension?.[ext]) || config.defaultInstallationId
    if (!mapped) {
      throw new Error(
        `No Chariox App file association configured for ${filePath}. `
        + `Pass --open-with-app <installationId> or register an association with --register-open-with-app <installationId>.`,
      )
    }
    matched.add(mapped)
  }
  if (matched.size !== 1) {
    throw new Error(
      `Selected files map to multiple Chariox Apps (${[...matched].join(", ")}). Open each App's files separately or specify --open-with-app <installationId>.`,
    )
  }
  return [...matched][0]!
}

export function buildMacOsInfoPlist(options?: {
  readonly bundleId?: string
  readonly displayName?: string
  readonly executableName?: string
  readonly signature?: string
  readonly version?: string
}): string {
  const bundleId = options?.bundleId ?? "ai.chariox.desktop"
  const displayName = options?.displayName ?? "Chariox Desktop"
  const executableName = options?.executableName ?? "droplet"
  const signature = options?.signature ?? "dplt"
  const version = options?.version ?? "0.1.0"
  const docTypesXml = DESKTOP_SUPPORTED_DOCUMENT_TYPES.map(doc => `      <dict>
        <key>CFBundleTypeName</key>
        <string>${escapeXml(doc.name)}</string>
        <key>CFBundleTypeRole</key>
        <string>Editor</string>
        <key>LSHandlerRank</key>
        <string>Alternate</string>
        <key>CFBundleTypeExtensions</key>
        <array>
${doc.extensions.map(ext => `          <string>${escapeXml(ext)}</string>`).join("\n")}
        </array>
        <key>LSItemContentTypes</key>
        <array>
${doc.utis.map(uti => `          <string>${escapeXml(uti)}</string>`).join("\n")}
        </array>
      </dict>`).join("\n")

  return `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
  <dict>
    <key>CFBundleAllowMixedLocalizations</key>
    <true/>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>${escapeXml(displayName)}</string>
    <key>CFBundleExecutable</key>
    <string>${escapeXml(executableName)}</string>
    <key>CFBundleIdentifier</key>
    <string>${escapeXml(bundleId)}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>${escapeXml(displayName)}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${escapeXml(version)}</string>
    <key>CFBundleSignature</key>
    <string>${escapeXml(signature)}</string>
    <key>CFBundleVersion</key>
    <string>${escapeXml(version)}</string>
    <key>CFBundleDocumentTypes</key>
    <array>
${docTypesXml}
    </array>
  </dict>
</plist>
`
}

export function buildMacOsOpenDocumentLauncher(options: {
  readonly nodePath: string
  readonly cliPath: string
  readonly dataDir: string
}): string {
  return `#!/bin/sh
set -eu
exec ${quoteShellArg(options.nodePath)} ${quoteShellArg(options.cliPath)} --detach --data-dir ${quoteShellArg(resolve(options.dataDir))} -- "$@"
`
}

export function buildMacOsOpenDocumentAppleScript(options: {
  readonly launcherPath: string
}): string {
  const quotedLauncher = JSON.stringify(quoteShellArg(resolve(options.launcherPath)))
  return `on open theFiles
  set args to ""
  repeat with aFile in theFiles
    set args to args & " " & quoted form of POSIX path of aFile
  end repeat
  do shell script ${quotedLauncher} & args
end open

on run
  do shell script ${quotedLauncher}
end run
`
}

export function buildLinuxDesktopEntry(options: {
  readonly nodePath: string
  readonly cliPath: string
  readonly dataDir: string
  readonly displayName?: string
}): string {
  const displayName = options.displayName ?? "Chariox Desktop"
  const mimeList = DESKTOP_SUPPORTED_DOCUMENT_TYPES.flatMap(doc => doc.mimeTypes).join(";")
  const execLine = `${quoteDesktopExecArg(options.nodePath)} ${quoteDesktopExecArg(options.cliPath)} --data-dir ${quoteDesktopExecArg(resolve(options.dataDir))} -- %F`
  return `[Desktop Entry]
Version=1.0
Type=Application
Name=${displayName}
Comment=Chariox Desktop with isolated App Views
Exec=${execLine}
Terminal=false
Categories=Development;Utility;
MimeType=${mimeList};
`
}

export interface InstalledPlatformFileAssociations {
  readonly manifestPath: string
  readonly launcherPath?: string
  readonly executablePath?: string
  readonly bundlePath?: string
  readonly associationsPath: string
}

export async function installPlatformFileAssociations(options: {
  readonly platform: "darwin" | "linux"
  readonly dataDir: string
  readonly targetDir: string
  readonly cliPath: string
  readonly nodePath?: string
  readonly associations?: DesktopFileAssociationsConfig
}): Promise<InstalledPlatformFileAssociations> {
  const nodePath = options.nodePath ?? process.execPath
  const resolvedTargetDir = resolve(options.targetDir)
  const associationsPath = await saveDesktopFileAssociations(options.dataDir, options.associations ?? {})

  if (options.platform === "darwin") {
    await mkdir(resolvedTargetDir, { recursive: true })
    const appBundleDir = join(resolvedTargetDir, "Chariox Desktop.app")
    const contentsDir = join(appBundleDir, "Contents")
    const resourcesDir = join(contentsDir, "Resources")
    const launcherPath = join(resourcesDir, "open-with-forward.sh")
    const tmpScriptPath = join(resolvedTargetDir, `.chariox-open-document-${process.pid}-${randomBytes(6).toString("hex")}.applescript`)

    await writeFile(tmpScriptPath, buildMacOsOpenDocumentAppleScript({ launcherPath }), "utf8")
    try {
      await rm(appBundleDir, { recursive: true, force: true })
      // Compile a real macOS Mach-O droplet `.app` bundle via `/usr/bin/osacompile` so macOS LaunchServices
      // dispatches `kAEOpenDocuments` AppleEvents directly to `on open theFiles` when files are opened with Chariox Desktop.
      await execFileAsync("/usr/bin/osacompile", ["-o", appBundleDir, tmpScriptPath])
    } finally {
      await rm(tmpScriptPath, { force: true }).catch(() => undefined)
    }

    await mkdir(resourcesDir, { recursive: true })
    await writeFile(launcherPath, buildMacOsOpenDocumentLauncher({ nodePath, cliPath: options.cliPath, dataDir: options.dataDir }), { mode: 0o755 })
    await chmod(launcherPath, 0o755).catch(() => undefined)

    const manifestPath = join(contentsDir, "Info.plist")
    const existingPlist = await readFile(manifestPath, "utf8").catch(() => "")
    const executableMatch = /<key>CFBundleExecutable<\/key>\s*<string>([^<]+)<\/string>/.exec(existingPlist)
    const executableName = executableMatch?.[1]?.trim() || "droplet"
    const signatureMatch = /<key>CFBundleSignature<\/key>\s*<string>([^<]+)<\/string>/.exec(existingPlist)
    const signature = signatureMatch?.[1]?.trim() || "dplt"
    await writeFile(manifestPath, buildMacOsInfoPlist({ executableName, signature }), "utf8")

    // Re-seal the ad-hoc macOS code signature after writing Info.plist and open-with-forward.sh
    // so `codesign --verify --deep --strict` and LaunchServices accept the customized `.app` bundle.
    await execFileAsync("/usr/bin/codesign", ["--force", "--sign", "-", appBundleDir])

    return {
      manifestPath,
      launcherPath,
      executablePath: join(contentsDir, "MacOS", executableName),
      bundlePath: appBundleDir,
      associationsPath,
    }
  }

  await mkdir(resolvedTargetDir, { recursive: true })
  const manifestPath = join(resolvedTargetDir, "chariox-desktop.desktop")
  await writeFile(
    manifestPath,
    buildLinuxDesktopEntry({ nodePath, cliPath: options.cliPath, dataDir: options.dataDir }),
    "utf8",
  )
  return { manifestPath, associationsPath }
}
