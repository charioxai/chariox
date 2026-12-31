// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-07 / MP-08 / MP-10 / MP-11: regenerate landing pins from the two Rust constants.
import { existsSync, readFileSync, writeFileSync } from "node:fs"
import { repositoryRoot, localProtocolVersion, relayPeerProtocolVersion } from "./lib/protocol-versions.mjs"
import { CLIENT_WIRE_MANIFEST_PATH, HASH_PINS_PATH, clientWireManifestProblem, hashPinsProblem } from "./lib/protocol-hash-pins.mjs"
const check = process.argv.includes("--check")
function update(path, content) {
  const url = new URL(path, repositoryRoot)
  if (check) {
    if (readFileSync(url, "utf8") !== content) throw new Error(`${path} is stale; run pnpm protocol:generate`)
  } else writeFileSync(url, content)
}
update("fixtures/protocol-versions.json", JSON.stringify({ local: localProtocolVersion, relayPeer: relayPeerProtocolVersion }, null, 2) + "\n")
// These snapshots compare their allocation with the current runtime pair.
// Their shape hashes remain explicit in the focused protocol tests.
const currentSnapshots = [
  "apps/kernel/src/local/api/tests/protocol_shapes/provider-account-identity-452.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/account-kernels-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/account-join-1085.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/account-limits-1023.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-agent-permissions.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/assistants-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/inbox-cards-1049.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/pane-feed-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/voice-conversation-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-profile-turn-end.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/local-browser-expires-in-1014.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/folded-answer-1013.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-page-wheel-1014.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-media-playing-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-continued-build-1051.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-child-splice-1092.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-scrollbar-room-1083.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-layout-delta-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-display-resize-rebind-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-display-layers-1088.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-finished-cleanup-1040.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-release-notes.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/component-updates-1040.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/exec-timeout-phase-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-kernel-access.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/program-stdin-1014.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/machine-acquire-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/machines-without-asking-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/machine-billed-cost-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/pane-feed-1015.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-profile-turn-end.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/files-watch-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/watcher-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/runtime-mcp-paging-1014.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/event-follow-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/provider-catalog-aliases-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/kernel-trash-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/job-held-machine-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-instructions-1090.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/native-provider-server-1069.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-max-context-1009.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/provider-login-vault-entry-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/provider-auth-error-1014.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-agent-permissions.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-accounts-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-agent-permissions.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-event-routing-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-agent-rules.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-waiting-events-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/workflow-responsible-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/peer-workflow-start-1040.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/workflow-node-ran-on-1028.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/workflow-registry-source-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/daemon-health-cpu-1048.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/machine-option-architecture-1049.json",
  "apps/kernel/base/src/agent_move/protocol-639-241.json",
  "fixtures/cross-room-cards-protocol.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/room-list-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/prompt-control-receipts.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/person-inbox-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/person-doc-1026.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/person-assets-1031.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/machine-name-fan-out.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-dev-push-933.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-dev-register-933.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/app-view-inspection-933.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-completion-550.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-focus-visible-1013.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-state-wait-unchanged-1008.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-font-absent-567.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-font-cache-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-font-failures-550.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-font-requirements-550.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-viewport-first-629.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-mirror2-visited-links-629.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-pointer-cursor-document-mode-920.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-done-text-1011.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-favicon-cache-1012.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/browser-verification-992.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/client-app-view-999.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/kernel-browser-vault-fill-941.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/leased-computer-507.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/outside-events.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/owner-agent-cancellation-987.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/stop-scope-1024.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-declared-wait-1024.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/owner-managed-event-connections-1000.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/provider-tool-background-lifecycle.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/provider-tool-images-910.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/remote-agent-binding-worktree-1000.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/room-pin-588.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/archived-rooms-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/voice-conversation-1041.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/session-feed-596.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/session-outline-delta-1014.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/session-outline-tool-image-count-1000.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/session-processes-954.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/lean-room-state-1013.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/web-bot-auth-946.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/workflow-gate-1002.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/room-terminal-stream-1006.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/room-terminal-list-unavailable-1016.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/transport-direct-1080.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/agent-profile-turn-end.json",
  "apps/kernel/src/local/api/tests/protocol_shapes/pane-feed-1015.json",
  "fixtures/aggregate-agent-model-protocol.json",
  "fixtures/app-confirmation-protocol.json",
  "fixtures/async-questions-protocol.json",
  "fixtures/created-resource-register-protocol.json",
  "fixtures/room-exec-protocol.json",
  "fixtures/historical-workflow-protocol.json",
  "fixtures/landing8-protocol.json",
  "fixtures/owner-vault-protocol.json",
  "fixtures/peer-agent-link-protocol.json",
  "fixtures/peer-browser-snapshot-protocol.json",
  "fixtures/totp-protocol.json",
  "fixtures/workspace-artifact-paging-protocol.json"
]
const localKeys = new Set(["local", "local_protocol", "protocol_version"])
for (const path of currentSnapshots) {
  const text = readFileSync(new URL(path, repositoryRoot), "utf8")
  // Preserve formatting: some snapshot hashes bind the exact file bytes.
  let content = text.replace(/^(  "(?:local|local_protocol|protocol_version|peer|peer_protocol|relayPeer|relay_peer_protocol_version)"\s*:\s*)\d+/gm,
    (match, prefix) => prefix + (localKeys.has(prefix.match(/"([^"]+)"/)[1]) ? localProtocolVersion : relayPeerProtocolVersion))
  if (path.endsWith("remote-agent-binding-worktree-1000.json")) {
    content = content.replace(/("relay_peer_protocol_version"\s*:\s*)\d+/g, `$1${relayPeerProtocolVersion}`)
  }
  update(path, content)
}
const clientPath = "packages/kernel-client/src/kernel-types.ts"
update(clientPath, readFileSync(new URL(clientPath, repositoryRoot), "utf8").replace(/export const LOCAL_DAEMON_PROTOCOL_VERSION = \d+/, `export const LOCAL_DAEMON_PROTOCOL_VERSION = ${localProtocolVersion}`))
const dockerPath = "docker/publication/Dockerfile"
update(dockerPath, readFileSync(new URL(dockerPath, repositoryRoot), "utf8").replace(/ARG CHARIOX_LOCAL_DAEMON_PROTOCOL_VERSION=\d+/g, `ARG CHARIOX_LOCAL_DAEMON_PROTOCOL_VERSION=${localProtocolVersion}`))
// The hashes pinned in the protocol tests follow the protocol pair; pnpm protocol:rehash rewrites them and these pins.
// apps/kernel/tests/client-wire/manifest.json records real kernel wire replies; it must be renewed by client_wire, never hand-bumped by generate.
if (check) {
  const problem = hashPinsProblem(readFileSync(new URL(HASH_PINS_PATH, repositoryRoot), "utf8"), localProtocolVersion, relayPeerProtocolVersion)
  if (problem) throw new Error(problem)
  const manifestUrl = new URL(CLIENT_WIRE_MANIFEST_PATH, repositoryRoot)
  const manifestText = existsSync(manifestUrl) ? readFileSync(manifestUrl, "utf8") : null
  const clientWireProblem = clientWireManifestProblem(manifestText, localProtocolVersion)
  if (clientWireProblem) throw new Error(clientWireProblem)
}
