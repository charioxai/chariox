// SPDX-License-Identifier: AGPL-3.0-only
import { roomDrillCompanionTimeoutMs } from "./room-drill-companion-budget.mjs"

export function roomDrillRelayToken({ issuer, testIssuer, machineId, subject, subjectKind,
  actions, userId = null, publicKeyThumbprint = null, env = process.env, nowMs = Date.now(), minimumLifetimeMs = 0 }) {
  // Static fixture credentials have no hosted renewal service. Cover the
  // bounded companion wait plus provisioning and cleanup, not just setup.
  // Browser-issued credentials retain their normal expiry/renewal behavior.
  const companionMs = env.CHARIOX_ROOM_DRILL_COORDINATION_DIR?.trim()
    ? roomDrillCompanionTimeoutMs(env) : 0
  const maximumLifetimeMs = 24 * 60 * 60_000 + 25 * 60_000
  if (!Number.isSafeInteger(minimumLifetimeMs) || minimumLifetimeMs < 0
    || minimumLifetimeMs > maximumLifetimeMs) {
    throw new Error(`Room drill token minimumLifetimeMs must be an integer from 0 to ${maximumLifetimeMs}`)
  }
  const claims = {
    issuer,
    subject,
    subject_kind: subjectKind,
    realm_id: "local-dev",
    allowed_actions: actions,
    allowed_targets: null,
    issued_at_ms: nowMs,
    expires_at_ms: nowMs + Math.max(15 * 60_000 + companionMs, minimumLifetimeMs),
    token_id: `${subject}-${nowMs}`,
    account_id: "local-dev-account",
    organization_id: null,
    user_id: userId,
    device_id: null,
    machine_id: subjectKind === "kernel" ? machineId : null,
    client_id: subjectKind === "client" ? subject : null,
    session_id: null,
    public_key_thumbprint: publicKeyThumbprint,
    entitlements_version: "room-pointer-drill",
  }
  return testIssuer.issue(claims)
}
