// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { createHash } from "node:crypto"
import { createReadStream, constants } from "node:fs"
import { access, lstat, mkdtemp, realpath, rename, rm, stat } from "node:fs/promises"
import { dirname, isAbsolute, join } from "node:path"
import { download } from "./download.mjs"
import { command, tree } from "./machine/remote.mjs"

const codex = "package/vendor/x86_64-unknown-linux-musl"
const providers = {
  claude: {
    name: "Claude Code", binary: "package/claude",
    userPaths: [".claude/local/claude"],
    updates: "https://code.claude.com/docs/en/setup#update-claude-code",
  },
  codex: {
    name: "Codex CLI", binary: `${codex}/bin/codex`,
    helpers: [`${codex}/bin/codex-code-mode-host`, `${codex}/codex-path/rg`, `${codex}/codex-resources/bwrap`],
    userPaths: [],
    updates: "https://learn.chatgpt.com/docs/codex/cli",
  },
  opencode: {
    name: "OpenCode", binary: "package/bin/opencode",
    userPaths: [".opencode/bin/opencode"],
    minimumMajor: 2,
    updates: "https://opencode.ai/docs/cli/commands/#upgrade",
  },
}

function meetsMinimumMajor(version, minimumMajor) {
  if (!minimumMajor) return true
  if (!version) return false
  const major = Number(version.split(".")[0])
  return Number.isInteger(major) && major >= minimumMajor
}

async function executable(path) {
  try {
    if (!(await stat(path)).isFile()) return false
    await access(path, constants.X_OK)
    return true
  } catch (error) {
    if (["ENOENT", "ENOTDIR", "EACCES", "ELOOP"].includes(error.code)) return false
    throw error
  }
}

function candidatePaths(home, cli, provider, env, systemBins) {
  const userBins = [".local/bin", ".npm-global/bin", ".bun/bin", ".cargo/bin"]
  const pnpmHome = env.PNPM_HOME ?? join(env.XDG_DATA_HOME || join(home, ".local/share"), "pnpm")
  if (isAbsolute(pnpmHome)) userBins.push(pnpmHome)
  return [...new Set([
    ...(env.PATH ?? "").split(":").filter(isAbsolute).map(dir => join(dir, cli)),
    ...userBins.map(dir => join(isAbsolute(dir) ? dir : join(home, dir), cli)),
    ...provider.userPaths.map(path => join(home, path)),
    ...systemBins.map(dir => join(dir, cli)),
  ])]
}

async function findFirstExecutable(home, cli, provider, env, systemBins) {
  for (const path of candidatePaths(home, cli, provider, env, systemBins)) {
    if (await executable(path)) return path
  }
}

async function findExisting(home, cli, provider, env, variable, systemBins) {
  const override = env[variable]
  if (override !== undefined) {
    if (!isAbsolute(override) || !(await executable(override))) {
      throw new Error(`${variable} must name an absolute executable path. Correct it or unset it, then retry Setup.`)
    }
    return override
  }

  for (const path of candidatePaths(home, cli, provider, env, systemBins)) {
    if (!(await executable(path))) continue
    // A provider with a hard major-version floor (such as OpenCode 2) must not select an older
    // major version the kernel refuses; leave the person's installation untouched and keep looking.
    if (provider.minimumMajor && !meetsMinimumMajor(await readVersion(path, env), provider.minimumMajor)) continue
    return path
  }
}

function parseVersion(text) {
  return text.match(/^(?:(?:codex-cli|opencode)\s+)?v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?)(?:\s|$)/m)?.[1]
}

function envWithDirs(env, dirs) {
  const entries = (env?.PATH ?? "").split(":").filter(Boolean)
  const extra = [...new Set(dirs)].filter(dir => dir && !entries.includes(dir))
  return extra.length === 0 ? env : { ...env, PATH: [...entries, ...extra].join(":") }
}

async function probeVersion(path, env) {
  try {
    return parseVersion(await command(path, ["--version"], true, undefined, env))
  } catch {
    return undefined
  }
}

async function readVersion(path, env) {
  const direct = await probeVersion(path, env)
  if (direct) return direct
  const localEnv = envWithDirs(env, [dirname(path)])
  if (localEnv !== env) {
    const local = await probeVersion(path, localEnv)
    if (local) return local
  }
  let resolved
  try {
    resolved = await realpath(path)
  } catch {
    return undefined
  }
  if (resolved === path) return undefined
  return probeVersion(resolved, envWithDirs(env, [dirname(resolved), dirname(path)]))
}

function isOlder(version, minimum) {
  const parts = version.split("-")[0].split(".").map(Number)
  const required = minimum.split(".").map(Number)
  const different = parts.findIndex((part, i) => part !== required[i])
  return different === -1 ? version.includes("-") : parts[different] < required[different]
}

async function installProvider({ home, cli, provider, artifact, env, variable, systemBins, allowExisting = true }) {
  const store = await tree(home, ".local/share/chariox/providers")
  const target = join(store, cli)
  const binary = join(target, provider.binary)
  const files = [provider.binary, ...(provider.helpers ?? [])]
  const complete = async dir => (await Promise.all(files.map(file => executable(join(dir, file))))).every(Boolean)
  const hasCompleteTarget = await complete(target)
  if (hasCompleteTarget && (!provider.minimumMajor || meetsMinimumMajor(await readVersion(binary, env), provider.minimumMajor))) {
    return binary
  }
  if (!hasCompleteTarget && await lstat(target).then(() => true, error => error.code === "ENOENT" ? false : Promise.reject(error))) {
    throw new Error(`${provider.name} has an incomplete install at ${target}. Move it aside and retry Setup.`)
  }

  const scratch = await mkdtemp(join(store, `.${cli}-`))
  try {
    const archive = join(scratch, "provider.tgz")
    await download(artifact.url, archive, 256 * 1024 ** 2)
    const digest = createHash("sha512")
    for await (const chunk of createReadStream(archive)) digest.update(chunk)
    if (`sha512-${digest.digest("base64")}` !== artifact.integrity) throw new Error("package integrity check failed")

    // Only extract the official archive identified by the integrity pin compiled into Setup.
    await command("tar", ["-xzf", archive, "--no-same-owner", "--no-same-permissions", "-C", scratch])
    if (!(await complete(scratch))) throw new Error("package is missing an executable")
    if (await readVersion(join(scratch, provider.binary), env) !== artifact.version) {
      throw new Error("package did not start or reported an unexpected version")
    }
    if (allowExisting) {
      const existing = await findExisting(home, cli, provider, env, variable, systemBins)
      if (existing) return existing
    }
    await rm(archive)
    if (hasCompleteTarget) {
      const backup = join(store, `.${cli}-previous-${Date.now()}-${process.pid}`)
      await rename(target, backup)
      try {
        await rename(scratch, target)
      } catch (error) {
        await rename(backup, target).catch(() => {})
        throw error
      }
      await rm(backup, { recursive: true, force: true })
    } else {
      try {
        await rename(scratch, target)
      } catch (error) {
        const raced = ["EEXIST", "ENOTEMPTY"].includes(error.code)
          && await complete(target)
          && (!provider.minimumMajor || meetsMinimumMajor(await readVersion(binary, env), provider.minimumMajor))
        if (!raced) throw error
      }
    }
    return binary
  } catch (error) {
    throw new Error(`Could not install ${provider.name}: ${error.message}. Install it using ${provider.updates} or retry Setup.`, { cause: error })
  } finally {
    await rm(scratch, { recursive: true, force: true })
  }
}

function systemdQuote(value) {
  if (typeof value !== "string" || /[\x00-\x1f\x7f]/.test(value)) {
    throw new Error("invalid user service environment")
  }
  return `"${value.replaceAll("%", "%%").replaceAll("\\", "\\\\").replaceAll('"', '\\"')}"`
}

function unescapeSystemdQuoted(raw) {
  let out = ""
  for (let i = 0; i < raw.length; i++) {
    const ch = raw[i]
    if (ch === "\\" && i + 1 < raw.length && (raw[i + 1] === "\\" || raw[i + 1] === '"')) {
      out += raw[++i]
    } else if (ch === "%" && raw[i + 1] === "%") {
      out += "%"
      i++
    } else {
      out += ch
    }
  }
  return out
}

function readSystemdEnvironment(unit, key) {
  const quoted = unit.match(new RegExp(`^Environment="${key}=((?:[^"\\\\]|\\\\.)*)"$`, "m"))
  if (quoted) return unescapeSystemdQuoted(quoted[1])
  const plain = unit.match(new RegExp(`^Environment=${key}=([^\\n]+)$`, "m"))
  return plain ? plain[1] : undefined
}

function setSystemdEnvironment(unit, key, value) {
  const line = `Environment=${systemdQuote(`${key}=${value}`)}`
  const existing = new RegExp(`^Environment=(?:"${key}=(?:[^"\\\\]|\\\\.)*"|${key}=[^\\n]+)$`, "m")
  if (existing.test(unit)) return unit.replace(existing, () => line)
  if (/^UnsetEnvironment=/m.test(unit)) return unit.replace(/^UnsetEnvironment=/m, () => `${line}\nUnsetEnvironment=`)
  return `${unit.trimEnd()}\n${line}\n`
}

function escapeXml(value) {
  return String(value).replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&apos;")
}

function unescapeXml(value) {
  return value.replaceAll("&apos;", "'").replaceAll("&quot;", '"').replaceAll("&gt;", ">").replaceAll("&lt;", "<").replaceAll("&amp;", "&")
}

function readPlistEnvironment(plist, key) {
  const block = plist.match(/<key>EnvironmentVariables<\/key>\s*<dict>([\s\S]*?)<\/dict>/)
  if (!block) return undefined
  const entry = block[1].match(new RegExp(`<key>${key}<\\/key>\\s*<string>([^<]*)<\\/string>`))
  return entry ? unescapeXml(entry[1]) : undefined
}

function setPlistEnvironment(plist, key, value) {
  const entry = `<key>${key}</key><string>${escapeXml(value)}</string>`
  return plist.replace(/(<key>EnvironmentVariables<\/key>\s*<dict>)([\s\S]*?)(<\/dict>)/, (_whole, open, body, close) => {
    const existing = new RegExp(`<key>${key}<\\/key>\\s*<string>[^<]*<\\/string>`)
    const nextBody = existing.test(body) ? body.replace(existing, () => entry) : `${body}${entry}`
    return `${open}${nextBody}${close}`
  })
}

export async function prepareProviders({ home, artifacts, env, notice, systemBins = ["/usr/local/bin", "/usr/bin"] }) {
  const serviceEnvironment = {}
  const probeEnv = { ...env, HOME: home }
  for (const [cli, provider] of Object.entries(providers)) {
    const artifact = artifacts?.[cli]
    if (!artifact) continue
    const variable = `CHARIOX_${cli.toUpperCase()}_BIN`
    const path = await findExisting(home, cli, provider, probeEnv, variable, systemBins)
      ?? await installProvider({ home, cli, provider, artifact, env: probeEnv, variable, systemBins })
    const version = await readVersion(path, probeEnv)
    const selection = `${provider.name} ${version ?? "(version unavailable)"}: using ${path}`
    const update = !version || isOlder(version, artifact.version)
      ? `. ${artifact.version} or newer is recommended. Update this installation: ${provider.updates}` : ""
    notice(selection + update)
    serviceEnvironment[variable] = path
  }
  return serviceEnvironment
}

export async function upgradeProviderEnvironment({ home, unitContent, service, artifacts, env, notice, systemBins = ["/usr/local/bin", "/usr/bin"] }) {
  if (typeof unitContent !== "string") return null
  const isPlist = Boolean(service?.endsWith(".plist"))
  let updated = unitContent
  for (const [cli, provider] of Object.entries(providers)) {
    if (!provider.minimumMajor) continue
    const artifact = artifacts?.[cli]
    if (!artifact) continue
    const variable = `CHARIOX_${cli.toUpperCase()}_BIN`
    const probeEnv = { ...env, HOME: home }
    delete probeEnv[variable]
    const configured = isPlist ? readPlistEnvironment(updated, variable) : readSystemdEnvironment(updated, variable)
    if (configured) {
      if (await executable(configured) && meetsMinimumMajor(await readVersion(configured, probeEnv), provider.minimumMajor)) {
        continue
      }
    } else {
      const first = await findFirstExecutable(home, cli, provider, probeEnv, systemBins)
      if (first && meetsMinimumMajor(await readVersion(first, probeEnv), provider.minimumMajor)) {
        continue
      }
    }
    const selected = await findExisting(home, cli, provider, probeEnv, variable, systemBins)
      ?? await installProvider({ home, cli, provider, artifact, env: probeEnv, variable, systemBins })
    const version = await readVersion(selected, probeEnv)
    const selection = `${provider.name} ${version ?? "(version unavailable)"}: using ${selected}`
    const update = !version || isOlder(version, artifact.version)
      ? `. ${artifact.version} or newer is recommended. Update this installation: ${provider.updates}` : ""
    notice?.(selection + update)
    updated = isPlist ? setPlistEnvironment(updated, variable, selected) : setSystemdEnvironment(updated, variable, selected)
  }
  return updated === unitContent ? null : updated
}

export async function ensureSupportedOpencode({ home, artifacts, env = process.env, systemBins = ["/usr/local/bin", "/usr/bin"] }) {
  const artifact = artifacts?.opencode
  if (!artifact) return null
  const probeEnv = { ...env, HOME: home }
  delete probeEnv.CHARIOX_OPENCODE_BIN
  return installProvider({
    home,
    cli: "opencode",
    provider: providers.opencode,
    artifact,
    env: probeEnv,
    variable: "CHARIOX_OPENCODE_BIN",
    systemBins,
    allowExisting: false,
  })
}
