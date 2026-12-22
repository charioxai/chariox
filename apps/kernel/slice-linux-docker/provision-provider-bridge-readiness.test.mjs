// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

import assert from "node:assert/strict"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import test from "node:test"

const script = readFileSync(new URL("./docker/start-runtime.sh", import.meta.url), "utf8")
function section(from, to) {
  const start = script.indexOf(from)
  const end = script.indexOf(to, start)
  assert.ok(start >= 0 && end > start, from)
  return script.slice(start, end)
}
const helper = section("wait_for_screen_session() {", "\nif [[ ! -f")
const bridgeStart = section('PROVIDER_BRIDGE_READY_FILE="/tmp/', '\nif [[ -z "${CHARIOX_SLICE_RELAY_URL')

// listedAfter: how many looks at the session list miss the session; -1 means it never shows.
function run({ listedAfter }) {
  const scratch = mkdtempSync(join(tmpdir(), "chariox-provider-bridge-readiness-"))
  try {
    return spawnSync("bash", ["-c", `
set -Eeuo pipefail
ROOT="$SCRATCH" LOGS="$SCRATCH" PRIVATE_RUNTIME_ROOT="$SCRATCH" CODEX_PORT_RANGE=1-2 OPENCODE_PORT_RANGE=3-4
screen() {
  if [[ "$1" != "-ls" ]]; then printf 'bridge output\\n' >"$PROVIDER_BRIDGE_LOG"; return 0; fi
  printf x >>"$SCRATCH/looks"
  local looks; looks="$(wc -c <"$SCRATCH/looks")"
  if (( ${listedAfter} >= 0 && looks > ${listedAfter} )); then
    printf '{}' >"$PROVIDER_BRIDGE_READY_FILE"
    printf '1.chariox-slice-provider-bridge (Detached)\\n'
  fi
}
sleep() { :; }
${helper}
${bridgeStart.replaceAll("/tmp/", "$SCRATCH/")}
echo started
`], { env: { ...process.env, SCRATCH: scratch }, encoding: "utf8", timeout: 10_000 })
  } finally { rmSync(scratch, { recursive: true, force: true }) }
}

test("a provider bridge whose screen session is listed late still starts", () => {
  const r = run({ listedAfter: 2 })
  assert.equal(r.status, 0, r.stderr)
  assert.match(r.stdout, /started/)
})

test("a provider bridge that never gets a session stops the start and shows its log", () => {
  const r = run({ listedAfter: -1 })
  assert.equal(r.status, 1)
  assert.match(r.stderr, /provider bridge failed to stay running/)
  assert.match(r.stderr, /bridge output/)
  assert.doesNotMatch(r.stdout, /started/)
})
