// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
/** Kernel-issued codes only. Unknown or generic transport errors are never refusals. */
export const userDomainRefusalReasons = ["foreign_owner", "stale_epoch", "stale_reference", "not_granted", "sensitive_requires_focus"] as const
export type UserDomainRefusalReason = typeof userDomainRefusalReasons[number]
export function userDomainRefusalReason(code: unknown): UserDomainRefusalReason | null {
  return userDomainRefusalReasons.find(reason => code === "user_domain_" + reason) ?? null
}
