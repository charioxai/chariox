#!/usr/bin/env node
import { spawnSync } from "node:child_process"
import { pathToFileURL } from "node:url"

// Target only the dedicated drill targets so Cargo does not compile the full
// kernel lib unit-test crate (~26-29 GB RSS) or unrelated binaries/integration
// test suites that run zero performance_drill tests.
export const drills = [
  {
    name: "kernel performance drills",
    command: "cargo",
    args: [
      "test",
      "--manifest-path",
      "apps/kernel/Cargo.toml",
      "--test",
      "performance_drills",
      "performance_drill",
      "--",
      "--nocapture",
    ],
  },
  {
    name: "relay performance drills",
    command: "cargo",
    args: [
      "test",
      "--manifest-path",
      "apps/relay/Cargo.toml",
      "--lib",
      "performance_drill",
      "--",
      "--nocapture",
    ],
  },
]

export function drillEnv(baseEnv = process.env) {
  return {
    // Disabling incremental compilation by default avoids holding the full
    // kernel dependency graph in rustc memory during CI/one-shot drill runs.
    CARGO_INCREMENTAL: "0",
    ...baseEnv,
  }
}

export function runDrills(runner = spawnSync, env = drillEnv()) {
  for (const drill of drills) {
    console.log(`\n== ${drill.name} ==`)
    const result = runner(drill.command, drill.args, {
      stdio: "inherit",
      env,
    })
    if (result.error) {
      console.error(`${drill.name} failed to start: ${result.error.message}`)
      return 1
    }
    if (result.status !== 0) {
      console.error(`${drill.name} failed with exit code ${result.status}`)
      return result.status ?? 1
    }
  }
  console.log("\nperformance drills passed")
  return 0
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  process.exit(runDrills())
}
