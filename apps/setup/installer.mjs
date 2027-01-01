// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: self-setup uses the machine installer's verified lifecycle.
import { createHash, verify } from "node:crypto"
import { spawn } from "node:child_process"
import { copyFile, lstat, mkdir, mkdtemp, readFile, readlink, realpath, rename, rm, symlink, writeFile } from "node:fs/promises"
import { join } from "node:path"
import { prepareHost, withdrawHost } from "./machine/host.mjs"
import { runMachine, command, regular, tree, validateRequest, requireUserManager } from "./machine/remote.mjs"
import { download, publicUrl } from "./download.mjs"
import { prepareProviders, upgradeProviderEnvironment } from "./providers.mjs"
import { prepareNode, removeNode, restoreNode } from "./node.mjs"
import { launchdDefinition, launchdManager } from "./launchd.mjs"
import { publicKeyFromHex, verifyBundle } from "../../scripts/release-bundle.mjs"

export { publicUrl } from "./download.mjs"

const fail = message => { throw new Error(message) }
export function targetPlatform(os = process.platform, arch = process.arch) {
  const value = `${os}-${arch}`
  if (!["linux-x64", "linux-arm64", "darwin-arm64"].includes(value)) fail("supported Setup targets are Linux x86_64, Linux arm64 and macOS arm64")
  return value
}
const sha = bytes => createHash("sha256").update(bytes).digest("hex")
export function bundleAdapter({ version, platform, extractorSource }) {
  const adapter = {
    kernelPath: "bin/chariox-kernel", manifestPath: "manifest.json",
    async extract(image, stage) {
      if (!extractorSource) fail("bounded release extractor missing")
      const helper = join(stage, "extract-release.py")
      await writeFile(helper, extractorSource, { mode: 0o600 })
      const unpacked = join(stage, "unpacked")
      await command("python3", [helper, join(stage, "release.tar.gz"), unpacked])
      // Public release archives carry exactly one versioned top-level directory.
      const { readdir } = await import("node:fs/promises")
      const name = `chariox-${version}-${platform}`
      if (JSON.stringify(await readdir(unpacked)) !== JSON.stringify([name])) fail("unexpected release archive layout")
      await rename(join(unpacked, name), image)
    },
    async verify(image, digest, pins) {
      await adapter.verifyInstalled(image, digest, pins)
      const { files } = JSON.parse(await readFile(join(image, "manifest.json")))
      for (const name of ["chariox", "chariox-kernel", "chariox-setup"]) if (!files.some(file => file.path === `bin/${name}`)) fail("chosen release does not carry CLI, kernel and Setup together")
      if (!files.some(file => file.path === "share/chariox/agent-trigger-gateway/agent-trigger-main.mjs")) fail("chosen release does not carry the local HTTP trigger server")
      if (!files.some(file => file.path === "share/chariox/agent-trigger-gateway/workflow-publication-main.mjs")) fail("chosen release does not carry the workflow trigger server")
    },
    // A release that is already installed may be older than a part that Setup expects of a new one.
    async verifyInstalled(image, digest, pins) {
      const key = (await regular(join(pins, "release-public-pin"), 128)).toString().trim()
      const receipt = await verifyBundle(image, key)
      if (`sha256:${receipt.manifestSha256}` !== digest || receipt.platform !== platform) fail("release identity/platform does not match selection")
      // Execute permissions come from the verified inventory, not unsigned tar modes.
      const manifest = JSON.parse(await readFile(join(image, "manifest.json")))
      const { chmod } = await import("node:fs/promises")
      for (const entry of manifest.files) {
        if (!/^(0[4567][0-7]{2})$/.test(entry.mode)) fail("invalid signed release mode")
        await chmod(join(image, entry.path), Number.parseInt(entry.mode, 8) & 0o755)
      }
    },
  }
  return adapter
}
export async function prepareRelease({ stage, version, platform, releaseBase, publicKeyHex }) {
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version ?? "")) fail("a pinned release version is required")
  publicKeyFromHex(publicKeyHex)
  const base = `${publicUrl(releaseBase)}/v${version}/chariox-${version}-${platform}`
  await download(`${base}.manifest.json`, join(stage, "manifest.json"), 16 << 20)
  await download(`${base}.manifest.sig`, join(stage, "manifest.sig"), 128)
  const bytes = await readFile(join(stage, "manifest.json")), sig = await readFile(join(stage, "manifest.sig"), "utf8")
  if (!/^[a-f0-9]{128}$/.test(sig) || !verify(null, bytes, publicKeyFromHex(publicKeyHex), Buffer.from(sig, "hex"))) fail("release signature refused")
  const manifest = JSON.parse(bytes)
  if (manifest.schema !== "chariox.release-bundle.v1" || manifest.version !== version || manifest.platform !== platform) fail("release identity/platform refused")
  await writeFile(join(stage, "release-public-pin"), publicKeyHex, { mode: 0o600 })
  // The distribution bundle's independently pinned key also signs the runtime key inventory.
  await writeFile(join(stage, "builder-public-pin"), publicKeyHex, { mode: 0o600 })
  await download(`${base}.tar.gz`, join(stage, "release.tar.gz"), 2 * 1024 ** 3)
  return `sha256:${sha(bytes)}`
}
// MP-11: own child only; bounded stdout, no stderr or credential forwarding.
export async function deviceEnroll(binary, input, env, openBrowser, notice) {
  const child = spawn(binary, ["--owner-managed-device-enroll-stdin"], { env, stdio: ["pipe", "pipe", "ignore"] })
  const stop = () => {
    if (child.exitCode !== null || child.signalCode !== null) return
    if (!Number.isSafeInteger(child.pid) || child.pid <= 1) fail("refusing unsafe Setup process signal")
    child.kill("SIGKILL")
  }
  child.stdin.on("error", () => {})
  child.stdin.end(JSON.stringify(input))
  let buffer = "", identity, failure, total = 0, sawCode = false
  let pending = Promise.resolve()
  child.stdout.on("data", chunk => {
    total += chunk.length
    if (total > 16384) { failure = new Error("bounded enrollment output exceeded"); stop(); return }
    buffer += chunk.toString("utf8")
    let index
    while ((index = buffer.indexOf("\n")) >= 0) {
      const line = buffer.slice(0, index); buffer = buffer.slice(index + 1)
      pending = pending.then(async () => {
        const value = JSON.parse(line)
        if (value.verificationUrl) {
          const url = new URL(value.verificationUrl), api = new URL(input.apiUrl)
          if (url.origin !== api.origin || url.username || url.password || typeof value.userCode !== "string") fail("invalid device approval URL")
          sawCode = true
          notice(`Approve this machine: ${value.verificationUrl}\nCode: ${value.userCode}`)
          await openBrowser(value.verificationUrl)
        } else if (value.error === "code_expired") {
          failure = new Error("the sign-in code expired; run Setup again for a new one")
          stop()
        } else if (value.error === "access_denied") {
          failure = new Error("the sign-in request was declined; run Setup again to try again")
          stop()
        } else if (value.kernelId && value.machineId && value.userId && value.publicKeyThumbprint) identity = value
        else fail("invalid enrollment output")
      }).catch(() => { failure = new Error("device enrollment failed"); stop() })
    }
  })
  const timer = setTimeout(() => {
    failure = new Error(sawCode ? "the sign-in code expired; run Setup again for a new one" : "device enrollment timed out")
    stop()
  }, 660_000)
  // The person may stop here, or lose the connection. End the wait, so that Setup puts everything back in order.
  const signals = ["SIGINT", "SIGTERM", "SIGHUP"]
  const stopped = () => { failure = new Error("Setup was stopped before this machine was approved. Start it again at any time."); stop() }
  for (const signal of signals) process.once(signal, stopped)
  try {
    await new Promise((yes, no) => {
      child.once("error", () => no(new Error("kernel could not start enrollment")))
      child.once("close", code => {
        void pending.then(() => code === 0 ? yes() : no(failure ?? new Error("kernel enrollment refused")))
      })
    })
    await pending
    if (failure || !identity || buffer.trim()) throw failure ?? new Error("kernel enrollment incomplete")
    return identity
  } finally {
    clearTimeout(timer)
    for (const signal of signals) process.off(signal, stopped)
    if (child.exitCode === null && child.signalCode === null) stop()
  }
}
function kernelHome(home, id) { return `${home}/.chariox/dev/machines/${id}` }
function kernelEnv(home, id, port) {
  const env = { ...process.env, HOME: home }
  for (const name of Object.keys(env)) if (name.startsWith("CHARIOX_")) delete env[name]
  return { ...env, CHARIOX_HOME: kernelHome(home, id), CHARIOX_KERNEL_HOST: "127.0.0.1", CHARIOX_KERNEL_PORT: String(port), CHARIOX_MCP_HOST: "127.0.0.1", CHARIOX_MCP_PORT: String(port + 1) }
}
// Write `[store] url` when Setup was invoked with `--store-url`, preserving existing settings and any owner-chosen URL.
async function writeStoreUrlConfig(home, id, storeUrl) {
  const dir = kernelHome(home, id)
  await mkdir(dir, { recursive: true, mode: 0o700 })
  const file = join(dir, "config.toml")
  const existing = await readFile(file, "utf8").catch(e => e.code === "ENOENT" ? "" : Promise.reject(e))
  const lines = existing ? existing.split(/\r?\n/) : []
  const storeStart = lines.findIndex(line => /^\s*\[store\]\s*(#.*)?$/.test(line))
  let next
  if (storeStart >= 0) {
    for (let i = storeStart + 1; i < lines.length; i++) {
      if (/^\s*\[/.test(lines[i])) break
      if (/^\s*url\s*=/.test(lines[i])) return
    }
    lines.splice(storeStart + 1, 0, `url = ${JSON.stringify(storeUrl)}`)
    next = lines.join("\n").replace(/\n*$/, "\n")
  } else {
    const prefix = existing.trimEnd()
    next = `${prefix ? `${prefix}\n\n` : ""}[store]\nurl = ${JSON.stringify(storeUrl)}\n`
  }
  await writeFile(file, next, { mode: 0o600 })
}
// One exclusive link: refuse existing unowned CLI executables rather than replacing them.
function cliNames(id) { return ["chariox", "chariox-setup"].map(name => ({ name, link: id === "local" ? name : `${name}-${id}` })) }
/** The web app of the Cloud this machine signed in to; the kernel refuses to become ready with any other Cloud. */
export function webAppUrl(apiUrl) { return new URL("/terminal", publicUrl(apiUrl)).href }
/** What Setup says at the end: one sentence for the person, one line for an agent. */
export function completionText({ status, installId }, { home, apiUrl, machine }) {
  if (status === "removed") return `Chariox is removed from ${machine}. Its data is still in ${kernelHome(home, installId)}.`
  const cli = `${home}/.local/bin/${cliNames(installId)[0].link}`
  const person = status === "ready" ? `Chariox is ready on ${machine}. Open ${webAppUrl(apiUrl)} in your browser.` : `Chariox is installed on ${machine}.`
  return `${person}\nAn agent starts with \`${cli} guide\`, then \`${cli} access request --no-wait\`.`
}
/** Opens a page where the person has a screen. Without one, or when that fails, the printed address is enough. */
export function openPage(url, { platform = process.platform, env = process.env, start = spawn } = {}) {
  const screen = !env.SSH_CONNECTION && !env.SSH_TTY && (platform === "darwin" || Boolean(env.DISPLAY || env.WAYLAND_DISPLAY))
  if (!screen) return
  try {
    const child = start(platform === "darwin" ? "open" : "xdg-open", [url], { stdio: "ignore", detached: true })
    child.once("error", () => {})
    child.unref()
  } catch { /* the printed address remains */ }
}
async function cliLink(home, root, id, remove = false) {
  const bin = await tree(home, ".local/bin")
  for (const { name, link } of cliNames(id)) {
    const path = join(bin, link), target = `${root}/current/bin/${name}`
    const old = await lstat(path).catch(e => e.code === "ENOENT" ? null : Promise.reject(e))
    if (old && (!old.isSymbolicLink() || await readlink(path) !== target)) fail("CLI path belongs to another install")
    if (remove) { if (old) await rm(path) }
    else if (!old) await symlink(target, path)
  }
}
export async function installLocal(options) {
  const { home = process.env.HOME, version, publicKeyHex, releaseBase = "https://github.com/charioxai/chariox/releases/download", apiUrl, storeUrl, installId = "local", port: requestedPort, action = "install", ticket, userId, extractorSource, openBrowser = async () => {}, notice = message => process.stdout.write(`${message}\n`), serviceManager, browser = { files: options.browserFiles, platform: targetPlatform(options.platform?.split("-")[0], options.platform?.split("-")[1]) }, hostPreparation = () => prepareHost({ notice, browser }), hostWithdrawal = () => withdrawHost(home, { notice, browser }), kernelCommand } = options
  if (!/^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/.test(version ?? "")) fail("a pinned release version is required")
  const platform = targetPlatform(options.platform?.split("-")[0], options.platform?.split("-")[1])

  if (!apiUrl) fail("a control plane URL is required (build Setup with one or pass --api-url)")
  publicUrl(apiUrl)
  const normalizedStoreUrl = storeUrl ? publicUrl(storeUrl) : null
  validateRequest({ action, installId, port: requestedPort ?? 55139, releaseDigest: `sha256:${"a".repeat(64)}` })
  if (!home || !home.startsWith("/") || home === "/" || await realpath(home) !== home) fail("user HOME must be canonical and absolute")
  // Linux services run in the user's systemd manager: prove it exists before creating or downloading anything.
  // An injected service manager is a test seam and brings its own answer.
  if (!platform.startsWith("darwin")) await (options.userManager ?? (serviceManager ? async () => {} : requireUserManager))()
  // Everything the administrator must do comes first and once, before the download and before the enrollment code is used.
  if (!platform.startsWith("darwin") && action !== "remove" && !options.installOnly) await hostPreparation()
  const parent = await tree(home, ".local/share/chariox/machines")
  const root = join(parent, installId)
  const stage = await mkdtemp(join(parent, ".setup-"))
  // The kernel's folders start in this process, at the sign-in, and Apps refuse one that a group may write. install.sh
  // sets the same umask, but Setup is also started from a shell, and there Ubuntu's own is 0002.
  const umask = process.umask(0o077)
  try {
    // Preflight CLI ownership before changing any install/service state.
    const bin = await tree(home, ".local/bin")
    for (const { name, link } of cliNames(installId)) {
      const path = join(bin, link), old = await lstat(path).catch(e => e.code === "ENOENT" ? null : Promise.reject(e))
      if (old && (!old.isSymbolicLink() || await readlink(path) !== `${root}/current/bin/${name}`)) fail("CLI path belongs to another install")
    }
    let digest, port = requestedPort ?? 55139
    if (["remove", "repair", "start"].includes(action)) {
      const marker = JSON.parse(await regular(join(root, "install.json")))
      digest = marker.releaseDigest
      if (requestedPort === undefined) port = marker.port
    } else {
      if (action === "upgrade" && requestedPort === undefined) {
        try {
          const marker = JSON.parse(await regular(join(root, "install.json")))
          port = marker.port
        } catch (error) {
          if (error?.code !== "ENOENT") throw error
        }
      }
      digest = await prepareRelease({ stage, version, platform, releaseBase, publicKeyHex })
    }
    const request = { action: action === "start" ? "repair" : action, installId, port, releaseDigest: digest }
    const adapter = bundleAdapter({ version, platform, extractorSource })
    const deps = { home, stage, releaseAdapter: adapter, ...(platform.startsWith("darwin") ? { serviceDefinition: launchdDefinition(installId), serviceManager: serviceManager ?? launchdManager(home, installId) } : serviceManager ? { serviceManager } : {}), hostPreparation, ...(kernelCommand ? { kernelCommand } : {}), ...(options.control ? { control: options.control } : {}) }
    if (options.providerArtifacts && action === "install") {
      deps.prepareServiceEnvironment = () => prepareProviders({
        home, artifacts: options.providerArtifacts, env: options.providerEnv ?? process.env, systemBins: options.providerSystemBins, notice,
      })
    }
    if (options.providerArtifacts && action === "upgrade") {
      deps.upgradeServiceUnit = marker => upgradeProviderEnvironment({
        home,
        unitContent: marker.unitContent,
        service: marker.service,
        artifacts: options.providerArtifacts,
        env: options.providerEnv ?? process.env,
        systemBins: options.providerSystemBins,
        notice,
      })
    }
    if (platform.startsWith("linux") && options.nodeArtifact && action !== "remove") {
      const node = { home, root, artifact: options.nodeArtifact, env: options.providerEnv ?? process.env, systemBins: options.nodeSystemBins, notice }
      const providers = deps.prepareServiceEnvironment
      deps.prepareServiceEnvironment = async () => ({ ...await providers?.(), ...await prepareNode(node) })
      await restoreNode(node)
    }
    const installed = await runMachine(request, { ...deps, enrollKernel: async () => { throw new Error("start requires enrollment") } })
    if (action === "remove") {
      await cliLink(home, root, installId, true)
      if (!platform.startsWith("darwin")) await hostWithdrawal()
      return installed
    }
    await cliLink(home, root, installId)
    if (normalizedStoreUrl) await writeStoreUrlConfig(home, installId, normalizedStoreUrl)
    if (options.installOnly || action === "upgrade") return installed
    const env = kernelEnv(home, installId, port)
    const enrollKernel = async invoke => {
      if (ticket) {
        const input = { ticket, apiUrl, ...(userId ? { userId } : {}) }
        try { return await invoke(["--owner-managed-self-enroll-stdin"], input) }
        finally { input.ticket = ""; options.ticket = "" }
      }
      return deviceEnroll(`${root}/current/bin/chariox-kernel`, { apiUrl, ...(userId ? { userId } : {}) }, env, openBrowser, notice)
    }
    return await runMachine({ ...request, releaseDigest: installed.releaseDigest ?? digest, action: "start" }, { ...deps, enrollKernel })
  } finally {
    process.umask(umask)
    options.ticket = ""
    await rm(stage, { recursive: true, force: true })
    if (action === "remove") await removeNode(home)
  }
}
