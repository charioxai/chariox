// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-11: one operation per install. A lock whose owner no longer runs is taken over by itself.
import { randomUUID } from "node:crypto"
import { link, lstat, mkdir, readFile, readlink, rename, rm, writeFile } from "node:fs/promises"
import { join } from "node:path"

import { command, regular } from "./remote.mjs"

const OWNER = "owner.json", CLAIM = "after-"
// Longer than any operation can hold it: a download, the approval (11 minutes) and the service start together.
const FORGOTTEN_MS = 60 * 60_000
const metadata = path => lstat(path).catch(error => error.code === "ENOENT" ? null : Promise.reject(error))
/** Who made this owner's mark or claim; null when there is none that can be read. */
const holderOf = path => regular(path, 4096).then(JSON.parse).then(
  holder => Number.isSafeInteger(holder?.pid) && holder.pid > 1 && /^[a-f0-9-]{36}$/.test(holder.id) ? holder : null, () => null)
const text = path => readFile(path, "utf8").then(value => value.trim(), () => null)

function refuse(lock) {
  throw Object.assign(new Error(`another install operation owns this install ID: ${lock}; wait for it to finish, then start Setup again`), { exitCode: 75 })
}
/** When a process started, so that a number the system uses again is not taken for the owner; null when unknown. */
async function startOf(pid) {
  if (process.platform !== "linux") return (await command("ps", ["-o", "lstart=", "-p", String(pid)], true).catch(() => "")).trim() || null
  // The name in brackets may hold spaces; the start time is the 20th field after it, in ticks since the boot.
  return (await text(`/proc/${pid}/stat`))?.replace(/^.*\) /s, "").split(" ")[19] ?? null
}
async function identity() {
  return {
    pid: process.pid, start: await startOf(process.pid), id: randomUUID(),
    boot: await text("/proc/sys/kernel/random/boot_id"), namespace: await readlink("/proc/self/ns/pid").catch(() => null),
  }
}
/** true: runs, false: certainly gone, null: cannot be known from here. */
async function runs(owner) {
  const here = await identity()
  if (owner.boot !== here.boot) return false
  if (owner.namespace !== here.namespace) return null
  try { process.kill(owner.pid, 0) } catch (error) { return error.code === "ESRCH" ? false : null }
  const start = await startOf(owner.pid)
  return start === null || owner.start === null ? null : start === owner.start
}
/** The claim to make on a lock that nobody holds any more, and its dead owner; null while somebody holds it or may. */
async function abandoned(lock, m) {
  const old = Date.now() - m.mtimeMs > FORGOTTEN_MS
  const gone = async holder => { const running = await runs(holder); return running === false || (running === null && old) }
  const owner = await holderOf(join(lock, OWNER)), exists = name => metadata(join(lock, name))
  let claim = `${CLAIM}${owner?.id ?? "unmarked"}`
  // A lock without a mark is the kernel's own update, or was made this very moment: only its age can say that it is forgotten.
  if (owner ? !await gone(owner) : !old) return null
  // A Setup that claimed the lock may have ended before it was the owner: then its claim is what the next one claims.
  while (await exists(claim)) {
    const claimant = await holderOf(join(lock, claim))
    if (claimant ? !await gone(claimant) : !old) return null
    claim = claimant ? `${CLAIM}${claimant.id}` : `${claim}+`
  }
  return { claim, owner: owner?.id }
}
/** Refuses while another operation holds the lock; changes nothing. */
export async function requireUnlocked(lock) {
  const m = await metadata(lock)
  if (m && !await abandoned(lock, m)) refuse(lock)
}
/** Takes the lock, also from an owner that no longer runs. The caller removes the directory when it is done. */
export async function takeLock(lock) {
  const made = await mkdir(lock, { mode: 0o700 }).then(() => true, error => error.code === "EEXIST" ? false : Promise.reject(error))
  const m = await metadata(lock), free = made || (m && await abandoned(lock, m))
  if (!free) refuse(lock)
  const me = await identity(), pending = join(lock, `${me.id}.new`)
  await writeFile(pending, JSON.stringify(me), { mode: 0o600 }).catch(error => error.code === "ENOENT" ? refuse(lock) : Promise.reject(error))
  if (!made) {
    const claim = join(lock, free.claim), giveUp = async (...files) => { for (const file of files) await rm(file, { force: true }); refuse(lock) }
    // The lock never disappears during a takeover. Of several Setups that find the same dead owner, one can make this file.
    await link(pending, claim).catch(() => giveUp(pending))
    // Between the look and the claim the first of them may have finished, and a new operation made a new lock.
    const same = await metadata(lock), owner = await holderOf(join(lock, OWNER))
    if (same?.ino !== m.ino || same.birthtimeMs !== m.birthtimeMs || owner?.id !== free.owner) await giveUp(claim, pending)
  }
  await rename(pending, join(lock, OWNER))
}
