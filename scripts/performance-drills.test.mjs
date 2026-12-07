import assert from "node:assert/strict"
import { readFile } from "node:fs/promises"
import test from "node:test"
import { drillEnv, drills } from "./performance-drills.mjs"

const EXPECTED_KERNEL_DRILLS = [
  "performance_drill_session_history_outline",
  "performance_drill_session_history_outline_delta",
  "performance_drill_noisy_prompt_queue_is_bounded_per_agent",
  "performance_drill_high_output_terminal_stream_coalesces_records",
  "performance_drill_many_agent_session_keeps_runs_isolated",
  "performance_drill_provider_park_resume_reuses_existing_run",
]

test("performance drills target dedicated kernel integration and relay lib harnesses", () => {
  assert.equal(drills.length, 2)
  const [kernel, relay] = drills
  assert.equal(kernel.command, "cargo")
  assert.deepEqual(kernel.args, [
    "test",
    "--manifest-path",
    "apps/kernel/Cargo.toml",
    "--test",
    "performance_drills",
    "performance_drill",
    "--",
    "--nocapture",
  ])
  assert.ok(!kernel.args.includes("--lib"), "kernel drills must not compile the full lib unit-test crate")
  assert.equal(relay.command, "cargo")
  assert.deepEqual(relay.args, [
    "test",
    "--manifest-path",
    "apps/relay/Cargo.toml",
    "--lib",
    "performance_drill",
    "--",
    "--nocapture",
  ])
})

test("drillEnv disables incremental compilation by default while preserving caller overrides", () => {
  assert.equal(drillEnv({}).CARGO_INCREMENTAL, "0")
  assert.equal(drillEnv({ CARGO_INCREMENTAL: "1" }).CARGO_INCREMENTAL, "1")
})

test("kernel performance drills live in the dedicated integration test target, not lib_tests", async () => {
  const [integrationSource, libTestsSource] = await Promise.all([
    readFile(new URL("../apps/kernel/tests/performance_drills.rs", import.meta.url), "utf8"),
    readFile(new URL("../apps/kernel/src/lib_tests.rs", import.meta.url), "utf8"),
  ])
  for (const name of EXPECTED_KERNEL_DRILLS) {
    assert.match(integrationSource, new RegExp(`\\bfn ${name}\\b`), `missing kernel drill ${name}`)
  }
  assert.ok(
    !libTestsSource.includes("mod performance_drills"),
    "lib_tests.rs must not re-include performance_drills in the full unit-test crate",
  )
})
