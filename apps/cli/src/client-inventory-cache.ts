// MP-08 / MP-10: private, bounded UI catalogs; never stores provider credentials.
import { randomUUID } from "node:crypto"
import { readFile, mkdir, writeFile, rename, unlink, stat } from "node:fs/promises"
import { dirname, join } from "node:path"
import { preferencesPath } from "./preferences.js"
const file = () => join(dirname(preferencesPath()), "client-cache", "inventories.json")
const maxBytes = 16 * 1024 * 1024
export type InventoryRecord<T> = { key: string; owner: string; savedAt: number; value: T }
function validInventoryRecord(row: unknown): row is InventoryRecord<unknown> {
  if (!row || typeof row !== "object" || Array.isArray(row)) return false
  const record = row as Record<string, unknown>
  return Object.hasOwn(record, "key") && typeof record.key === "string" && record.key.length > 0 && record.key.length <= 4096
    && Object.hasOwn(record, "owner") && typeof record.owner === "string" && record.owner.length > 0 && record.owner.length <= 4096
    && Object.hasOwn(record, "savedAt") && typeof record.savedAt === "number" && Number.isFinite(record.savedAt)
    && Object.hasOwn(record, "value")
}
export async function readClientInventory<T>(key: string, owner: string): Promise<InventoryRecord<T> | null> {
  const generation = epoch
  try {
    const info = await stat(file())
    if (!info.isFile() || info.size > maxBytes || (info.mode & 0o077) !== 0) return null
    const raw = JSON.parse(await readFile(file(), "utf8")) as unknown
    if (!Array.isArray(raw) || generation !== epoch) return null
    const rows = raw.filter(validInventoryRecord)
    if (rows.some(row => row.owner !== owner)) { await invalidateClientInventories(); return null }
    return (rows.find(row => row.key === key && row.owner === owner) as InventoryRecord<T> | undefined) ?? null
  } catch { return null }
}
let writes: Promise<void> = Promise.resolve()
let epoch = 0
export const clientInventoryEpoch = () => epoch
export async function invalidateClientInventories(): Promise<void> {
  epoch++
  await writes.catch(() => undefined)
  await unlink(file()).catch(() => undefined)
}
export function writeClientInventory<T>(record: InventoryRecord<T>): Promise<void> {
  const generation = epoch
  writes = writes.catch(() => undefined).then(async () => {
    if (!validInventoryRecord(record) || Buffer.byteLength(JSON.stringify(record)) > maxBytes || generation !== epoch) return
    let rows: InventoryRecord<unknown>[] = []
    try {
      const info = await stat(file())
      if (info.isFile() && info.size <= maxBytes && (info.mode & 0o077) === 0) {
        const old = JSON.parse(await readFile(file(), "utf8")) as unknown
        if (Array.isArray(old)) rows = old.filter(validInventoryRecord)
      }
    } catch {
      // Missing or corrupt cache file is replaced atomically on this write.
      rows = []
    }
    rows = rows.filter(row => row.key !== record.key && row.owner === record.owner).sort((a, b) => a.savedAt - b.savedAt)
    rows.push(record)
    while (rows.length > 32 || Buffer.byteLength(JSON.stringify(rows)) > maxBytes) rows.shift()
    const destination = file(), temporary = `${destination}.${process.pid}.${randomUUID()}.tmp`
    await mkdir(dirname(destination), { recursive: true, mode: 0o700 })
    await writeFile(temporary, JSON.stringify(rows), { mode: 0o600, flag: "wx" })
    if (generation !== epoch) { await unlink(temporary).catch(() => undefined); return }
    await rename(temporary, destination)
  }).catch(() => undefined)
  return writes
}
