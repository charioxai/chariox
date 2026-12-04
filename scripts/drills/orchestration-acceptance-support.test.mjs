import assert from "node:assert/strict"
import test from "node:test"
import {
  buildScopeLaunchArgs,
  detectDriverUnit,
  finalizeTeardownState,
  stopAndVerifyScopes,
} from "./orchestration-acceptance-support.mjs"

test("#1881-1 scopes are placed in a dedicated per-run slice and bound to the driver systemd unit", () => {
  assert.equal(detectDriverUnit("0::/system.slice/my-drill.service/supervisor\n"), "my-drill.service")
  assert.equal(detectDriverUnit("0::/system.slice/my-drill.scope\n"), "my-drill.scope")
  assert.equal(detectDriverUnit("0::/\n"), null)

  const args = buildScopeLaunchArgs({
    scope: "drill-123-a-1.scope",
    slice: "drill-123-abc.slice",
    driverUnit: "my-drill.service",
    binary: "/bin/true",
    args: ["--flag"],
  })
  assert.ok(args.includes("--slice=drill-123-abc.slice"), `expected --slice in ${args.join(" ")}`)
  assert.ok(args.includes("PartOf=my-drill.service"), `expected PartOf in ${args.join(" ")}`)
  assert.ok(args.includes("BindsTo=my-drill.service"), `expected BindsTo in ${args.join(" ")}`)
})

test("#1881-2 stopAndVerifyScopes distinguishes confirmed stopped/not-found from failed stop/D-Bus errors and attempts all stops", () => {
  // Case A: D-Bus failure on systemctl stop & show MUST report unresolved (never empty!).
  const attempted = []
  const busErrorResult = stopAndVerifyScopes(["s1.scope", "s2.scope"], {
    slice: "drill-1.slice",
    runSystemctl: (args) => {
      attempted.push(args.join(" "))
      return { status: 1, stdout: "", stderr: "Failed to connect to bus", error: null }
    },
  })
  assert.ok(attempted.includes("stop s1.scope"), "must attempt stop on first scope")
  assert.ok(attempted.includes("stop s2.scope"), "must attempt stop on second scope too")
  assert.ok(attempted.includes("stop drill-1.slice"), "must attempt stop on slice")
  assert.deepEqual(
    busErrorResult.unresolved.map(u => u.unit).sort(),
    ["drill-1.slice", "s1.scope", "s2.scope"],
    "D-Bus error must mark units unresolved rather than gone",
  )

  // Case B: unit still active after stop MUST be unresolved.
  const activeResult = stopAndVerifyScopes(["s1.scope"], {
    slice: "drill-2.slice",
    runSystemctl: (args) => {
      if (args[0] === "stop") return { status: 0, stdout: "", stderr: "", error: null }
      if (args.includes("s1.scope")) return { status: 0, stdout: "LoadState=loaded\nActiveState=active\n", stderr: "", error: null }
      return { status: 0, stdout: "LoadState=not-found\nActiveState=inactive\n", stderr: "", error: null }
    },
  })
  assert.equal(activeResult.unresolved.length, 1)
  assert.equal(activeResult.unresolved[0].unit, "s1.scope")

  // Case C: collected unit (stop returns 5 not loaded, show returns LoadState=not-found ActiveState=inactive) -> confirmed stopped.
  const cleanResult = stopAndVerifyScopes(["s1.scope", "s2.scope"], {
    slice: "drill-3.slice",
    runSystemctl: (args) => {
      if (args[0] === "stop") return { status: args[1] === "s1.scope" ? 5 : 0, stdout: "", stderr: "", error: null }
      return { status: 0, stdout: "LoadState=not-found\nActiveState=inactive\n", stderr: "", error: null }
    },
  })
  assert.deepEqual(cleanResult.unresolved, [])
  assert.deepEqual(cleanResult.liveScopes, [])
})

test("#1881-2 finalizeTeardownState refuses to delete fixture root if any scope is unresolved", () => {
  let removed = false
  const failed = finalizeTeardownState({
    root: "/tmp/nonexistent-ao-state",
    scopes: ["s1.scope"],
    slice: "drill-fail.slice",
    runSystemctl: () => ({ status: 1, stdout: "", stderr: "Failed to connect to bus", error: null }),
    removeRoot: () => { removed = true },
  })
  assert.equal(removed, false, "must NOT remove state root when scopes are unresolved")
  assert.equal(failed.stateRemoved, false)
  assert.match(failed.error?.message ?? "", /s1\.scope/)
  assert.match(failed.error?.message ?? "", /drill-fail\.slice/)

  const ok = finalizeTeardownState({
    root: "/tmp/nonexistent-ao-state",
    scopes: ["s1.scope"],
    slice: "drill-ok.slice",
    runSystemctl: (args) => args[0] === "stop"
      ? { status: 0, stdout: "", stderr: "", error: null }
      : { status: 0, stdout: "LoadState=not-found\nActiveState=inactive\n", stderr: "", error: null },
    removeRoot: () => { removed = true },
  })
  assert.equal(removed, true, "removes state root once every unit is confirmed stopped")
  assert.equal(ok.error, null)
})
