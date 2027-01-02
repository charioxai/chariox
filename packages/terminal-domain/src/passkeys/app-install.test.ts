// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import assert from "node:assert/strict"
import test from "node:test"

import { appInstallAccounts, appInstallDisplayName, appInstallFromWire, appInstallNoticeSummary, appInstallSummary } from "./app-install.js"
import { appAccountGranted, appInstallFailureReason, grantAppAccountRequest, readAppInstallOperation, readRaisedAccountBindings, runAppInstallFollow } from "./app-install-follow.js"
import { appInstallVoiceAccess, appInstallVoiceCapabilities, appVoiceProviderBound, appVoiceProviderFailureReason, bindAppVoiceProviderRequest, filterVoiceProvidersForApp, parseVoiceCapabilitiesFromWire } from "./app-install-voice.js"
import { passkeyPromptsFromEvent } from "./passkey-prompts.js"

// Landing 8 item 6: the approval is a readable summary, never the raw manifest.
const review = {
  appId: "dev.acme.notes", version: "1.2.0", publisherId: "acme", publisherName: "Acme Tools", keyId: "k1", keyFingerprint: "ab".repeat(16), packageDigest: "sha256:" + "0".repeat(64), capabilitiesDigest: "sha256:" + "1".repeat(64),
  capabilities: { network: [{ origin: "https://api.acme.example", methods: ["GET", "POST"] }], clipboard: ["write"], externalFiles: ["user_selected"], workflows: ["read", "activate"], agents: [], connections: [{ generator: "dev.chariox.slack", actions: ["post"] }] },
  authoritySet: ["network:https://api.acme.example GET"], actions: [],
}
const wire = { request_id: "install-1", operation: "install", review }

test("the summary names the App, its version and publisher, and what it can reach in plain lines", () => {
  const summary = appInstallSummary(appInstallFromWire(wire)!)
  assert.equal(summary.heading, "Install dev.acme.notes")
  assert.equal(summary.detail, "Version 1.2.0 · Published by Acme Tools")
  assert.deepEqual(summary.access, [
    "Reads and changes data on api.acme.example", "Write to your clipboard", "Open files you choose", "Read, Turn on workflows", "Use dev.chariox.slack: post",
  ])
  assert.doesNotMatch([summary.heading, summary.detail, ...summary.access].join(" "), /sha256|keyFingerprint|authoritySet|[{}]/)
})

test("row 2571: signed displayName in review renders Sheets instead of Univer even when Store catalog is absent", () => {
  const sheetsWire = appInstallFromWire({
    request_id: "install-sheets",
    operation: "install",
    review: { ...review, appId: "com.chariox.univer", displayName: "Sheets", version: "1.0.1", publisherName: "Chariox" },
  })!
  assert.equal(appInstallDisplayName(sheetsWire.review), "Sheets")
  assert.equal(appInstallSummary(sheetsWire).heading, "Install Sheets")
  assert.equal(appInstallNoticeSummary(sheetsWire).heading, "Install Sheets?")
})

test("row 1390: network permissions use plain words without raw HTTP verbs for known services, unknown hosts, and multi-endpoint Apps", () => {
  const summarize = (network: unknown[]) =>
    appInstallSummary(appInstallFromWire({ request_id: "i-1390", operation: "install", review: { appId: "com.example.app", version: "1.0.0", capabilities: { network } } })!).access

  assert.deepEqual(summarize([{ origin: "https://api.github.com", methods: ["DELETE", "GET", "PATCH", "POST", "PUT"], credential: "github" }]), [
    "Reads and changes your GitHub data",
  ])
  assert.deepEqual(summarize([{ origin: "https://api.github.com", methods: ["GET", "HEAD"] }]), [
    "Reads data from GitHub",
  ])
  assert.deepEqual(summarize([{ origin: "https://api.slack.com", methods: ["POST"] }]), [
    "Changes your Slack data",
  ])
  assert.deepEqual(summarize([{ origin: "https://api.acme.example", methods: ["GET"] }]), [
    "Reads data from api.acme.example",
  ])
  assert.deepEqual(summarize([{ origin: "https://hooks.acme.example", methods: ["POST", "DELETE"] }]), [
    "Changes data on hooks.acme.example",
  ])
  assert.deepEqual(summarize([{ origin: "https://api.acme.example", methods: [] }, { origin: "https://api.github.com", methods: [] }]), [
    "Connects to api.acme.example",
    "Connects to GitHub",
  ])
  assert.deepEqual(
    summarize([
      { origin: "https://api.github.com", methods: ["GET"] },
      { origin: "https://uploads.acme.example", methods: ["POST"] },
    ]),
    ["Reads data from GitHub", "Changes data on uploads.acme.example"],
  )
  assert.deepEqual(
    summarize([
      { origin: "https://api.github.com", methods: ["GET"] },
      { origin: "https://github.com", methods: ["POST"] },
    ]),
    ["Reads and changes your GitHub data"],
    "multiple origins for the same service combine into one truthful line",
  )
  assert.deepEqual(
    summarize([{ origin: "https://api.github.com.evil.example", methods: ["GET", "POST"] }]),
    ["Reads and changes data on api.github.com.evil.example"],
    "unknown lookalike hosts keep their exact domain",
  )
  assert.deepEqual(
    summarize([{ origin: "https://constructor", methods: ["GET"] }]),
    ["Reads data from constructor"],
    "Object.prototype key names never match known services",
  )
  const all = summarize([
    { origin: "https://api.github.com", methods: ["DELETE", "GET", "PATCH", "POST", "PUT"] },
    { origin: "https://api.acme.example", methods: ["GET", "OPTIONS"] },
  ]).join(" ")
  assert.doesNotMatch(all, /\b(GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\b/)
})

test("an update and a reinstall say so, and an App with no capabilities says it needs none", () => {
  assert.equal(appInstallSummary(appInstallFromWire({ ...wire, operation: "update" })!).heading, "Update dev.acme.notes")
  assert.equal(appInstallSummary(appInstallFromWire({ ...wire, operation: "reinstall" })!).heading, "Reinstall dev.acme.notes")
  assert.equal(appInstallSummary(appInstallFromWire(wire)!).data, null)
  assert.equal(appInstallSummary(appInstallFromWire({ ...wire, operation: "update" })!).data, "Its data is kept.")
  assert.match(appInstallSummary(appInstallFromWire({ ...wire, operation: "reinstall" })!).data!, /automations, inbox routes and connection grants are not restored/)
  assert.deepEqual(appInstallSummary(appInstallFromWire({ ...wire, review: { ...review, capabilities: {} } })!).access, ["No access beyond its own data"])
})

test("row 1668: appInstallDisplayName and appInstallNoticeSummary use human names and plain capability text for install, update and reinstall", () => {
  const mailReview = {
    appId: "com.chariox.mail",
    version: "0.1.1",
    publisherName: "Chariox",
    capabilities: { tcp: { allowedPorts: [143, 443, 465, 587, 993, 2525], allowDynamicHosts: true } },
  }
  assert.equal(appInstallDisplayName(mailReview), "Mail")
  assert.equal(appInstallDisplayName({ ...mailReview, displayName: "Chariox Mail" }), "Chariox Mail")
  assert.equal(appInstallDisplayName({ ...mailReview, displayName: "Chariox Mail" }, "Mail"), "Mail")
  assert.equal(appInstallDisplayName({ appId: "com.example.my-notes" }), "My Notes")

  const installNotice = appInstallNoticeSummary(appInstallFromWire({ request_id: "i1", operation: "install", review: mailReview })!)
  assert.equal(installNotice.heading, "Install Mail?")
  assert.equal(installNotice.summary, "Connects to any server (ports 143, 443, 465, 587, 993, 2525).")
  assert.equal(installNotice.oneLine, "Install Mail? Connects to any server (ports 143, 443, 465, 587, 993, 2525).")

  const updateNotice = appInstallNoticeSummary(appInstallFromWire({ request_id: "i2", operation: "update", review: mailReview })!)
  assert.equal(updateNotice.heading, "Update Mail?")
  assert.equal(updateNotice.oneLine, "Update Mail? Connects to any server (ports 143, 443, 465, 587, 993, 2525).")

  const reinstallNotice = appInstallNoticeSummary(appInstallFromWire({ request_id: "i3", operation: "reinstall", review: { appId: "com.chariox.camera", capabilities: { deviceCamera: true } } })!)
  assert.equal(reinstallNotice.heading, "Reinstall Camera?")
  assert.equal(reinstallNotice.oneLine, "Reinstall Camera? Use this machine's camera.")
})

test("capabilities.tcp and capabilities.deviceCamera report actual access in plain words", () => {
  const summarize = (capabilities: Record<string, unknown>) =>
    appInstallSummary(appInstallFromWire({ request_id: "i-tcp", operation: "install", review: { appId: "com.chariox.mail", version: "0.1.4", capabilities } })!).access

  assert.deepEqual(
    summarize({ tcp: { allowedPorts: [143, 443, 465, 587, 993, 2525], allowDynamicHosts: true, requireTls: true, allowStartTls: true } }),
    ["Connects to any server (ports 143, 443, 465, 587, 993, 2525)"],
  )
  assert.deepEqual(
    summarize({ tcp: { allowedPorts: [443], allowDynamicHosts: true, requireTls: true } }),
    ["Connects to any server (port 443)"],
  )
  assert.deepEqual(
    summarize({ tcp: { allowedPorts: [993, 465, 993], allowDynamicHosts: true } }),
    ["Connects to any server (ports 465, 993)"],
  )
  assert.deepEqual(
    summarize({ tcp: { allowDynamicHosts: true, allowedPorts: [] } }),
    ["Looks up DNS records for any server"],
  )
  assert.deepEqual(
    summarize({ tcp: { allowedPorts: [443], allowDynamicHosts: false } }),
    ["No access beyond its own data"],
  )
  assert.deepEqual(
    summarize({ tcp: { allowedPorts: [443], allowDynamicHosts: false, dnsSrvPrefixes: ["_imaps._tcp", "_imaps._tcp"] } }),
    ["Looks up DNS SRV records (_imaps._tcp)"],
  )
  assert.deepEqual(
    summarize({ tcp: { allowedPorts: [0, 70000, -1], allowDynamicHosts: false } }),
    ["No access beyond its own data"],
  )
  assert.deepEqual(
    summarize({ deviceCamera: true }),
    ["Use this machine's camera"],
  )
})

test("a prompt without a request, an App or a known operation is not an install prompt", () => {
  assert.equal(appInstallFromWire({ ...wire, request_id: "" }), undefined)
  assert.equal(appInstallFromWire({ ...wire, operation: "sideload" }), undefined)
  assert.equal(appInstallFromWire({ ...wire, review: {} }), undefined)
})

test("the kernel's app_install prompt is kept, and it does not end by itself", () => {
  const prompt = { kind: "app_install", session_id: "room-1", interaction_id: "app_install_1", title: "Install App", message: "Install this App?", approve_choice_id: "approve", refuse_choice_id: "decline", requested_at_ms: 1000, expires_at_ms: Number.MAX_SAFE_INTEGER, app_install: wire }
  const [parsed] = passkeyPromptsFromEvent([prompt], 1100)
  assert.equal(parsed?.kind, "app_install")
  assert.equal(parsed?.appInstall?.requestId, "install-1")
  assert.equal(parsed?.expiresAtMs, Number.MAX_SAFE_INTEGER)
  assert.deepEqual(passkeyPromptsFromEvent([{ ...prompt, app_install: undefined }], 1100), [], "an install prompt with no review is dropped")
})

test("the operation's outcome: running until it commits, is cancelled, or fails with its code", () => {
  const status = (phase: string, failure?: string) => ({ AppInstallOperationStatus: { operation: { request_id: "install-1", phase, ...(failure ? { failure } : {}) } } })
  assert.deepEqual(readAppInstallOperation(status("starting"), "install-1"), { state: "running" })
  assert.deepEqual(readAppInstallOperation(status("committed"), "install-1"), { state: "done", installationId: null })
  assert.deepEqual(readAppInstallOperation(status("failed", "app_wasm_runtime"), "install-1"), { state: "failed", code: "app_wasm_runtime" })
  assert.deepEqual(readAppInstallOperation(status("failed"), "other"), { state: "running" }, "another operation says nothing")
})

test("a rejected runtime names the repair and never suggests repeating the same install", () => {
  assert.equal(appInstallFailureReason("app_wasm_runtime"), "The App runtime on this machine isn't installed correctly. Reinstall Chariox.")
  assert.equal(appInstallFailureReason("app_install_node_runtime_unavailable"), "This machine has no Node.js that Chariox can use. Install Node.js 22 or newer with this machine's package manager, then try again.")
  assert.equal(appInstallFailureReason("app_install_node_configured_unusable"), "Chariox is set to use a Node.js that is gone from this machine or not accepted. Install Node.js 22 or newer with this machine's package manager, then reinstall Chariox.")
})

test("install refusals give a specific next step without exposing codes", () => {
  for (const [code, action] of [
    ["app_install_node_package_requires_rebuild", /publisher/i],
    ["app_install_agents_right_reserved", /only Apps from Chariox.*publisher/i],
    ["app_install_chariox_key_unknown", /Update Chariox, then install the App again from the Store/],
    ["app_install_package_invalid_signature", /publisher/i],
    ["app_install_package_incompatible_protocol", /update Chariox/i],
    ["app_install_package_integrity_mismatch", /new copy/i],
    ["app_install_publisher_revoked", /publisher/i],
    ["app_install_insufficient_storage", /free up/i],
    ["app_update_schema_downgrade", /newer/i],
    ["app_install_limit", /pending installs/i],
    ["app_install_approval_expired", /new installation/i],
    ["app_update_migration_failed_PRIVATE_CODE", /contact the App publisher/i],
    ["app_lifecycle_live_limit", /stop/i],
    ["app_lifecycle_deadline_prepare", /try again/i],
  ] as const) {
    const reason = appInstallFailureReason(code)
    assert.match(reason, action, code)
    assert.doesNotMatch(reason, /app_|kernel|PRIVATE_CODE/i)
    if (!code.startsWith("app_lifecycle_deadline")) assert.doesNotMatch(reason, /try again/i)
  }
})

test("unknown and missing install failures stay generic without recommending a blind retry", () => {
  for (const code of ["app_lifecycle_new_thing", "constructor", "__proto__", null]) {
    assert.equal(appInstallFailureReason(code), "The App could not be installed.")
  }
})

test("row 2412: directional contract failures tell who needs the update, and old and new pages stay readable", () => {
  const older = appInstallFailureReason("app_install_package_incompatible_contract_app_older")
  assert.equal(older, "This App needs an update before it works with this version of Chariox.")
  assert.doesNotMatch(older, /update chariox|publisher|try again|app_install/i)

  const newer = appInstallFailureReason("app_install_package_incompatible_contract_app_newer")
  assert.equal(newer, "This App needs a newer version of Chariox. Update Chariox before installing it.")
  assert.match(newer, /update chariox/i)
  assert.doesNotMatch(newer, /publisher|try again|app_install/i)

  // Cross-version: newer page meeting an older kernel's non-directional failure code.
  assert.equal(
    appInstallFailureReason("app_install_package_incompatible_contract"),
    "This App isn't compatible with this version of Chariox. Update Chariox or choose a compatible App version.",
  )
  // Cross-version: an older page (or unknown future sub-code) never leaks raw codes.
  assert.equal(
    appInstallFailureReason("app_install_package_incompatible_contract_future"),
    "The App could not be installed.",
  )
})

test("a destination that names a credential asks for an account, allowed what its routes need at most", () => {
  const install = (routes: unknown) => appInstallFromWire({ request_id: "i", operation: "install", review: { appId: "com.chariox.github", capabilities: { network: [
    { origin: "https://api.github.com", methods: ["GET"], credential: "github", routes },
    { origin: "https://plain.example", methods: ["GET"] },
  ] } } })!
  assert.deepEqual(appInstallAccounts(install([{ method: "GET", path: "/user", safety: "read" }])), [{ credential: "github", host: "api.github.com", allow: "read" }])
  assert.equal(appInstallAccounts(install([{ method: "GET", path: "/a", safety: "read" }, { method: "PUT", path: "/b", safety: "destructive" }, { method: "POST", path: "/c", safety: "write" }]))[0]!.allow, "destructive")
  assert.equal(appInstallAccounts(install([]))[0]!.allow, "read")
  assert.deepEqual(appInstallAccounts(appInstallFromWire({ request_id: "i", operation: "install", review: { appId: "a" } })!), [])
})

test("the grant is the kernel's request", () => {
  assert.deepEqual(grantAppAccountRequest("app_1", "work", "github", "entry-1", "read"), { GrantAppAccount: { installation_id: "app_1", account: "work", credential: "github", vault_credential_id: "entry-1", allow: "read" } })
})

test("a committed install says which installation it made; a cancelled one made none", () => {
  const status = (phase: string, extra: object = {}) => ({ AppInstallOperationStatus: { operation: { request_id: "i", phase, ...extra } } })
  assert.deepEqual(readAppInstallOperation(status("committed", { installation_id: "app_1" }), "i"), { state: "done", installationId: "app_1" })
  assert.deepEqual(readAppInstallOperation(status("cancelled", { installation_id: "app_1" }), "i"), { state: "done", installationId: null })
})

test("a grant counts only when the kernel's account list holds the binding the owner asked for", () => {
  const binding = { account: "work", credential: "github", vaultEntry: "entry-1", host: "api.github.com", allow: "read" } as const
  const bound = { account: "work", credential: "github", vault_credential_id: "entry-1", allow: "read", bound_at_ms: 1 }
  const listing = (accounts: unknown[], installation_id = "app_1") => ({ AppAccounts: { installation_id, credentials: [], accounts } })
  assert.equal(appAccountGranted(listing([bound]), "app_1", binding), true)
  assert.equal(appAccountGranted({ AppRequestFailed: { code: "invalid_request" } }, "app_1", binding), false, "a refusal that resolved is not a grant")
  assert.equal(appAccountGranted(listing([]), "app_1", binding), false)
  assert.equal(appAccountGranted(listing([{ ...bound, vault_credential_id: "other" }]), "app_1", binding), false)
  assert.equal(appAccountGranted(listing([bound], "app_2"), "app_1", binding), false)
  assert.equal(appAccountGranted(undefined, "app_1", binding), false)
})

test("an update's account list that cannot be read is not 'nothing to raise'; only a busy or unreadable store is worth asking again", () => {
  const listing = (credentials: unknown[], accounts: unknown[]) => ({ AppAccounts: { installation_id: "app_1", credentials, accounts } })
  const bound = { account: "work", credential: "github", vault_credential_id: "entry-1", allow: "read", bound_at_ms: 1 }
  assert.deepEqual(readRaisedAccountBindings(listing([], []), "app_1"), { state: "listed", raised: [] })
  assert.deepEqual(readRaisedAccountBindings(listing([{ credential: "github", origin: "https://api.github.com", safety: "write" }], [bound]), "app_1"), {
    state: "listed", raised: [{ credential: "github", host: "api.github.com", allow: "write", account: "work", vaultEntry: "entry-1" }],
  })
  assert.deepEqual(readRaisedAccountBindings({ AppRequestFailed: { code: "busy" } }, "app_1"), { state: "unreadable", retryable: true })
  assert.deepEqual(readRaisedAccountBindings({ AppRequestFailed: { code: "storage_unavailable" } }, "app_1"), { state: "unreadable", retryable: true })
  assert.deepEqual(readRaisedAccountBindings({ AppRequestFailed: { code: "not_found" } }, "app_1"), { state: "unreadable", retryable: false })
  assert.deepEqual(readRaisedAccountBindings({ AppRequestFailed: { code: "invalid_request" } }, "app_1"), { state: "unreadable", retryable: false })
  assert.deepEqual(readRaisedAccountBindings(undefined, "app_1"), { state: "unreadable", retryable: true })
  assert.deepEqual(readRaisedAccountBindings({ AppAccounts: { installation_id: "app_2", credentials: [], accounts: [] } }, "app_1"), { state: "unreadable", retryable: true })
})

test("an App declaring duplex voice shows that capability and filters setup to matching providers only", () => {
  const duplexInstall = appInstallFromWire({
    request_id: "install-voice-1",
    operation: "install",
    review: { appId: "com.example.voice", version: "1.0.0", capabilities: { voice: ["duplex", "duplex"] } },
  })!
  assert.deepEqual(appInstallVoiceCapabilities(duplexInstall), ["duplex"])
  assert.deepEqual(appInstallVoiceAccess(duplexInstall, appInstallSummary(duplexInstall).access), ["Use real-time duplex voice"])

  const catalog = [
    { id: "local-whisper", displayName: "Whisper", capabilities: ["listen"] as const, configured: true },
    { id: "local-piper", displayName: "Piper", capabilities: ["speak"] as const, configured: true },
    { id: "openai", displayName: "OpenAI", capabilities: ["listen", "speak", "duplex"] as const, configured: true },
    { id: "elevenlabs", displayName: "ElevenLabs", capabilities: ["listen", "speak", "duplex"] as const, configured: false },
    { id: "gemini", displayName: "Gemini", capabilities: ["duplex"] as const, configured: true },
  ]
  assert.deepEqual(filterVoiceProvidersForApp(duplexInstall, catalog).map(p => p.id), ["openai", "gemini"])

  const plainInstall = appInstallFromWire({
    request_id: "install-plain-1",
    operation: "install",
    review: { appId: "com.example.notes", version: "1.0.0", capabilities: {} },
  })!
  assert.deepEqual(filterVoiceProvidersForApp(plainInstall, catalog), [])
})

test("parseVoiceCapabilitiesFromWire and voice provider binding helpers validate exact wire shapes", () => {
  assert.deepEqual(parseVoiceCapabilitiesFromWire(null), [])
  assert.deepEqual(parseVoiceCapabilitiesFromWire({ Voice: { result: { event: "status" } } }), [])
  const parsed = parseVoiceCapabilitiesFromWire({
    Voice: {
      result: {
        event: "capabilities",
        providers: [
          { id: "gemini", display_name: "Gemini", capabilities: ["duplex", "unknown"], configured: true },
          { id: "openai", displayName: "OpenAI", capabilities: ["listen", "speak", "duplex"] },
          { id: "", display_name: "Bad", capabilities: ["duplex"], configured: true },
        ],
      },
    },
  })
  assert.deepEqual(parsed, [
    { id: "gemini", displayName: "Gemini", capabilities: ["duplex"], configured: true },
    { id: "openai", displayName: "OpenAI", capabilities: ["listen", "speak", "duplex"], configured: false },
  ])

  assert.deepEqual(bindAppVoiceProviderRequest("app_1", "gemini"), {
    Voice: { command: { op: "bind_app_provider", installation_id: "app_1", provider_id: "gemini" } },
  })
  assert.equal(
    appVoiceProviderBound({ Voice: { result: { event: "app_provider_bound", installation_id: "app_1", provider_id: "gemini" } } }, "app_1", "gemini"),
    true,
  )
  assert.equal(
    appVoiceProviderBound({ Voice: { result: { event: "app_provider_bound", installation_id: "app_2", provider_id: "gemini" } } }, "app_1", "gemini"),
    false,
  )
  assert.equal(appVoiceProviderBound({ AppRequestFailed: { code: "invalid_request" } }, "app_1", "gemini"), false)
  assert.match(appVoiceProviderFailureReason("gemini"), /gemini.*Settings → Voice/)
})

test("an App that acts by itself or as its owner never reads as having no access", () => {
  const lines = (capabilities: Record<string, unknown>) =>
    appInstallSummary(appInstallFromWire({ ...wire, review: { ...review, capabilities } })!).access
  assert.deepEqual(lines({ schedules: { incoming: ["digest"], maxSchedules: 4 } }), ["Runs by itself on a schedule"])
  assert.deepEqual(lines({ eventRouting: { generator: "dev.chariox.github", incoming: ["pull"], maxRoutes: 10 } }), ["Receives events from GitHub"])
  assert.deepEqual(
    lines({ eventRouting: { generator: "com.example.github", incoming: ["pull"], maxRoutes: 10 } }),
    ["Receives events from com.example.github"],
    "another publisher's generator keeps its full id",
  )
  assert.deepEqual(lines({ workspace: { credential: "github" } }), ["Commits and pushes code with your GitHub account"])
  assert.deepEqual(lines({ harnesses: { scope: "app_data", providers: ["claude", "codex"] } }), ["Runs its own agents (claude, codex)"])
  assert.deepEqual(lines({ schedules: null, eventRouting: null }), ["No access beyond its own data"])
})

test("row 2584: runAppInstallFollow formats failure heading with the App's human name, never its raw package id", async () => {
  const todoInstall = appInstallFromWire({
    request_id: "req-todo-fail",
    operation: "install",
    review: { appId: "com.chariox.todo", version: "2.3.2", publisherName: "Chariox" },
  })!
  const failures: Array<{ readonly requestId: string; readonly heading: string; readonly reason: string }> = []
  let finished = false
  runAppInstallFollow({
    link: {
      send: async () => ({
        AppInstallOperationStatus: {
          operation: { request_id: "req-todo-fail", phase: "failed", failure: "app_lifecycle_registration" },
        },
      }),
    } as never,
    key: "k1:req-todo-fail",
    install: todoInstall,
    answeredHere: true,
    schedule: () => () => {},
    isEnded: () => false,
    setCancelNext: () => {},
    onFinish: () => { finished = true },
    onFailure: failure => { failures.push(failure) },
    onFailedCode: () => {},
    toldFailures: new Set(),
  })
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(finished, true)
  assert.equal(failures.length, 1)
  assert.equal(failures[0]!.heading, "Install Todo")
  assert.ok(!failures[0]!.heading.includes("com.chariox.todo"), `raw package id leaked: ${failures[0]!.heading}`)
  assert.equal(failures[0]!.reason, "The App couldn't start reliably. Check for an updated version or contact the publisher.")

  // Explicit preferred display name is also honored for updates.
  const updateFailures: Array<{ readonly requestId: string; readonly heading: string; readonly reason: string }> = []
  runAppInstallFollow({
    link: {
      send: async () => ({
        AppInstallOperationStatus: {
          operation: { request_id: "req-mail-fail", phase: "failed", failure: "app_lifecycle_registration" },
        },
      }),
    } as never,
    key: "k1:req-mail-fail",
    install: appInstallFromWire({
      request_id: "req-mail-fail",
      operation: "update",
      review: { appId: "com.chariox.mail", version: "1.0.0" },
    })!,
    displayName: "Chariox Mail",
    answeredHere: true,
    schedule: () => () => {},
    isEnded: () => false,
    setCancelNext: () => {},
    onFinish: () => {},
    onFailure: failure => { updateFailures.push(failure) },
    onFailedCode: () => {},
    toldFailures: new Set(),
  })
  await new Promise(resolve => setTimeout(resolve, 10))
  assert.equal(updateFailures[0]?.heading, "Update Chariox Mail")
})

test("row 3229: an update that adds rights names only the new ones, in the kernel's words", () => {
  const review = {
    appId: "com.chariox.mail", version: "0.2.0",
    capabilities: { clipboard: ["read", "write"], network: [{ origin: "https://api.example.com", methods: ["GET"] }] },
    newRights: ["Write to your clipboard"],
  }
  const update = appInstallFromWire({ request_id: "u1", operation: "update", review })!
  assert.deepEqual(appInstallSummary(update).access, ["Write to your clipboard"])
  assert.equal(appInstallNoticeSummary(update).oneLine, "Update Mail? Write to your clipboard.")
  // A first install still shows everything the App can reach.
  assert.equal(appInstallSummary(appInstallFromWire({ request_id: "i1", operation: "install", review })!).access.length, 3)
})
