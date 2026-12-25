// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import test from "node:test"

// The card request is only valid against a kernel that has the any-site binding and the card kind.
test("the pinned kernel source knows the card's any_site binding and the Payment card kind", { skip: !process.env.CHARIOX_OSS_ROOT }, () => {
  const root = process.env.CHARIOX_OSS_ROOT!
  const binding = readFileSync(join(root, "apps/kernel/base/src/config/vault_use.rs"), "utf8")
  const kinds = readFileSync(join(root, "apps/kernel/base/src/config/vault_kind.rs"), "utf8")
  const target = /pub enum VaultUseTarget \{([\s\S]*?)\n\}/.exec(binding)?.[1] ?? ""
  assert.ok(/#\[serde\([^\n]*rename_all = "snake_case"[^\n]*\)\]\s*pub enum VaultUseTarget/.test(binding) && /^\s*AnySite\b/m.test(target), "VaultUseTarget has the AnySite variant, which the wire names any_site")
  assert.ok(/\bPaymentCard\b/.test(binding), "VaultValueKind has PaymentCard")
  assert.ok(kinds.includes('"Payment card" => Self::PaymentCard'), "the owner Vault knows the Payment card kind")
})
