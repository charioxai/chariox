// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import test from "node:test"
import { fileURLToPath } from "node:url"

import { projectEnvironmentResource } from "../environment/remembered-environment.js"
import { appDevModeResource, appInstallationsResource } from "./app-dev-mode-resource.js"
import { appAgentPermissionsResource } from "./app-agent-permissions-resource.js"
import { agentTextsSwitchResource, appAgentExceptionsResource } from "./app-agent-rules-resource.js"
import { appFolderGrantsResource } from "./app-folder-grants-resource.js"
import { filesFileResource, filesFolderResource, filesFolderSyncsResource, filesHomeResource, filesTransfersResource } from "./files-resources.js"
import { resources as eagerResources } from "./resources.js"
import { providerAccountCopiesResource, providerAccountRemovalsResource, providerAccountsResource, vaultEntriesResource, vaultStatusResource } from "./vault-and-accounts-resources.js"
import { decodeWindowResources } from "./window-resources.js"
import { archivedRoomsResource } from "../room/archived-rooms.js"
import { kernelAddressesResource } from "../room/kernel-addresses.js"
import { messagesThreadDetailResource, messagesThreadsResource } from "../messages/messages-client.js"

await decodeWindowResources()

const resources = [...eagerResources, appInstallationsResource, appDevModeResource, appFolderGrantsResource, appAgentPermissionsResource, agentTextsSwitchResource, appAgentExceptionsResource, filesFileResource, filesFolderResource, filesFolderSyncsResource, filesHomeResource, filesTransfersResource, vaultStatusResource, vaultEntriesResource, providerAccountsResource, providerAccountCopiesResource, providerAccountRemovalsResource, projectEnvironmentResource, archivedRoomsResource, kernelAddressesResource, messagesThreadsResource, messagesThreadDetailResource]

const secret = "SECRET-VALUE-that-must-never-be-stored"
const snapshot = { schema_version: 14, inventory_version: "i", structural_version: "s", activity_revision: "r", sessions: [{ id: "room-1", title: "Room", api_token: secret, agents: [{ id: "a", private_key: secret }] }], projects: [{ id: "p", name: "Main", relay_token: secret }], access_token: secret }
const agent = { id: "a1", name: "one", provider: "codex", model: "m", unread: false, status: "idle", banners: [], password: secret }
const transcript = { turns: [], cursor: null, paging: false, revision: "r", blobs: {}, blobErrors: {}, loadingBlobs: [], error: null }

/** One valid value per resource, with a secret-shaped field at every level a secret could ride in. */
const fixtures: Readonly<Record<string, unknown>> = {
  kernels: [{ kernelId: "k1", displayName: "Studio", issuer: "cloud", machineName: "box", machineId: "m", relay_token: secret, passphrase: secret }],
  "kernel.terminals": [{ terminal_id: "t1", scope: "kernel", title: "Terminal 1", program: "/bin/bash", working_directory: "/home/me", cols: 80, rows: 24, status: { state: "running", token: secret }, driver: { state: "free", api_key: secret }, opened_by: { kind: "user", password: secret }, user_interacted: true, created_at_ms: 1, output_offset: 0, secret }],
  "room.collaborators": ["Ada", "Ben"],
  "agent.instructions": { text: "Answer in short sentences.", changed: { atMs: 1_000, by: { kind: "person", token: secret } }, password: secret },
  "room.extensions": { agents: [{ id: "a1", label: "agent-1", token: secret }], rows: [{ key: "mcp:search", kind: "mcp", name: "search", detail: "Finds pages", credentialRequired: false, runtime: null, api_token: secret }], applied: ["mcp:search"], password: secret },
  room_list: snapshot,
  "room.view": { title: "Room", agents: [agent], transcripts: { a1: transcript }, secret },
  "room.finished_work": [{ work_id: "work", agent_id: "a1", state: "completed", reason: "Finished", last_progress_at_ms: 1, api_token: secret }],
  "machine.room_resources": { processes: [{ process_id: "process", owner: { kind: "agent", id: "a1", password: secret } }], disk_usage: [{ id: "disk", token: secret }] },
  "device.lock": { pin_configured: true, locked: true, chariox_locked: true, shell_locked: false, screen_blanked: false, auto_lock_secs: 300, failed_attempts: 1, retry_after_ms: 5000, enforced_for_client: true, password: secret, token: secret },
  "files.folder": { path: "/home/me", entries: [{ name: "a.txt", path: "/home/me/a.txt", kind: "file", size: 3, modifiedMs: 1, revision: "1", mode: 420, api_key: secret }], password: secret },
  "files.file": { info: { path: "/home/me/a.txt", kind: "file", size: 3, modifiedMs: 1, revision: "1", mode: 420, api_key: secret }, format: { kind: "text", language: null, token: secret }, password: secret },
  "files.existence": true,
  "files.home": { path: "/home/me", token: secret },
  "files.transfers": [{ kernelId: "k1", jobId: "j1", state: "copying", sourceKernel: null, sourcePath: "/a", destination: "/b/a", move: false, bytesDone: 1, bytesTotal: 2, filesDone: 0, filesTotal: 1, skipped: 0, current: null, sha256: null, error: null, startedMs: 1, finishedMs: null, secret }],
  "files.folder_syncs": { syncs: [{ sync_id: "fsync-1", name: "Notes", path: "/home/me/Notes", state: "synced", paused: false, machine_count: 2, peers: [{ machine: "MacBook Pro", path: "/Users/me/Notes", state: "synced", last_synced_ms: 1, error: null, token: secret }], conflicts: [], pending_files: 0, last_synced_ms: 1, api_key: secret }], secret },
  "launch.catalog": {
    defaults: { provider: "codex", model: "m", effort: "low", api_key: secret },
    projects: [{ id: "p", name: "Main", credential: secret }],
    target: { workspace_id: "w", authorization: secret },
    catalog: {
      catalog: { all: [], connected: [], default: {} },
      accounts: [],
      revisions: { provider_accounts: "a", provider_catalog: "c", provider_commands: "p", terminal_commands: "t" },
      providers: [{ id: "codex", display_name: "Codex", backends: [{ id: "codex", label: "Codex", token: secret }], hosts_third_party_models: false, api_key: secret }],
    },
  },
  "room.remote_jobs": { policy: null, effective_policy: "when_busy", inherited_policy: "when_busy", source: "settings", secret },
  "agents.offload_without_asking": { enabled: true, dailyCapMicros: 5_000_000, defaultPolicy: "when_busy", limits: true, defaultPolicySupported: true, token: secret },
  "agents.usage_limit_resume": "automatic",
  "agents.assistant_tool_loading": "on_demand",
  "agents.room_agent_tool_loading": "upfront",
  "browser.video_codec": false,
  "messages.agent_texts": { installation_id: "chariox:texts", groups: [{ id: "send", name: "Send texts", does: "change", labels: ["reaches_people"], start: "allow", value: "ask" }], exceptions: [], token: secret },
  "notification.sources": { watchers: [{ watcher_id: "w1", source_id: "watcher_w1", manifest: { name: "Price", sentence: "Tells you when it drops.", api_key: secret }, health: { state: "ok" }, token: secret }], subscriptions: [{ subscription_id: "s1", source_id: "watcher_w1", target_kind: "agent", authorization: secret }] },
  "kernel_access.grants": [{ grantId: "access-1", holderPid: 42, holderExecutable: "/opt/agy", holderHarness: "antigravity", term: "until_holder_exits", expiresAtMs: null, covered: [{ pid: 99, start: 123, executable: "/usr/bin/dash", token: secret }], api_key: secret }],
  "vault.status": { status: { path: secret, unlocked: true, expires_at_ms: Date.now() + 60_000, passphrase: secret }, unlock: { durations: [{ kind: "once" }], default: { kind: "once" } } },
  "vault.entries": { credentials: [{ id: "login", description: "Login", source: { type: "vault", key: "login" }, injection: { kind: "browser", value: secret }, allowed_hosts: ["example.test"], allowed_uses: ["browser"], metadata: { created_by_kind: "owner_password", token: secret } }] },
  accounts: { profiles: [{ owner_user_id: "u", provider: "codex", profile_id: "p", label: "Work", is_default: true, origin: "linked", auth_state: "authenticated", access_token: secret }] },
  "room.workflows": { id: "room-1", alias: "Room", agents: [{ ...agent, interactions: [{ id: "q" }] }], workflows: [{ id: "w1", alias: "flow", nodes: [{ id: "n1", agent_id: "a1", instructions: "go", api_key: secret }], edges: [] }], workflow_runs: [{ id: "r1", workflow_id: "w1", status: "completed", token: secret }] },
  "project.environment": { projectId: "p", exists: true, revision: 3, setup: { script: "pnpm i" }, variables: "MODE=dev", secrets: [{ name: "TOKEN", presence: "present" }], files: [{ path: ".env", presence: "present", sizeBytes: 3 }], mcps: [], skills: [], changedAtMs: 1, machineLabel: "box", checkoutPath: "/w", setupState: { state: "notRun" }, proposals: [], api_key: secret },
  "kernel.apps": { installations: [{ installation_id: "i1", app_id: "notes", display_name: "Notes", active_release: { id: "r" }, api_key: secret }] },
  "kernel.store.catalog": { storeUrl: "https://store.example", generatedAtMs: 1, expiresAtMs: 2, publisher: { id: "com.chariox", name: "Chariox", keyId: "k1", verified: true, token: secret }, apps: [{ appId: "com.chariox.todo", displayName: "Todo", summary: "Tasks", category: "Productivity", version: "2.0.0", publisher: { id: "com.chariox", name: "Chariox", keyId: "k1", verified: true, api_key: secret }, runtimeEngine: "node", iconDataUrl: null, status: "not_installed", installationId: null, installedVersion: null, generation: null, password: secret }], secret },
  "kernel.store.app": { appId: "com.chariox.todo", displayName: "Todo", summary: "Tasks", description: "Tasks", category: "Productivity", version: "2.0.0", publisher: { id: "com.chariox", name: "Chariox", keyId: "k1", verified: true, api_key: secret }, runtimeEngine: "node", minKernelProtocol: 1040, requiredFeatures: ["node-v8"], packageBytes: 1024, iconDataUrl: null, accessSummary: ["Own data"], status: "not_installed", installationId: null, installedVersion: null, generation: null, token: secret },
  "kernel.app_installations": { installations: [{ installation_id: "i1", app_id: "notes", channel: "dev", dev_room_id: "room-1", generation: "4", active_release: null, data_kept: true, api_key: secret }] },
  "app.dev_mode": { enabled: true, mode: "local", directory: "/work/my-app", activeInstallationId: "inst-dev", activeGeneration: "2", pushStatus: "ready", lastRequestId: "dev-1", buildErrors: [], inspector: { installationId: "inst-dev", generation: "2", development: true, tools: [{ name: "list_docs", inputSchema: { type: "object", api_key: secret }, idempotent: true }], uiActions: [{ name: "open_doc", inputSchema: { token: secret } }], idempotentTools: ["list_docs"], snapshot: { count: 1, password: secret }, changeCursor: "4", recentEvents: [{ id: "e1", kind: "doc.saved", summary: "Saved", atMs: 1 }] }, token: secret },
  "app.agent_exceptions": [{ exception_id: "e1", group: "send", agent_id: "agent-1", agent_name: "Planner", scope: { accountId: "work" }, created_at_ms: 1, uses: 2, token: secret }],
  "app.agent_permissions": [{ agent_id: "agent-1", agent_name: "Planner", decision: "always", decided_at_ms: 1, token: secret }, { agentId: "agent-2", agentName: "", decision: "deny", decidedAtMs: 2, api_key: secret }],
  "app.folder_grants": { grants: [{ grantId: "fg-1", label: "Notes", displayPath: "~/Notes", accessMode: "read_only", status: "active", grantedAtMs: 1, pinnedIdentityValid: true, host_path: secret, api_key: secret }], pendingRequests: [{ operationId: "op-1", reason: "Read notes", requestedMode: "read_only", requestedAtMs: 2, token: secret }], password: secret },
  "skills.catalog": { kind: "catalog", revision: 2, skills: [{ skill: { id: "s1", name: "review", scope: { kind: "chariox" }, api_key: secret }, effective_state: "auto" }], packages: [{ id: "p", name: "Pack", token: secret }], native: [{ name: "n", description: "d", password: secret }], metadata_budget_percent: 3 },
  "kernel.slices": [{ id: "slice-1", name: "qa-browser", backend: "local_docker", os: "linux", status: "running", worker_kernel_ref: "slice-k1", display_mode: "headed", provider_auth: [{ provider: "codex", state: "authenticated", email: "me@example.test", source: "slice_provider_auth_file", api_key: secret }], token: secret }],
  "room.apps": { installations: [{ installation_id: "i1", app_id: "notes", active_release: { id: "r" }, api_key: secret }] },
  "rooms.archived": { rooms: [{ id: "r9", alias: "Old spike", project_id: null, archived_at_ms: 1, api_token: secret }, { id: "r8", alias: null, project_id: "p", archived_at_ms: null, secret }], token: secret },
  "messages.threads": [{ thread_id: "t-1", peer: "+15550101", contact_name: "Ada", can_reply: true, last_message_preview: "Hi", last_message_at_ms: 100, unread_count: 0, last_message_direction: "inbound", api_token: secret }],
  "messages.thread": { thread: { thread_id: "t-1", peer: "+15550101", contact_name: "Ada", can_reply: true, last_message_preview: "Hi", last_message_at_ms: 100, unread_count: 0, last_message_direction: "inbound", token: secret }, messages: [{ seq: 1, message_id: "m-1", thread_id: "t-1", peer: "+15550101", direction: "inbound", state: "received", body: "Hi", timestamp_ms: 100, sent_by: "person", password: secret }], secret },
  "kernel.addresses": [{ id: "t1", sessionId: "r1", roomName: "Build", agentId: "a1", agentName: "builder", route: "/", methods: ["GET", "POST"], enabled: true, audience: "local", ingress_id: secret, token: secret }],
  owner_view: { generation: "g1", tab_id: null, watchers: [{ agent_id: "a1", name: "one", token: secret }], secret },
  person_inbox: { cards: [
    { card_id: "p1", session_id: "room-1", snoozed_until_ms: null, token: secret, body: { needs_you: { interaction: { id: "p1", agent_id: "a1", kind: "permission", title: "Allow?", message: "Run it", requested_at_ms: 1, choices: [{ id: "yes", label: "Allow", api_key: secret }], password: secret } } } },
    { card_id: "n1", session_id: "room-1", snoozed_until_ms: null, body: { notice: { agent_id: "a1", agent_name: "one", title: "Done", body: null, link: null, priority: "normal", origin: "agent", created_at_ms: 1, read: false, api_key: secret } } },
    { cardId: "p2", roomId: "room-1", snoozedUntilMs: null, kind: "needs_you", interaction: { id: "p2", agentId: "a1", shownInAgentId: "a1", askerName: null, kind: "permission", level: "info", title: "Allow?", message: "Run it", requestedAtMs: 1, choices: [{ id: "yes", label: "Allow", style: null, requiresPasskey: false, unlock: null }], customChoice: null, token: secret } },
    { cardId: "n2", roomId: "room-1", snoozedUntilMs: null, kind: "notice", notice: { agentId: "a1", agentName: null, title: "Kept", body: null, link: null, priority: "high", origin: "agent", action: null, createdAtMs: 1, read: true, token: secret }, secret },
  ], mutes: [{ session_id: "room-1", agent_id: "a1", password: secret }], secret },
  "accounts.copies": [{ status: "failed", operation_id: "op", code: "provider_account_copy_cancelled", token: secret }],
  "accounts.removals": [{ removal_id: "acct-rm-1", provider: "codex", profile_id: "p", label: "Work", removed_at_ms: 1, undo_display_ms: 5_000, undo_display_until_ms: 5_001, finalize_at_ms: 7_001, token: secret }],
  "agents.search": [{ room_id: "r1", agent_id: "a1", sequence: 7, timestamp_ms: 1, line: "the match", token: secret }],
  pending_kernel_removals: [{ targetId: "t1", kernelName: "laptop", removedAt: "2026-11-22T00:00:00Z", undoUntil: "2026-11-23T00:00:00Z", token: secret }],
  person_doc: { themes: { mine: { name: "Mine", tokens: { global: { accent: "#7aa2f7" }, services: {} }, api_key: secret } }, appearance: { active: "mine", overrides: { original: { accent: "#00ff00" } }, token: secret }, layout: { desktop: { dock: { apps: {} } }, phone: { dock: { apps: {} } } }, deviceOnly: [], password: secret },
  component_updates: [{ install_id: "i1", machine_id: "mac", component_id: "codex", serving_kernel_ids: ["k1"], installed_version: "0.131.0", available_version: "0.133.0", status: "available", manual_instruction: null, failure: null, revision: 1, api_key: secret }],
  person_subscriptions: {
    subscriptions: [{ subscriptionId: "s1", roomId: "room-1", target: { kind: "agent", agentId: "a1", token: secret }, subscriberName: "one", source: { sourceId: "src-ship", name: "Ship it", kind: "workflow_exit", kernelId: "k1", api_key: secret },
      filter: ["PR number 976"], prompt: "Review it", once: false, paused: false, fired: 2, lastFiredAtMs: 1, responsibleFor: null, health: "ok", password: secret }],
    responsibilities: [{ roomId: "room-1", workflowId: "w1", workflowName: "flow", fired: 0, lastFiredAtMs: null, secret }], secret,
  },
  "device.airplane": { enabled: false, wifi: true, mobile: true, bluetooth: false, token: secret },
  "device.notifications": { do_not_disturb: false, token: secret },
  "device.areas": [{ area: "network", availability: { state: "available", service: "NetworkManager", token: secret }, password: secret }],
  "device.wifi": { enabled: true, radio_available: true, networks: [{ ssid: "Home", strength: 82, security: "password", connected: true, saved: true, password: secret }], token: secret },
  "device.bluetooth": { enabled: true, discovering: false, devices: [{ address: "AA:00:00:00:00:03", name: "Headphones", kind: "audio", paired: true, connected: true, battery_percent: 80, token: secret }], secret },
  "device.mobile": { sim: { state: "pin_required", retries_left: 3, pin: secret }, operator: "Vodafone.de", registration: "home", access_technology: "4g", signal_percent: 70, data_enabled: true, data_connected: true, data_roaming_allowed: false, secret },
  "device.sound": { outputs: [{ id: 46, name: "Speaker", default: true, volume_percent: 45, muted: false, token: secret }], inputs: [{ id: 52, name: "Microphone", default: true, volume_percent: 80, muted: false, token: secret }], password: secret },
  "device.display": { brightness_percent: 60, token: secret },
  "device.power": { battery_percent: 78, state: "charging", seconds_to_full: 1800, on_external_power: true, warning: "none", token: secret },
  "device.location": { enabled: true, allow_agents: false, in_use: false, tracking: false, actor: null, interval_s: null, issue: null, points: [secret] },
  "device.camera": {
    revision: 2,
    cameras: [{ id: "back-main", name: "Back Camera", facing: "back", resolutions: [{ width: 1280, height: 720 }], has_flash: true, min_zoom_tenths: 10, max_zoom_tenths: 40, rotation_degrees: 90, token: secret }],
    settings: { camera_id: "back-main", resolution: { width: 1280, height: 720 }, flash: "off", timer_seconds: 0, zoom_tenths: 10, mode: "photo", password: secret },
    active: { in_use: true, recording: false, viewfinder_open: true, active_camera_id: "back-main", actor: "ui", since_ms: 1000, api_key: secret },
    save_dir: "/home/me/Pictures/Camera",
    gallery: [{ path: "/home/me/Pictures/Camera/IMG_1.jpg", name: "IMG_1.jpg", kind: "photo", mime_type: "image/jpeg", size_bytes: 1024, created_at_ms: 1000, width: 1280, height: 720, camera_id: "back-main", facing: "back", password: secret }],
    deleted: [{ path: "/home/me/Pictures/Camera/IMG_0.jpg", name: "IMG_0.jpg", kind: "photo", deleted_at_ms: 2000, password: secret }],
    secret,
  },
  "phone.status": { voice_capable: true, modem_name: "OnePlus 6", open_calls: [{ call_id: "c1", direction: "inbound", number: "+491705550101", state: "ringing_in", handler: { kind: "none" }, muted: false, speaker: false, started_at_ms: 1_000, token: secret }], missed_count: 1, api_key: secret },
  "phone.history": [{ call_id: "c2", direction: "outbound", number: "+491705550101", state: "ended", handler: { kind: "person" }, muted: false, speaker: false, started_at_ms: 1_000, ended_at_ms: 2_000, password: secret }],
  "messages.status": { sms_capable: true, modem_name: "OnePlus 6", unread_count: 2, threads_revision: 4, rules: { default_rule: { mode: "off", instruction: "" }, contact_rules: [] }, api_key: secret },
  "contacts.list": [{ id: "c-1", name: "Ana", phones: [{ number: "+1 555 0102", label: "mobile", token: secret }], emails: [{ address: "ana@example.org", label: "home", password: secret }], aliases: ["Anita"], handles: [{ namespace: "example.chat", value: "ana1", token: secret }], favorite: true, is_me: false, api_key: secret }],
  "person_contacts": { sequence: 4, photos: 1, book: { state: "taken_over", since_ms: 1_000, token: secret }, secret },
}

test("dp-S2 every resource declares what the layer needs to remember it safely", () => {
  assert.ok(resources.length >= 4)
  for (const resource of resources) {
    assert.match(resource.name, /^[a-z]/, resource.name)
    assert.ok(["persist", "memory"].includes(resource.cache), `${resource.name}: cache`)
    assert.ok(resource.maxBytes > 0, `${resource.name}: maxBytes`)
    assert.ok(resource.schema >= 1, `${resource.name}: schema`)
    assert.ok(resource.feed !== null || ["cloud-directory", "cloud-events", "kernel-request", "kernel-poll", "cloud-poll"].includes(resource.revision), `${resource.name}: a kernel feed name, an explicit Cloud source or a declared poll`)
    assert.equal(typeof resource.sanitize, "function", `${resource.name}: sanitize`)
    assert.equal(typeof resource.merge, "function", `${resource.name}: merge`)
    assert.ok(resource.owners.length > 0, `${resource.name}: at least one window shows it`)
  }
  assert.equal(new Set(resources.map(resource => resource.name)).size, resources.length, "names are unique")
})

test("dp-S2 sanitize drops secret-shaped fields wherever they are, for every resource", () => {
  for (const resource of resources) {
    assert.ok(resource.name in fixtures, `${resource.name} needs a secret-shaped fixture in this test`)
    const kept = resource.sanitize(fixtures[resource.name])
    assert.ok(kept !== undefined, `${resource.name}: the fixture is a value the resource may keep`)
    assert.ok(!JSON.stringify(kept).includes(secret), `${resource.name}: a secret-shaped field was kept`)
  }
})

test("dp-S2 sanitize refuses a value of the wrong shape instead of storing it", () => {
  // A list resource keeps an empty list: the kernel said there is nothing.
  const lists = new Set(["kernels", "app.agent_exceptions", "app.agent_permissions", "agents.search", "kernel.terminals", "room.finished_work", "room.collaborators", "files.transfers", "vault.entries", "accounts", "accounts.copies", "accounts.removals", "kernel.addresses", "kernel.apps", "kernel.app_installations", "kernel.slices", "room.apps", "kernel_access.grants", "pending_kernel_removals", "component_updates", "phone.history", "contacts.list", "files.folder_syncs", "rooms.archived", "messages.threads"])
  for (const resource of resources) for (const wrong of [null, "text", 7, []]) assert.ok(resource.sanitize(wrong) === undefined || (Array.isArray(wrong) && lists.has(resource.name)), `${resource.name} kept ${JSON.stringify(wrong)}`)
  assert.deepEqual(resources.find(resource => resource.name === "kernels")!.sanitize([]), [], "an empty directory is a value")
  assert.ok(resources.find(resource => resource.name === "room_list")!.sanitize({ ...snapshot, sessions_next_cursor: "more" }) === undefined, "a page of the Room list is not the Room list")
})

const doc = join(dirname(fileURLToPath(import.meta.url)), "../../../../docs/CLIENT_DATA_PLANE.md")
test("the documented resource inventory matches the shared registry", () => {
  const inventory = readFileSync(doc, "utf8").split("## Resource inventory")[1]!
  const rows = inventory.split("\n").filter(line => line.startsWith("| `"))
  assert.deepEqual(rows.sort(), resources.map(resource =>
    `| \`${resource.name}\` | ${resource.scope} | ${resource.cache} | ${resource.revision} | ${resource.feed ?? "—"} | ${resource.owners.join(", ")} |`
  ).sort())
})

test("the built-in registry includes Store requests and leaves hosted resources to contributions", () => {
  const builtIn = new Set(eagerResources.map(resource => resource.name))
  assert.ok(builtIn.has("kernel.store.catalog"))
  for (const name of ["cloud.signed_in_terminals", "machines.classes", "machines.inventory", "machines.rent_options", "managed_images", "stopped_machines"]) {
    assert.ok(!builtIn.has(name), name)
  }
})
