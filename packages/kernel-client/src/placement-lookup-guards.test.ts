import assert from "node:assert/strict"
import test from "node:test"
import { sameProviderRun } from "./session-runtime-lookup.js"
import { parsePlacementOptions, resolveShellPlacement } from "./shell-placement.js"
import type { RuntimeProviderRun } from "./kernel-types.js"

test("parsePlacementOptions rejects missing/flag values and NUL bytes, and resolveShellPlacement preserves relative parent traversal", async () => {
  const swallowedFlag = parsePlacementOptions(["--dir", "--worktree", "/tmp/w"], true)
  assert.match(swallowedFlag.error ?? "", /unknown or incomplete option: --dir/)

  const blankDir = parsePlacementOptions(["--dir", "   "], true)
  assert.match(blankDir.error ?? "", /unknown or incomplete option: --dir/)

  const nulDir = parsePlacementOptions(["--dir", "/tmp/a\0b"], true)
  assert.match(nulDir.error ?? "", /unknown or incomplete option: --dir/)

  const rel = await resolveShellPlacement({ positional: [], directory: "../../sibling" }, "rel/base", "room", {})
  assert.equal(rel, "sibling")
  const deeper = await resolveShellPlacement({ positional: [], directory: "../../../outside" }, "rel/base", "room", {})
  assert.equal(deeper, "../outside")
  const abs = await resolveShellPlacement({ positional: [], directory: "/a/../../b" }, "/work", "room", {})
  assert.equal(abs, "/b")
})

test("sameProviderRun handles null runs, missing observed_cursor, and non-array capability fields safely", () => {
  const base = {
    id: "r1",
    session_id: "s1",
    agent_instance_id: "a1",
    adapter_key: "codex",
    provider: "codex",
    account_profile: "default",
    model: "gpt-5",
    variant: null,
    client_interface: "web",
    usage_tokens_total: null,
    usage: null,
    state: "running",
    endpoint_mode: "direct",
    structured_endpoint: null,
    provider_session_id: null,
    working_directory: "/work",
    started_at_ms: 1,
    last_activity_at_ms: 2,
    control_capabilities: undefined,
    external_provider_import: {
      external_provider_session_id: "ext-1",
      external_provider: "codex",
      external_provider_session_provider_id: "p1",
      imported_at_ms: 1,
      last_observed_turn_id: null,
      last_observed_at_ms: null,
      observed_cursor: undefined,
    },
  } as unknown as RuntimeProviderRun

  assert.equal(sameProviderRun(base, { ...base }), true)
  assert.equal(sameProviderRun(base, null as unknown as RuntimeProviderRun), false)
  assert.equal(sameProviderRun(
    { ...base, control_capabilities: "bad" } as unknown as RuntimeProviderRun,
    { ...base, control_capabilities: [] } as unknown as RuntimeProviderRun,
  ), false)
})
