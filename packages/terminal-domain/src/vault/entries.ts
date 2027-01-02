// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { vaultUseFields, vaultUseLabel, type VaultUseFields } from "./use-binding.js"
import { paymentCardSummary, type PaymentCardSummary } from "./payment-card.js"
// A value-free projection of ListCredentials. Literal injection templates and source paths never enter the view.
export interface VaultEntry {
  readonly id: string
  readonly name: string
  readonly kind: string
  readonly hosts: readonly string[]
  readonly uses: readonly string[]
  readonly ownerCreated: boolean
  readonly usage: string | null
  readonly wifiSsid?: string
  /** The environment variable the entry was made for, when it is for a command's environment. */
  readonly commandVariable: string | null
  /** The form fields of the entry's Use, for an owner's edit of its Kind and Use; null when the owner cannot change them. */
  readonly editableUse: VaultUseFields | null
  /** Non-secret card facts from the kernel; null for every other kind. */
  readonly paymentCard: PaymentCardSummary | null
  readonly vaultKey: string | null
  readonly creator: string | null
  readonly provider: string | null
  readonly roomId: string | null
  readonly createdAt: number | null
  readonly updatedAt: number | null
  /** The kernel's sentence about an entry it cannot read: only its name is known, so nobody can open it. The owner, or an agent the owner asks, can delete or replace it. */
  readonly unreadable?: string
}

const record = (value: unknown): Record<string, unknown> | null => value !== null && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : null
const text = (value: unknown): string | null => typeof value === "string" && value.trim() ? value : null
const timestamp = (value: unknown): number | null => typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= 8640000000000000 ? value : null
function strings(value: unknown): readonly string[] {
  if (value === undefined) return []
  if (!Array.isArray(value) || value.some(item => typeof item !== "string")) throw Error("The machine returned invalid credential scopes.")
  return value
}

const commandVariable = (binding: unknown): string | null => {
  const target = record(record(binding)?.target)
  return target?.kind === "command_environment" ? text(target.name) : null
}

const sourceTypes = new Set(["vault", "env", "file"])
const ownerKinds: Readonly<Record<string, string>> = {
  owner_password: "Password",
  owner_api_key: "API key",
  owner_totp: "2FA code",
  owner_command: "Command secret",
  owner_file: "File secret",
  owner_payment_card: "Payment card",
}

export function vaultEntries(response: Record<string, unknown>): readonly VaultEntry[] {
  const list = record(response.CredentialsListed)?.credentials
  if (!Array.isArray(list)) throw Error("The machine returned an invalid credential list.")
  const seen = new Set<string>()
  const readable = list.map((value): VaultEntry => {
    const entry = record(value), source = record(entry?.source), metadata = record(entry?.metadata), injection = record(entry?.injection)
    const id = text(entry?.id)
    if (!id || seen.has(id) || !source || !sourceTypes.has(String(source.type)) || !text(injection?.kind)) throw Error("The machine returned an invalid credential entry.")
    seen.add(id)
    const vaultKey = source.type === "vault" ? text(source.key) : null
    if (source.type === "vault" && !vaultKey) throw Error("The machine returned a credential without its Vault key.")
    const ownerKind = ownerKinds[String(metadata?.created_by_kind)]
    const kind = ownerKind ?? (metadata?.created_by_kind === "vault_generate" ? "Generated password" : injection?.kind === "browser" ? "Browser credential" : injection?.kind === "provider" ? "Provider account" : injection?.kind === "pty" ? "Terminal credential" : "Credential")
    const paymentCard = ownerKind === "Payment card" ? paymentCardSummary(metadata?.payment_card) : null
    // A saved card and a 2FA setup key only fit their own Kind, so the kernel refuses to change them.
    const editableUse = ownerKind && ownerKind !== "Payment card" && ownerKind !== "2FA code" ? vaultUseFields(metadata?.use_binding) : null
    const binding = record(metadata?.use_binding)
    const target = record(binding?.target)
    const wifiSsid = ownerKind === "Password" && vaultKey && binding?.value_kind === "secret" && target?.kind === "wifi" ? text(target.ssid) : null
    return { id, name: text(entry?.description) ?? id, kind, vaultKey, ownerCreated: Boolean(ownerKind), editableUse, commandVariable: commandVariable(metadata?.use_binding), usage: ownerKind === "Payment card" ? "Asks before every payment" : vaultUseLabel(metadata?.use_binding),
      ...(wifiSsid ? { wifiSsid } : {}),
      paymentCard,
      hosts: strings(entry?.allowed_hosts), uses: strings(entry?.allowed_uses),
      creator: ownerKind ? "You" : text(metadata?.created_by_id), provider: text(metadata?.provider), roomId: text(metadata?.session_id),
      createdAt: timestamp(metadata?.created_at_ms), updatedAt: timestamp(metadata?.updated_at_ms),
    }
  })
  return [...readable, ...unreadableEntries(record(response.CredentialsListed)?.unreadable, seen)]
}

/** A machine without unreadable entries, or from before they were named, leaves the field out. */
function unreadableEntries(list: unknown, seen: Set<string>): readonly VaultEntry[] {
  if (list === undefined) return []
  if (!Array.isArray(list)) throw Error("The machine returned an invalid credential list.")
  return list.flatMap((value): readonly VaultEntry[] => {
    const entry = record(value), id = text(entry?.id), message = text(entry?.message)
    if (!id || !message) throw Error("The machine returned an invalid credential entry.")
    if (seen.has(id)) return []
    seen.add(id)
    return [{ id, name: text(entry?.name) ?? id, unreadable: message, kind: "", vaultKey: null, ownerCreated: false, editableUse: null, commandVariable: null, usage: null, paymentCard: null, hosts: [], uses: [], creator: null, provider: null, roomId: null, createdAt: null, updatedAt: null }]
  })
}

function matchesEntryQuery(entry: VaultEntry, query: string): boolean {
  if (entry.id.toLocaleLowerCase().includes(query)
    || entry.name.toLocaleLowerCase().includes(query)
    || entry.kind.toLocaleLowerCase().includes(query)
    || (entry.creator !== null && entry.creator.toLocaleLowerCase().includes(query))
    || (entry.usage !== null && entry.usage.toLocaleLowerCase().includes(query))) return true
  for (const host of entry.hosts) if (host.toLocaleLowerCase().includes(query)) return true
  for (const use of entry.uses) if (use.toLocaleLowerCase().includes(query)) return true
  return false
}

export function filterVaultEntries(entries: readonly VaultEntry[], search: string, use: string): readonly VaultEntry[] {
  const query = search.trim().toLocaleLowerCase()
  return entries.filter(entry => (!use || entry.uses.length === 0 || entry.uses.includes(use))
    && (!query || matchesEntryQuery(entry, query)))
}
