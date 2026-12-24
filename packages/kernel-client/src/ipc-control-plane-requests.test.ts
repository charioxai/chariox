import assert from "node:assert/strict"
import { createHash } from "node:crypto"
import { readFileSync } from "node:fs"
import test from "node:test"
import {
  controlPlaneRequest,
  type AccountMachines,
  type AccountSpend,
  type ControlPlaneResponse,
  type MachineLimitsReading,
} from "./ipc-control-plane-requests.js"
import { LOCAL_DAEMON_PROTOCOL_VERSION } from "./kernel-types.js"

type AccountLimitsSnapshot = {
  local: number
  requests: Array<Record<string, unknown>>
  responses: Array<
    | { ControlPlane: { result: ControlPlaneResponse } }
    | {
        MachineAcquisition: {
          result:
            | { options: unknown[]; default: unknown; account_machines?: AccountMachines; account_spend?: AccountSpend }
            | { limits: MachineLimitsReading }
        }
      }
  >
}

const snapshotPath = new URL("../../../apps/kernel/base/src/local/api/tests/protocol_shapes/account-limits-1023.json", import.meta.url)

test("account-limits wire shapes match the kernel protocol snapshot and types", () => {
  const bytes = readFileSync(snapshotPath)
  const snapshot = JSON.parse(bytes.toString("utf8")) as AccountLimitsSnapshot
  assert.equal(snapshot.local, LOCAL_DAEMON_PROTOCOL_VERSION)
  assert.match(createHash("sha256").update(bytes).digest("hex"), /^[0-9a-f]{64}$/)

  assert.deepEqual(controlPlaneRequest({ action: "limits" }), snapshot.requests[0])
  assert.deepEqual(
    controlPlaneRequest({
      action: "set_limits",
      expected_version: 1,
      machines_at_once: 2,
      spend_per_day_micros: 5_000_000,
    }),
    snapshot.requests[1],
  )

  const cpLimitsWithUsage = (snapshot.responses[0] as { ControlPlane: { result: Extract<ControlPlaneResponse, { kind: "limits" }> } }).ControlPlane.result
  assert.equal(cpLimitsWithUsage.kind, "limits")
  assert.equal(cpLimitsWithUsage.machines_at_once, 4)
  assert.equal(cpLimitsWithUsage.spend_per_day_micros, 15_000_000)
  assert.equal(cpLimitsWithUsage.currency, "EUR")
  assert.equal(cpLimitsWithUsage.version, 2)
  assert.equal(cpLimitsWithUsage.machines_in_use, 1)
  assert.equal(cpLimitsWithUsage.spend_today_micros, 2_500_000)

  const cpLimitsMinimal = (snapshot.responses[1] as { ControlPlane: { result: Extract<ControlPlaneResponse, { kind: "limits" }> } }).ControlPlane.result
  assert.equal(cpLimitsMinimal.kind, "limits")
  assert.equal("machines_in_use" in cpLimitsMinimal, false)
  assert.equal("spend_today_micros" in cpLimitsMinimal, false)

  const cpCaps = (snapshot.responses[2] as { ControlPlane: { result: Extract<ControlPlaneResponse, { kind: "capabilities" }> } }).ControlPlane.result
  assert.equal(cpCaps.kind, "capabilities")
  assert.deepEqual(cpCaps.machine_allocation?.account_machines, { in_use: 1, allowed: 4 })
  assert.deepEqual(cpCaps.machine_allocation?.account_spend, { used_micros: 2_500_000, allowed_micros: 15_000_000, currency: "EUR" })

  const optionsResult = (snapshot.responses[3] as { MachineAcquisition: { result: { account_machines?: AccountMachines; account_spend?: AccountSpend } } }).MachineAcquisition.result
  assert.deepEqual(optionsResult.account_machines, { in_use: 1, allowed: 4 })
  assert.deepEqual(optionsResult.account_spend, { used_micros: 2_500_000, allowed_micros: 15_000_000, currency: "EUR" })

  const readings = snapshot.responses.slice(4).map(
    entry => (entry as { MachineAcquisition: { result: { limits: MachineLimitsReading } } }).MachineAcquisition.result.limits,
  )
  assert.equal(readings.length, 3)
  const [withUsage, minimal, noAccount] = readings
  assert.ok(withUsage && minimal && noAccount)
  assert.equal(withUsage.account?.machines_in_use, 1)
  assert.equal(withUsage.account?.spend_today_micros, 2_500_000)
  assert.equal(withUsage.no_ask.clamped, true)
  assert.equal(minimal.account?.machines_in_use, undefined)
  // The daily budget is the one no-ask limit (o#2116): the reading names no machine classes.
  assert.equal("classes" in minimal.no_ask, false)
  assert.equal(minimal.no_ask.clamped, false)
  assert.equal(noAccount.account, null)
  assert.equal("classes" in noAccount.no_ask, false)
  assert.equal(noAccount.no_ask.effective_spend_per_day_micros, null)
})
