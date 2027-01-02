// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The kernel runs Apps and its browser controller with Node.js 22 or newer. Linux distributions often ship an older
// one or none, so Setup brings the official build, for the kernel's service only: in its own folder, never in the
// person's PATH, shell files or ~/.local/bin. The service gets that folder as the LAST entry of its PATH, so a Node.js
// the person has or installs later in one of the service's folders goes first.
import { createHash } from "node:crypto"
import { constants, createReadStream } from "node:fs"
import { access, chmod, mkdtemp, open, readFile, readdir, realpath, rename, rm, rmdir, stat } from "node:fs/promises"
import { basename, dirname, isAbsolute, join } from "node:path"
import { download } from "./download.mjs"
import { command, existingTree, regular, tree } from "./machine/remote.mjs"

const MINIMUM_MAJOR = 22
const FOLDER = ".local/share/chariox/node"
const SYSTEM_BINS = ["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"]
const gone = error => { if (!["ENOENT", "ENOTDIR"].includes(error.code)) throw error }
export const nodeBin = home => join(home, FOLDER, "bin")

/** True when only this user is in the user's own group (the usual umask 0002 setup of Ubuntu and Debian). */
export function privateUserGroup(uid, gid, passwd, group) {
  const rows = text => text.split("\n").map(line => line.trim()).filter(line => line && !line.startsWith("#")).map(line => line.split(":"))
  const users = rows(passwd).filter(row => row.length > 3)
  const own = users.filter(row => Number(row[2]) === uid)
  if (!own.length || own.some(row => Number(row[3]) !== gid)) return false
  if (users.some(row => Number(row[2]) !== uid && Number(row[3]) === gid)) return false
  const name = own.at(-1)[0], groups = rows(group).filter(row => Number(row[2]) === gid)
  return groups.length > 0 && groups.every(row => row[0] === name && (row[3] ?? "").split(",").map(member => member.trim()).filter(Boolean).every(member => member === name))
}

/**
 * Returns whether the first 4 bytes of a regular file match the host OS's native executable
 * binary header (Linux ELF, macOS Mach-O / Fat Mach-O), matching the kernel's check in
 * `packages/app-runtime/src/worker_process/node.rs`. Wrapper scripts (`#!/bin/sh`, asdf/nodenv
 * shims) are rejected so Setup installs its own real Node.js binary instead of skipping it.
 */
export function isNativeExecutableMagic(bytes, platform = process.platform) {
  if (!bytes || bytes.length < 4) return false
  if (platform === "linux") {
    return bytes[0] === 0x7f && bytes[1] === 0x45 && bytes[2] === 0x4c && bytes[3] === 0x46
  }
  if (platform === "darwin") {
    const word = ((bytes[0] << 24) | (bytes[1] << 16) | (bytes[2] << 8) | bytes[3]) >>> 0
    return (
      word === 0xfeedface ||
      word === 0xcefaedfe ||
      word === 0xfeedfacf ||
      word === 0xcffaedfe ||
      word === 0xcafebabe ||
      word === 0xbebafeca ||
      word === 0xcafebabf ||
      word === 0xbfbafeca
    )
  }
  return !(bytes[0] === 0x23 && bytes[1] === 0x21)
}

async function isNativeExecutable(path, platform = process.platform) {
  let handle
  try {
    handle = await open(path, "r")
    const m = await handle.stat()
    if (!m.isFile()) return false
    const buf = Buffer.alloc(4)
    const { bytesRead } = await handle.read(buf, 0, 4, 0)
    return bytesRead === 4 && isNativeExecutableMagic(buf, platform)
  } catch {
    return false
  } finally {
    await handle?.close().catch(() => {})
  }
}

// The same rules as the kernel's own lookup (packages/app-runtime/src/worker_process/node.rs): a Node.js that another
// user could replace, or a wrapper script instead of a real native binary, is never run, so Setup must not count one either.
async function ownership() {
  const uid = process.getuid(), gid = process.getgid()
  const [passwd, group] = await Promise.all(["/etc/passwd", "/etc/group"].map(path => readFile(path, "utf8").catch(() => "")))
  const own = privateUserGroup(uid, gid, passwd, group)
  const safe = m => (m.uid === 0 || m.uid === uid) && !(m.mode & 0o002) && (!(m.mode & 0o020) || m.gid === 0 || (own && m.uid === uid && m.gid === gid))
  const chain = async directory => {
    for (let path = directory, first = true; ; path = dirname(path), first = false) {
      const m = await stat(path)
      if (!m.isDirectory() || !(safe(m) || (!first && m.uid === 0 && (m.mode & 0o1000)))) return false
      if (path === "/") return true
    }
  }
  return async path => {
    try {
      const canonical = await realpath(path)
      if (!await chain(dirname(path)) || !await chain(dirname(canonical))) return null
      const m = await stat(canonical)
      return m.isFile() && (m.mode & 0o111) && safe(m) && await isNativeExecutable(canonical) ? canonical : null
    } catch { return null }
  }
}

async function nodeVersion(path, env) {
  try { return (await command(path, ["--version"], true, undefined, env)).trim().match(/^v(\d+\.\d+\.\d+\S*)$/)?.[1] } catch { return undefined }
}

async function findNode(env, systemBins) {
  const trusted = await ownership()
  const directories = [...(env.PATH ?? "").split(":").filter(isAbsolute), ...systemBins]
  for (const path of new Set(directories.map(directory => join(directory, "node")))) {
    const canonical = await trusted(path)
    const version = canonical && await nodeVersion(canonical, env)
    if (version && Number(version.split(".")[0]) >= MINIMUM_MAJOR) return { path, version }
  }
}

const older = (version, than) => version.localeCompare(than, "en", { numeric: true }) < 0

async function installNode({ home, artifact, env }) {
  const folder = await tree(home, FOLDER), bin = await tree(home, `${FOLDER}/bin`), target = join(bin, "node")
  // Two installs share this file, so a Setup with an older pin leaves the newer one of the other in place.
  const present = await nodeVersion(target, env)
  if (present && !older(present, artifact.version)) return target
  const scratch = await mkdtemp(join(folder, ".download-"))
  try {
    const archive = join(scratch, "node.tar.gz")
    await download(artifact.url, archive, artifact.size)
    const digest = createHash("sha256")
    for await (const chunk of createReadStream(archive)) digest.update(chunk)
    if (digest.digest("hex") !== artifact.sha256) throw new Error("the download does not match its pinned checksum")
    // Only the program and its licence: no npm, nothing that would look like the person's own Node.js installation.
    const name = basename(new URL(artifact.url).pathname, ".tar.gz")
    await command("tar", ["-xzf", archive, "--no-same-owner", "--no-same-permissions", "-C", scratch, `${name}/bin/node`, `${name}/LICENSE`])
    const program = join(scratch, name, "bin/node")
    await chmod(program, 0o755)
    await access(program, constants.X_OK)
    if (await nodeVersion(program, env) !== artifact.version) throw new Error("the program did not start or reported an unexpected version")
    await rename(join(scratch, name, "LICENSE"), join(folder, "LICENSE"))
    await rename(program, target)
    return target
  } catch (error) {
    throw new Error(`Could not install Node.js for Chariox: ${error.message}. Retry Setup, or install Node.js ${MINIMUM_MAJOR} or newer on this machine first.`, { cause: error })
  } finally { await rm(scratch, { recursive: true, force: true }) }
}

/** What the service of a new install needs: nothing when the kernel accepts a Node.js that is there, else Chariox's own. */
export async function prepareNode({ home, artifact, env, notice, systemBins = SYSTEM_BINS }) {
  const found = await findNode(env, systemBins)
  if (found) { notice(`Node.js ${found.version}: using ${found.path}`); return {} }
  const path = await installNode({ home, artifact, env })
  notice(`Node.js ${artifact.version}: using ${path}`)
  return { PATH: [...(env.PATH ?? "").split(":").filter(Boolean), nodeBin(home)].join(":") }
}

/** An install whose service uses Chariox's own Node.js gets a missing or older file back; every other install is left alone. */
export async function restoreNode({ home, root, artifact, env }) {
  const marker = await regular(join(root, "install.json")).then(JSON.parse, gone)
  // The service file writes a % as %%. Without a PATH of the person, ours is the only entry.
  const unit = marker?.unitContent?.replaceAll("%%", "%") ?? ""
  if ([":", "="].some(before => unit.includes(`${before}${nodeBin(home)}"`))) await installNode({ home, artifact, env })
}

/** After the last Chariox install of this user is removed, its Node.js goes too. Files Setup did not put there stay. */
export async function removeNode(home) {
  const folder = await existingTree(home, FOLDER)
  if (!folder) return
  const machines = await readdir(join(home, ".local/share/chariox/machines")).catch(gone) ?? []
  if (machines.some(name => !name.startsWith(".") || name.endsWith(".lock"))) return
  for (const file of ["bin/node", "LICENSE"]) await rm(join(folder, file), { force: true })
  for (const directory of [join(folder, "bin"), folder]) await rmdir(directory).catch(error => { if (!["ENOENT", "ENOTEMPTY", "EEXIST"].includes(error.code)) throw error })
}
