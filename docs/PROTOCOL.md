<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Chariox v1 Protocol

### Room request fields (local 1115, row 2403)

`CreateSession`, `GetSessionState` and `DeleteSession` reject unknown fields
with `invalid_request` before dispatch. The message names the field. This also
applies inside `agent_defaults`, `project_selection`, `setup` and
`worktree_placement`. To place a Room in an existing Project, send
`"project_selection": {"kind":"existing","project_id":"..."}`. Omitting
`project_selection` still selects the default Project. Read a Room with
`session_id` and delete it with `session_ref`.

The relay peer protocol stays at 481. Valid requests retain their wire forms
and clients need no higher minimum version.

### Catalog workflow copy reuse and run provenance (local 1041 / row 844)

Workflows started from the catalog (`RunWorkflowRegistryEntry` / `LoadWorkflowRegistryEntry`) keep one installed `WorkflowDefinition` copy per catalog entry + version and reuse it across starts. `WorkflowRegistryEntryMetadata` adds optional `version` (the `source_sha256` for single-file/builtin entries, or a canonical digest of all entry files for multi-file directories). `WorkflowDefinition`, `WorkflowRun`, and `RoomWorkflowRunSummary` add optional `registry_source: { entry_name, version, source_scope, source_sha256, definition_sha256 }` (omitted on non-catalog workflows and runs), pinning each run to the catalog entry + version it started from even after the catalog entry is updated.

MP-08 / MP-09 / MP-10 / MP-11: Chariox is in development; backward compatibility
with older kernels is not a goal. The managed-upgrade policy admits only the
current release and the previous release (636 and 629), plus the new target
910 while it is being prepared. Older kernels are
discontinued and re-provisioned when that simplifies the code, regardless of
whether an older protocol shipped.

### Kernel per-subsystem CPU attribution (local1048)

`DaemonHealth.projection.process` (`KernelProcessHealthSnapshot`) adds an optional `cpu` field (`KernelCpuAttributionSnapshot`: `cpu_percent_x10`, `window_ms`, `total_cpu_ms`, `thread_count`, `tokio_worker_threads`, and `subsystems` entries for `provider_runs`, `mcp`, `history`, `relay`, `pollers`, `durable`, and `other`), also returned in the owner-agent `kernel status` command response. Minimum-client decision: because `cpu` is additive and optional (`serde(default, skip_serializing_if = "Option::is_none")`), existing web and CLI clients ignore it safely and do not require raising their minimum kernel protocol version.

### Machine option architecture (local 1049 / relay peer unchanged)

`MachineOption` carries optional `architecture` (for example `"x86_64"` or `"arm64"`; omitted means `"x86_64"`), and `MachineAcquisitionRequest::Options` accepts an optional `architecture` filter (normalizing `"aarch64"` to `"arm64"` and `"amd64"` to `"x86_64"`, with omitted option architecture matching `"x86_64"`). `query` matching also searches `option.architecture`.

Minimum-client decision: no web or CLI minimum-protocol bump is required because both fields are optional on the wire and default to existing x86_64 behavior when omitted. Cloud gates emitting `MachineOption.architecture` on `relayTargetLocalDaemonProtocolVersion >= 1049` because older kernels deserialize `MachineOption` with `#[serde(deny_unknown_fields)]`. The shape snapshot is `apps/kernel/src/local/api/tests/protocol_shapes/machine-option-architecture-1049.json`.

### Machine resource protection (local1006 / peer445)

`UserConfig.config.kernel.resource_protection` and the corresponding
`UserConfigUpdated` configuration contain independent `memory`, `disk` and `cpu`
booleans, all true by default. `SetUserConfigValue` and `UnsetUserConfigValue`
apply these machine-local settings immediately through the kernel. Runtime
clients and forwarded requests read the same values. See
[Resource protection](RESOURCE_PROTECTION.md) for their behavior and public drill.

### Provider account copies waiting for a Vault

The receiving kernel answers the encrypted install request with
`provider_account_copy_target_vault_locked` and an expiry when it needs the
owner to open its Vault. The owner's `vault_status` resource includes the
pending unlock request. Unlocking, cancelling the request, or reaching its
ten-minute deadline clears it.

The copy request returns `ProviderAccountCopyWaiting` with the source and
target kernel IDs, operation ID, and expiry. The source retries the original
binding after that response and publishes the result on its
`provider_account_copies` resource. Clients follow that resource on the source,
including when they started the copy from the target. Copy progress and unlock
requests carry no credential material.

### Relay registration proof (relay peer 449)

A relay token and a kernel's public key do not make a kernel. The relay answers
every WebSocket upgrade with a fresh 32-byte challenge in the
`x-chariox-registration-challenge` response header. `daemon_register` carries
`proof`: the kernel identity key's P-256 ECDSA signature (SHA-256, 64-byte
`r‖s`, base64) over the JSON array `["chariox-relay-registration-v1", <relay
address>, <kernel id>, <hex SHA-256 of the relay token>, <challenge>]`. The relay
address is the upgrade's `Host` header, lowercased: the kernel takes it from the
relay URL it dials and the relay reads it from the same request, so a proof made
for one relay is refused by another.

The relay verifies the proof against the registration's `public_key` after the
token check and before it binds a realm, admits the kernel or displaces the live
connection of the same kernel. A refused proof closes only the refused socket,
with the reason, and logs `relay_registration_proof_refused`. One challenge
admits one registration: a second `daemon_register` on the same socket is closed
with `relay connection already registered; reconnect to register again`. A
heartbeat renews the token but cannot change the proven key; a heartbeat
registration with another `public_key` closes the socket with `daemon identity
key changed; reconnect to register it`. A kernel refuses a relay that offers no
challenge. The relay stays blind to traffic: it learns nothing it can decrypt.

### A kernel too old for the relay (relay peer 450)

A `daemon_register` the relay cannot read (a kernel older than the relay, such as
one that sends no `proof`) carries no traffic, as before. If its first frame still
names a kernel (`registration.auth_token`, `daemon_id`, `machine_id`,
`public_key`, a kernel capability and the optional `local_protocol`), the relay
runs the same token and identity checks as a real registration and, when they
pass, records the refusal for 150 seconds (an old kernel retries at least once a
minute; a live registration of the same kernel clears it). It closes the socket
with `update needed: this kernel runs protocol N (or reports no protocol) and is
older than the relay; update Chariox on this machine and restart the kernel` and
logs `relay_registration_update_needed`. The relay's machine list names each
such kernel under its machine as `update_needed_kernels: [{kernel_id,
local_protocol?}]`; a machine with only refused kernels is listed with
`kernel_count: 0`. The kernel's machine presence adds them to the machine's
`kernels` with that protocol, so clients show Update needed on the machine's own
entry, and never routes to or probes them. Cloud has such a kernel offline, so the
machine-list grant names every kernel the account links; kernel queries are still
granted the online ones.

### A kernel older than the relay stays reachable (row 973)

A kernel at or above the relay's registration minimum is registered and must stay
reachable, so that it can be updated through the relay. Two rules keep it so:

- The relay sends a kernel only the envelope kinds its registered
  `local_protocol` reads. `RelayEnvelope::first_kernel_protocol` names, for every
  kind, the first kernel protocol that reads it (`daemon_registered`: 1014,
  `daemon_ice_servers`: 1024, every other kind: the registration minimum); a
  kind newer than the kernel is left out. A new kind the relay pushes to kernels
  must name its protocol there.
- A kernel skips a relay envelope whose `kind` it does not know and keeps its
  link; it logs the kind once. An envelope of a known kind that does not parse
  still ends the connection.

Before this, the Landing 18.1 relay pushed `daemon_ice_servers` to Landing 17
kernels (local 1023): each failed to parse it, dropped its link, reconnected and
failed again, and no client could reach it to update it.

### Mirror v2 header `media_playing` (local 1015)

A DOM mirror v2 packet's header may carry `media_playing: boolean`: whether a mirrored `<video>` or `<audio>` element
of the page is playing (not paused or ended, with data to play), muted or not. A reset packet carries it; a delta carries
it only when it changed (compact wire, 489). Absent means nothing plays. The kernel sends a change at once, without
waiting for other page changes. A viewer keeps a Tab whose page plays media warm (row 486: never evicted under its
memory budget), and keeps the last value after its hidden view releases the stream. Media the page plays outside the
mirrored tree (an element never attached, Web Audio, a cross-origin frame's own player) is not counted.

### Relay registration result (local 1014, relay peer 451)

Deploy the acknowledging relay before upgrading kernels to this version. A
kernel waits up to ten seconds for `{"kind":"daemon_registered"}` and publishes
connected status and online Cloud presence only after receiving it. An older
relay that never acknowledges registration leaves an actionable refusal in
`RelayStatus`.

The relay checks `registration.local_protocol` before decoding the proof and
refuses versions below 1012 or registrations with no version. A refused or
malformed registration receives a `close` envelope with a reason before the
socket closes. For a kernel that declares protocol 1014 or later, the relay
queues the acknowledgment before the socket becomes routable. Earlier supported
kernels keep receiving their existing wire messages during the relay rollout.

While registration is refused, `RelayStatus.registration_refused` gives the
reason, next step, first refusal time and scheduled retry time in Unix
milliseconds. The kernel announces the refusal once to the attached owner
and retries consecutive identical refusals after 15 s, then every 30 s, so a
relay replaced under a refused kernel registers it within a minute. The first
refusal of a grant is answered at once with a new one from Cloud; if the relay
refuses that too, the same schedule applies.

A Cloud older than the kernel issues relay tokens without the relay's address
(`aud`), which the kernel does not use. `registration_refused` then says that the
web is older than this device and that updating it is enough, the owner gets one
notice on the device, and the kernel keeps asking Cloud, at least once a minute.
Both go when Cloud issues a token with an address. Machines on the device's own page
shows the refusal.

### MP-08 / MP-09 / MP-10 / MP-11 artifact read pages (local993 / peer432)

`chariox.read_artifact` accepts optional `offset_bytes` (default 0) and
`max_bytes` (default 8192, range 4–8192). Local and forwarded workspace reads
return `offset_bytes`, `total_bytes`, and `next_offset_bytes` (null at EOF), plus
the existing artifact, version and snapshot metadata. Continue with the returned
offset and the same path/domain; restart if the artifact version changes.
`content_text` pages preserve UTF-8 boundaries. `content_base64` pages encode
only the returned source bytes and decode independently; `byte_count` remains
the total opaque artifact size. An offset past EOF or inside a UTF-8 character
fails with an actionable error. The page cap leaves room for JSON escaping and
metadata under the shared 64 KiB MCP text bound.

### MP-08 / MP-10 / MP-11 handoff brief configuration (local protocol 527)

`UserConfig.config.history.handoff` and `UserConfigUpdated.config.history.handoff`
carry optional `codex_brief_model` and `claude_brief_model` strings. Unset keys
are omitted; the entire `handoff` object is omitted when both keys are unset.
Normal `/config set history.handoff.<key> <model>` writes use the shared kernel
config service and persist across restarts. No kernel-to-kernel peer shape changes
or client minimum-version changes are required for this optional config surface.

The populated response snapshot/hash is in
`apps/kernel/src/local/api/tests/protocol_shapes/handoff_config.rs`. The focused
live drill is `scripts/e2e-stack/context-switch/handoff-config-live.mjs` in the
companion validation-tooling change; it drives the built TUI over hosted WSS,
checks both populated response variants and protocol advertisements, and verifies
persistence after restart. Source tests alone do not establish live acceptance.


### Hosted terminal renewal (local protocol 472)

`RelayStatus.capabilities` advertises `terminal_relay_authorization_renewal_v1`.
Key-bound Cloud terminals probe this capability before relying on background
renewal through `IssueCloudRelayClientToken`. This contract preserves the
requested terminal subject, recipient key and exact target. Kernels without the
capability require an explicit kernel upgrade; their login-client tokens must
never substitute for a terminal grant. Transient target loss reconnects and
retries within the admitted grant lifetime. The existing relay peer protocol
and `client_connect` frames remain unchanged.

Account-session CLIENT grants are capped at Cloud’s 15-minute ceiling, including
keyed issuance and renewal. Machine-capability grants retain their existing
30-minute lifetime; clients use the returned expiry. Initial `/relay cloud client-token` commands issued by a local
account-linked kernel carry `--relay-token-issuer LOCAL_ENDPOINT ISSUER_DAEMON_ID`.
The shared client authenticates that local endpoint from the same private CLI
profile, checks the issuing kernel ID and renewal capability, and renews the
admitted subject, key, session and target through that kernel. Runtime requests
and events still travel directly to the target over the encrypted relay lanes.
A machine-only managed target must never replace the account issuer.

MP-08/MP-10/MP-11: an issuing kernel grants one canonical kernel target. For
this account's own kernels (the issuing kernel or its relay inventory) a Room
ID stays in the kernel attachment path and is not sent as a Cloud
shared-session identity. A foreign target keeps the Cloud shared-session scope
that admits the grant, and the client reports the session the grant carries.
Pairing aliases label the invitation and never appear in the grant’s allowed
targets.

If the original issuer is unavailable, the client displays a notice and retries
within the existing grant lifetime without changing authority or dropping the
admission. Recovery resumes renewal; reaching the original expiry ends the
session with an issuer-unavailable message. Authorization refusal still ends
admission promptly. The issuer route is public endpoint/ID metadata, not a
credential, and accepts only local Unix or loopback WebSocket endpoints. Moving
the launch command to another machine does not transfer the issuing profile or
make its local endpoint reachable. Legacy launch commands without issuer metadata
cannot automatically discover an account issuer from a machine-only target;
they retain their original lifetime with the existing warning/until-expiry path.


### MP-11 F7 public provider-run boundary (local protocol 435)

All client-facing provider-run responses (single/batch launch, read, selection,
external import and fork) and terminal snapshot/change events use
`PublicProviderRun`. This allowlist carries identity, selection, usage, state,
control capabilities, public import metadata and native session binding. It
omits provider launch environment/arguments, MCP authorization/configuration,
private resume payloads, launch manifests and free-form diagnostics. Native TUI
structured endpoints are projected only when the URL has no userinfo, query or
fragment. Internal persistence and authenticated worker launch/projection
contracts retain `RuntimeProviderRun`; no relay-peer shape changes in this
revision (peer protocol remains 73 on this branch).

The focused synthetic protocol drill is
`apps/cli/scripts/public-provider-run-protocol-drill.mjs`. It runs the Rust DTO,
response/event and private persistence regressions with a prebuilt kernel test
binary; it neither invokes provider accounts nor establishes live parity.


## Status

Draft protocol aligned with `docs/spec-v1.md`.

Apps Phase 1 protocol numbers were renumbered above release F on 2026-10-03 (local
N → N + 9 for 368–406, relay 58 → 69); see [PROTOCOL_PHASE1_RENUMBERING.md](PROTOCOL_PHASE1_RENUMBERING.md).

## MP-08 / MP-11: user-domain access (no grants)

The owner's agents use the owner's kernel browser, Computer and App views with no
grant, focus, epoch or lifetime; see
[MULTIDOMAIN_USER_DOMAIN_ACCESS.md](MULTIDOMAIN_USER_DOMAIN_ACCESS.md). The loader
tools take no arguments and `chariox.kernel_browser_share` is gone. The owner
terminal's `KernelBrowser` commands `list_grants`, `subscribe_grants`, `revoke_grants`
and `grant_room_computer`, the per-agent Room Computer switches, are gone with the
`user_domain_grants_changed` snapshot (local 1015). `grant_leased_computer` and
`revoke_leased_computer` answer `{agent_id, leased_computer}`. Browser
and App window projections no longer carry `kernel_id`, `kernel_name`,
`focused_agent_kernel_id` or `reachable_by_focused_agent`, and `UserAppView.access`
is removed. Vault, protected regions, sensitive approvals and App/passkey
validation keep their protections; ordinary text and text-producing key events use
the same Vault-only protected-target check. Observation reads never start or
restart Chromium for any caller; a stopped browser needs an explicit start/open
(`browser_unavailable`).

### MP-08 / MP-09 / MP-10 / MP-11: one-use Vault capture (local 963 / peer 412)

Command and file capture require `use_binding`, using the existing typed
`VaultUseBinding`: one environment name plus origin, stdin origin, or absolute
canonical workspace file path. Only its matching use and injection are granted.
Retries preserve the binding; unbound workspace entries are refused rather
than inferred. Browser capture permits at most one `use_on` origin and stores
a Site binding, or a TOTP binding when the call sets `totp` (the value is a
manual setup key or `otpauth://` URI, also read from a QR image with
`read: "qr"`, and the kernel computes the codes). A browser capture may instead
carry the same `use_binding` as command capture (environment, stdin or workspace
file), checked before anything is revealed; auth.md registration stores the issued resource Site binding.
Ordinary operations need no sudo or task approval; payment cards always ask.
See [capture and use](KERNEL_SUDO.md#vault-capture-and-use-by-command-and-file-vaudit-s2-s4).

### MP-08 / MP-10 / MP-11: A06 Vault generation and login (local 469)

Local 469 combines A04 (460) and A05 (462); relay peer 87 combines peer 82 and
86. A06 adds no serialized request or event shape: the MCP tool
`chariox.vault.generate` replaces `chariox.create_generated_credential`, and
`chariox.kernel_browser_paste_secret` accepts a live sudo window. See [Sudo windows](KERNEL_SUDO.md).

MP-08 / MP-09 / MP-10 / MP-11, local 956 / peer 405: Vault generation is an ordinary agent tool. Generated and captured entries persist `metadata.use_binding` with one exact destination and a value kind. Browser/HTTP site uses compare canonical origins (scheme, host, effective port), not host suffixes. Environment/stdin, file, TOTP and WebAuthn bindings are distinct uses. Bindings and card kind cannot be changed by overwriting or aliasing a handle. Payment-card values require one owner interaction per operation; ordinary values need no task approval or sudo. Only the encrypted Vault's actual setup/unlock still requires its key. `chariox_kernel_request` remains sudo-only.

### App bindings

App bindings use the existing trusted installation, admitted publisher key and
capability checks; an agent binds the owner's trusted installation to itself or to a
descendant with no card, no held-subset rule, no lifetime and no delegation. A binding
names only its installation (`ExtensionGrant` carries no `app_grant`); revoking one
binding revokes only that one. Leased, remote and slice agents use their Room
Browser/Computer route.

## 1. Scope

This document defines message classes and protocol contracts between:

- clients
- server relay
- kernel
- provider adapters

It is intentionally transport-agnostic at the message level.

Current implementation baseline:

- local daemon-client communication now defaults to a daemon-owned WebSocket transport with pushed events
- the older Unix-socket request/response IPC path still exists for harnessing/tests and compatibility
- daemon-OpenCode communication uses native local HTTP control plus SSE events

Target direction:

- one kernel-owned bidirectional transport for terminal clients
- one transport shape for both local and remote terminal members, with relay as a forwarding layer rather than a second authority
- relay is an external member that speaks the same transport contract, not a second kernel
- generic agent-facing transport remains deferred; current agent integrations continue to use native/provider-specific adapter protocols
- WebSocket is the current and recommended transport for the kernel-client path

## 2. Design Principles

- preserve native provider interaction semantics, using PTY passthrough where required and structured local provider protocols where they are stronger and officially supported
- reserve `/...` as the Chariox command namespace
- keep structured control surface intentionally small
- isolate capability/control errors from terminal stream
- ensure all user-generated in-transit payloads are session-E2E encrypted on remote transport, including prompts, workflow inputs/outputs, and transferred/attached artifacts
- this requirement applies equally to:
  - self-hosted relay deployments
  - any later managed relay deployment
- relay must only ever see opaque encrypted payloads plus the minimum metadata required for routing and liveness
- serialized instants must be absolute UTC values: RFC 3339 strings use a `Z` suffix and numeric
  timestamps are Unix epoch values; timezone-free wall-clock strings are not protocol instants
- an IANA timezone is carried only when the timezone is part of the operation's semantics, such as
  a recurring cron schedule; fixed UTC offsets are not timezone identities

Current sequencing note:

- OpenCode is the reference provider for the current development cycle
- protocol and adapter boundaries should stay future-compatible, but they should not be generalized prematurely at the expense of finishing the OpenCode-first runtime
- web/mobile clients come before multi-provider expansion in the current rollout order
- same-kernel remote clients should fit the same kernel-owned protocol rather than a separate remote-only API
- same-kernel remote agents remain part of the architecture, but their generic transport contract is intentionally deferred until Chariox has integrated more than one concrete agent family

## 2.1 Node Roles

The protocol should distinguish at least these logical roles:

- `client`
- `agent_endpoint`
- `relay_or_server`

The kernel remains the workspace/runtime authority in all cases.

## 3. Protocol Lanes

## 3.1 Terminal Lane (Provider Output Stream)

MP-08 / MP-10, allocated local protocol 508 / peer 116: persisted terminal
output carries its history `sequence`. Consecutive output or reasoning rows
with the same run, merge key and recipient scope may coalesce. `sequence_end`
is the inclusive last sequence; `sequence_byte_lengths` gives each persisted
row's UTF-8 byte length, in order. A single row omits both fields. Clients split
the range at these byte boundaries before replay deduplication, preserving
unseen rows when history hydration overlaps only part of a range. Gaps and
unsequenced bytes never join a persisted range.

MP-08 / MP-10, local protocol 1016: a terminal output record with
`replaces: true` takes the place of the row under its `merge_key` instead of
being added to it; the field is left out otherwise. The kernel streams a
Claude reply from its terminal as plain text under one merge key, and once the
transcript's block lands it sends the block's text once with `replaces: true`,
so every client's row ends as exactly the transcript text. The stored history
row is replaced the same way. A replacing record never coalesces into the
records before it. A replacement longer than one record (16 KiB) goes out in
pieces in one batch: the first has `replaces: true`, each later one has
`continues_replacement: true` and the same `merge_key`, and a client adds it to
the row the first piece set, wherever that row now is (after a tool row, or in
a later turn), never as a new row. A piece with no row to join starts one.

`GetSessionHistoryOutline.include_prefetched_content=true` returns optional
`prefetched_blobs` on each requested agent, including an explicit empty array
when no content is selected. The kernel selects up to 64 latest-turn detail,
assistant-output and steering blobs per agent, with a shared 1 MiB encoded
content budget. Other details remain available through the existing blob
requests. The outline's `steering` flag identifies budgeted steering prompts;
observed and recovery prompt envelopes retain their collapsed, on-demand role.
Clients that omit the request flag retain the earlier outline and blob paths.

Local protocol 1014 (provisional) adds latest-page deltas to `GetSessionHistoryOutline`.
An `after_sequence` map keys each agent ID to the previous reply's
`delta_cursor { after_sequence, revision }`. An empty map asks for a full page
and a cursor. The sequence is the highest projected sequence on the page and
the revision is an opaque witness for its rows. An expired, missing, or
out-of-window cursor returns the ordinary full latest page and a fresh cursor.
`AttachSessionView.history` and a latest read with both prefetch and an empty
map also return a full page with cursors. Older-page requests use
`cursor.before_sequence` and return the full requested page.

A delta agent has an empty `turns` array, the current `next_cursor`, and
`turn_deltas` in page order. Each turn lists its header (the ordinary turn
with empty entries and blobs and no summary), optional summary, entries, and
blobs. A number is an index into the previous page, flattened in this same
order for each turn with absent summaries skipped. An object replaces the
part in that position. A growing summary may be
`{ append_to, suffix }`: take the previous summary's text at that index and
append `suffix.entry.text`, using the suffix row's other fields. Missing
parts disappear from the page. A blob's revision changes when its contents
change even if its sequence range and display metadata are identical.
The caller applies the result as an ordinary outline before merging it into
the displayed transcript.

MP-08 / MP-10 / MP-11: `AttachSessionView` was introduced in 508/116 and
its first-screen behavior is updated in the allocated 518/126 bump. It
accepts the ordinary session/client/capability binding plus an optional
`preferred_agent_id`. `SessionViewAttached` returns an attachment, the normal
`SessionState` response under `state`, and the normal `SessionHistoryOutline`
response under `history`. The kernel uses the existing authorized and redacted
read commands, selects at most six visible agents in the preferred agent's pane
group and the latest turn without downloading tool/thought bodies. State and
history reads run concurrently after the ordinary attachment; details and older
turns remain available through normal history requests.
It binds through `AttachToSession` before either read, so later output
already includes the new recipient; a history failure retires that exact new
attachment through normal detach. This removes client round trips without
adding session or history authority.
The event subscription remains the existing attachment-scoped path. Its first
pump replays output for the new attachment, including output produced between
the initial read and subscription. Clients render the initial view while event
admission is pending, deduplicate replay by persisted sequence, and enable
prompt controls only after subscription and hydration settle. Clients below
508 retain their existing attach, subscribe, state and history requests.
External-agent grants cannot request this full-terminal response bundle.

MP-08 / MP-10 / MP-11, allocated 518/126: `GetClientCatalogRevisions` accepts
exactly the same owner/provider/profile/execution-location scope as
`GetProviderCatalog`. `ClientCatalogRevisions.revisions` returns content hashes
for `provider_accounts`, `provider_catalog`, `provider_commands`, and the existing
`terminal_commands` revision (`sha256:` prefix). It uses the normal scoped catalog
loader and refreshes stale metadata before returning a revision. It adds no
credential or provider execution path. Clients show their bounded private stored
inventories immediately, then compare revisions in the background after four
hours or explicit invalidation; unchanged inventories need no full download.
Older kernels retain ordinary full catalog requests. Projection subscriptions
send activity/metadata before terminal output batches on the same wake; the relay
still routes opaque packets and owns no session state.


### Conditional client catalogs (MP-08 / MP-10 / MP-11, protocol534 / peer142)

`GetClientCatalogSnapshot` takes the ordinary `GetProviderCatalog` selection in
`scope` plus nullable `known: ClientCatalogRevisions`. The response has
`ClientCatalogSnapshot.snapshot.revisions` and only changed sections:
`provider_accounts`, `provider_catalog`, `provider_commands`, `terminal_commands`.
An omitted section means unchanged only when its returned revision equals the
client's revision. No cache means `known: null`, returning all four sections.
Model discovery for a scope the kernel has not yet read can take many seconds.
A caller that already holds a catalog (`known` set) is answered at once: accounts,
commands and revisions are current, `provider_catalog` is omitted with the caller's
own revision, discovery continues in the background and `client_catalog_changed`
follows when it ends. Accounts are read after discovery, and a discovery that an
invalidation overtook is kept as stale metadata, never turned into a failed read.
Provider kinds/availability are projected from `provider_catalog`; a session's
live agent roster is never part of this cache. Account selection and admission
remain kernel-owned and caller-scoped.

Provider names (local 1029): each `provider_commands` entry also carries the provider's `display_name`, its
`backends` (what a person can pick when starting an agent, default first, each `{id, label}`; Claude: `claude-p`
"Claude -p" and `claude-headless` "Claude headless") and `hosts_third_party_models` (its catalog lists other
vendors' models and owns every catalog id no provider claims; OpenCode). The
section therefore doubles as the kernel's list of providers: clients name, offer and group providers from it and
keep no list of their own, so a provider added to the kernel appears without a client change. It adds no section,
no revision and no credential; the revision of `provider_commands` changes when the list does.

Both local and relay session/Room list subscriptions emit
`client_catalog_changed { revision }` on catalog invalidation or changed model
metadata. `revision` is a process-local change sequence, not a cross-restart
content hash. It contains no account data. Clients fetch conditional snapshots
on first connection, reconnect, and this event; they do not poll catalog data.
Authorized user/kernel-scoped cached catalogs can paint while revalidation
runs. Sign-out/account switch clears private browser caches; cache values never
include bootstrap credentials, provider authentication state files or clients.
Older kernels use the preexisting catalog requests rather than receiving a
protocol534 request.

What a client receives for these reads is recorded from a real kernel in
`apps/kernel/tests/client-wire/` (`apps/kernel/tests/client_wire.rs`): the
catalog snapshot with no provider signed in and with Codex signed in, the
provider command catalogs, the provider catalog and a new Room's session state.
Cloud copies the files when it moves its pin and its tests read them instead of
shapes typed by hand. A change to one of these replies fails that test until the
files are recorded again (`CHARIOX_UPDATE_CLIENT_WIRE=1 cargo test -p
chariox-kernel --test client_wire`) and the diff is committed with it.


MP-08 / MP-10: complete owned output/thought groups in initial history pages
also compact repeated delta metadata. `sequence_end`, `sequence_byte_lengths`
and `sequence_indices` retain each original row identity, including gaps left
by another agent. Clients reconstruct the rows before fragment reconciliation;
inline summaries admit all those identities while displaying one message.
The first row's timestamp is retained. Partial rows, tool snapshots and external
observations are not compacted; persisted operational history is unchanged.

Purpose:

- user keystrokes to provider PTY
- provider stdout/stderr/control sequences to clients

Semantics:

- byte-stream-like behavior
- no requirement for structured parse by Chariox for ordinary non-command traffic
- for providers with structured event streams, Chariox MAY render provider output into the client terminal without treating PTY bytes as the source of truth for turn lifecycle
- for same-kernel remote clients, the terminal lane should still be kernel-routed; relay changes the path, not the workspace authority

Suggested events:

- `terminal.input`
- `terminal.output`
- `terminal.resize`

`terminal.resize` carries the session id, dimensions, and an optional provider-run id. General
Chariox clients may omit the provider-run id to resize the session's active run. Provider-native
clients must target their own provider run so concurrent native terminals cannot resize each
other. When that run is projected from a leased worker, the home kernel forwards the resize to
the worker PTY and reports success only after the worker applies the requested dimensions.
Clients retry the latest dimensions after a transient transport failure.

OpenCode-specific note:

- OpenCode should graduate from PTY-polled `terminal.output` to adapter-fed output derived from its local event stream
- incremental assistant text should come from provider message-part delta events
- terminal rendering remains kernel-owned even when the source is a structured provider event stream
- the current protocol surface should be proven against OpenCode first before new provider families drive further adapter generalization

## 3.2 Capability Lane (Structured Daemon Actions)

Purpose:

- daemon-owned operations invoked from Chariox slash-command dispatch

Suggested request envelope:

- `request_id`
- `session_id`
- `capability`
- `args`
- `sent_at`

Suggested result envelope:

- `request_id`
- `status` (`ok` | `error`)
- `result` or `error`
- `completed_at`

Capabilities in v1:

- `shell.run`
- `dir.tree`
- `file.view`
- `file.edit`
- `screenshot.capture`
- `git.info`
- `file.transfer`
- `file.attach_transferred`
- `context.compact` (mapped from `/compact`)
- `schedule.*`

Slash-command routing rules:

- `/...` is parsed by Chariox before PTY forwarding
- `/<provider> ...` is resolved against the focused provider command catalog
- ordinary non-command input continues through `terminal.input`
- unsupported provider versions MAY produce warnings, but MUST NOT disable best-effort `/<provider> ...` completions by default

## 3.3 Control Lane (Structured Daemon->Provider Adapter)

Canonical operations in v1:

- `attach_file`
- `request_memory_update`
- `request_compaction_summary`

These operations are not typed by users into ordinary terminal traffic.

Chariox MAY route `/<provider> ...` invocations into the control lane after resolving the focused provider command catalog.

OpenCode-specific structured adapter contract:

- prompt submit maps to the provider session prompt operation
- `/<provider> ...` command invoke maps to the provider session command operation
- turn abort maps to the provider session abort operation and retains the provider session
- after abort, unscoped session errors settle a follow-up immediately only with matching current-prompt assistant evidence; if the accepted current user has no assistant and remains observably idle for five seconds, the kernel closes the stalled turn with an uncorrelated-error diagnostic
- provider lifecycle and output state are consumed from the provider event stream rather than inferred from PTY EOF or PTY idleness
- all registered providers fit behind the same daemon/client contract (generated from `apps/kernel/src/provider/descriptors.rs`):

<!-- provider-registry:start -->
| Provider | ID | Launch backends |
| --- | --- | --- |
| Claude | `claude` | `claude-p` (Claude), `claude-headless` (Claude interactive) |
| Codex | `codex` | `codex` (Codex) |
| OpenCode | `opencode` | `opencode` (OpenCode) |
| Antigravity | `antigravity` | `antigravity` (Antigravity) |
<!-- provider-registry:end -->

Provider hidden-context injection contract:

- Prompt submission from the kernel to a provider adapter is conceptually a `PromptEnvelope`, not one concatenated string.
- `visible_user_prompt` is the only prompt body that may be shown in Chariox prompt blobs, terminal input history, native provider prompt boxes, or user-facing prompt echoes.
- `hidden_system_context` carries Chariox runtime/system prompt material: runtime instructions, Workspace Live Sync managed/tracked instructions, native permission rules, workflow-level prompts, node-level instructions, granted capability summaries, continuation instructions, and utility-call instructions.
- Notes the user attaches in the web client (protocol 566) are prompt attachments with mime `application/vnd.chariox.note+json` (inline JSON `{quote, comment, source}`). Prompt assembly removes them from provider attachments and adds a `<user-notes>` block (source, selected text, comment) to `hidden_system_context`; Claude native TUI receives it through the same `additionalContext` bridge. History keeps the attachment, so the transcript shows chips. See `docs/MULTIDOMAIN_NOTES.md`.
- `attachments` remain structured prompt attachments and are not used to smuggle hidden system instructions.
- An inline attachment (`contents_base64`) is written to the agent's prompt attachment directory at admission, and providers receive its `file://` path. Codex has no file input item: the text of a textual attachment in that directory (UTF-8, up to 64 KiB) follows its `Attachment: <name> (<mime>) at <url>` line in the turn input; a larger or non-text file stays a path the agent opens itself.
- `manifest` records prompt template ids, template hashes or versions, assembly conditions, and the provider injection channel selected for the turn; the manifest is audit/debug metadata, not prompt UI content.
- Chariox MUST NOT implement hidden context by prepending text to `visible_user_prompt` and later redacting it from UI surfaces.
- The relay MUST treat prompt envelopes as opaque encrypted payloads and MUST NOT inspect, transform, redact, or split visible versus hidden prompt fields.

Provider adapter hidden-context channels:

- Codex adapters MUST send hidden context through `thread/start.developerInstructions` or `thread/resume.developerInstructions` when a Codex thread is created or resumed. Codex does not accept this context through `turn/start`; for kernel-managed Codex runs, the kernel MUST wait for the managed thread to become idle, unsubscribe, and resume the same Codex thread before a turn when the assembled hidden context fingerprint changes, preserving its conversation.
- OpenCode adapters MUST send turn-scoped hidden context through the instructions of the provider session, currently `PUT /api/experimental/session/{id}/instructions/entries/chariox`.
- Claude Code adapters MUST send turn-scoped hidden context through the `UserPromptSubmit` hook response `hookSpecificOutput.additionalContext`.
- If a provider channel is unavailable, the adapter may run without hidden context for that turn or restart the provider process with an initialization-scoped system prompt only when the caller explicitly accepts that behavior; it must not silently fall back to visible prompt injection.
- Live provider drills validate direct provider hidden-context channels in current supported harnesses. Prompt assembly changes that touch these channels must keep or update `pnpm --filter @chariox/cli run provider-context-injection:drill`.
- End-to-end prompt assembly changes must also keep `pnpm --filter @chariox/cli run prompt-assembly:drill` passing. That drill edits a temporary `~/.chariox/prompts/runtime/base.md`, runs real Chariox provider turns for Codex/OpenCode/Claude, verifies the model sees the hidden registry token through the provider-native hidden channel on successive turns, and verifies Chariox user-prompt history does not contain the hidden token.

Failed requests (protocol 393):

- A turn that fails before completing (provider error, rate or usage limit, crash, or a dispatch the provider did not accept) is not retried: its request is dropped. A user cancel keeps its own semantics and adds nothing.
- The failed turn gets a provider-error transcript entry, `Request not carried out: <reason>. It was dropped; send it again to retry.`, on every surface; provider rate, usage and billing limits read `usage limit reached`.
- Exception: a turn on another machine whose provider stopped answering (`stream_ended`, retryable, outside a workflow) gets no such entry. Its worker reports the failure alone; the home sends the request again, at most twice, or says that the turn stopped, through the turn's outcome and its own notice.
- The request stays on the agent as `AgentInstance.failed_requests` (`{prompt_id, excerpt, reason}`, omitted when empty, durable across kernel restarts). The next turn delivered to the agent's provider, which may resume a session still holding the request (Claude `--resume`, a Codex thread, an OpenCode session), carries a one-time `hidden_system_context` note: `Your previous request ("<excerpt>") failed (<reason>) and was not carried out. Do not act on it unless the user asks again; answer only the current request.` The field clears once the provider accepted that turn.

Prompt template storage:

- Chariox prompt templates are user-owned markdown files under `~/.chariox/prompts`.
- Source-controlled defaults may be materialized there for first run, but runtime assembly reads from the registry path rather than hardcoding prompt text in adapter code.
- Required templates include runtime base instructions, Workspace Live Sync managed instructions, Workspace Live Sync tracked instructions, native permission instructions, slice runtime instructions, MCP/skill continuation instructions, workflow turn/completion/intermediate-output templates, and utility-call templates.
- Cloud editing, if introduced later, edits this registry model and must not create a second prompt source of truth.

Provider-local visibility caveat:

- Chariox UI and protocol prompt blobs must hide `hidden_system_context`, but provider-local histories may still store it in provider-native form.
- Current provider harnesses expose hidden context in internal histories/transcripts: Codex history APIs, OpenCode message `info.system`, and Claude transcript `hook_additional_context`.
- The protocol guarantee is therefore “not visible in Chariox/native prompt input surfaces,” not “unrecoverable from provider-owned local state.”

## 3.3.1 Agent Endpoint Direction

Longer-term agent runtimes compatible with Chariox should speak a daemon-facing endpoint contract rather than requiring the daemon to launch only local child processes.

Required properties:

- bidirectional messaging
- explicit prompt or turn lifecycle
- explicit tool/runtime events
- health and capability advertisement

Existing providers like OpenCode may continue to be adapted through their native protocols.

## 3.3.2 Native TUI Agents

MP-08 / MP-10 / MP-11: local protocol 491 fences `CancelActivePrompt` with
optional `expected_prompt_id`. Native Codex resolves both requested display
thread and turn to the existing home-prompt binding. The kernel compares that
identity atomically when admitting cancellation, including leased agents;
stale and foreign controls return `NoActivePrompt` and leave the current prompt running.
The active identity or its pending submission alias is compared under the same
lock that marks cancellation. Legacy cancellation
without this field keeps its existing behavior. The CLI requires protocol 491
for the fenced request. Unix and relay attachments without a local advertisement
must confirm `exact_prompt_cancellation_v499` in the attached kernel's existing
`RelayStatus` capabilities; an unknown or older kernel is rejected before sending
the cancellation. Peer 101 is the paired admission generation; worker aborts
retain the existing lease, home-prompt and provider-run fences.

SteerActivePrompt takes a session, attachment, agent, the client-observed
`expected_active_prompt_id`, visible prompt and attachments. Ordinary steering
selects the current running Chariox prompt at admission. If there is no eligible
turn, or delivery was definitively declined, the kernel submits the input as the
next prompt. `ActivePromptSteered` reports the actual turn and steer IDs.
`PromptSubmitted` confirms the next prompt was queued or started. An uncertain
provider result never creates a second prompt. Native controls set
`require_exact_turn: true` to admit only the named running prompt and never
submit a new one. The worker still checks the exact home turn selected by the
kernel.
Codex native `turn/steer` maps both reply and projected display turn IDs to
home prompt IDs; its response retains the display turn ID. Utility threads
keep their provider-native controls. `thread/compact/start` resolves the live
managed provider conversation rather than the display thread.

The MP-08 / MP-10 focused source drill consists of
`mp08_mp10_active_steering_is_bound_to_an_exact_home_prompt` in the kernel
test binary plus the CLI `codex-managed-lifecycle.test` entry-point fixture:
submit → steer → compact → follow-up, interrupt, cold launch and stale controls.
Run alongside protocol shape/hash and native proxy utility/projection checks.
These credential-free fixtures prove routing and admission; signed/live
provider and ordinary-versus-Path-1 acceptance remain separate gates.

MP-08 / MP-10 / MP-11 (owner decision 2026-10-02): credential copying remains
unchanged across leased workers, managed-context imports and slices, including
profile-scoped Claude Keychain export and the Vault setup-token remote path.
Receiving kernels publish one non-blocking notice per renewable account and
Machine about possible refresh-token invalidation. API keys and Claude setup
tokens do not receive it. There is no credential sync or shared refresh authority.
A failed native renewal raises one kernel-owned `Log in to <Provider> on this
machine` RuntimeInteraction. Accepting invokes the existing official login on
the execution kernel; login success reloads the official harness and resumes the admitted Chariox turn.
Protocol v376 adds optional ephemeral `RuntimeInteraction.provider_login`
(receiving Kernel ID, official `ProviderLoginStart`, bounded terminal output).
Challenges and masked native responses are human-only, excluded from model
context, history and logs. Relay peer v68 updates/dismisses that projection
through the existing lease-authorized native-interaction bridge. Standalone
kernels use the same local path; no external auth coordinator is required.
Existing clients retain their minimum versions; rendering this optional login
projection requires v376. Older peer kernels reject the changed bridge version.

Native TUI agents let a user run a familiar provider CLI UI while the Chariox kernel remains the session authority.

Native TUI launcher command:

- `chariox <provider> [session-ref] [--kernel-port PORT|--kernel-url URL]` (where `<provider>` is any registered provider with a native TUI)

Semantics:

- if no session ref is provided, Chariox creates a session and its first native TUI agent
- if a session ref is provided, Chariox attaches a new top-level native TUI agent to that Chariox session
- local native TUI launchers default to the web-dev kernel at `ws://127.0.0.1:43119/kernel`; `--kernel-port` selects another local kernel port
- a native TUI launch never attaches to an existing provider run; every native TUI agent owns its own provider run
- prompts from the provider TUI are intercepted and submitted through the same kernel prompt path as Chariox clients
- prompts from Chariox clients are forwarded through the kernel-managed provider run so the provider TUI observes the same turns
- MP-08 / MP-10 / MP-11: a queued prompt retains its kernel-owned identity when promoted to active work; promotion clears its pending marker without replacing its ID, so native display turns, permissions and exact-prompt controls keep one binding
- native TUI provider runs are marked with `client_interface = native_tui`
- Claude's own folder-trust question on a native terminal (it appears when the folder is the person's home or the root, since a launch trusts the agent's chosen workspace itself) is one kernel-owned `RuntimeInteraction` per provider run, "Trust this Claude Code workspace?" with `Trust workspace` and `Don't trust`, in the session's active interactions: every client sees it, including one that attaches later. An answer from any client is typed into Claude's selector; answering in Claude's terminal withdraws the card. No serialized shape changes. Codex's and OpenCode's own first-run dialogs and the model-retirement dialog are drawn by the provider's terminal and have no card yet.
- Chariox clients must treat model/variant controls for those runs as provider-controlled; provider-native changes may be recorded when observable, but Chariox-side parameter mutation is disabled for the active native TUI run. OpenCode is the exception for model and effort: every prompt of its window goes through the kernel, so `UpdateAgentProfile` with only these two changes the agent and its run in place, idle or during a turn (the next message takes it)
- daemon health reports `duplicate_chariox_agent_bindings` when more than one active Chariox provider run is bound to one session/agent, and `multi_interface_agent_bindings` when active Chariox and native TUI provider runs are bound to the same session/agent
- daemon health `provider_catalog` reports whether provider/model metadata is cached, expired, and how old it is; clients should surface stale catalog state near provider/session launch diagnostics
- daemon-tracked provider process listings include PID and best-effort current RSS (`resident_set_bytes`) when the host can read it; clients should surface this beside teardown safety so provider memory pressure is diagnosable without external process tools
- `ExportDebugBundle { session_id, bundle_label, limit }` is the shared session-scoped debug bundle request for TUI, web, and remote clients. The caller supplies only a session id, optional label, and optional record limit; the kernel filters current structured logs by `session_id`, sanitizes the label, writes `manifest.json` and `logs.ndjson` under its own debug-bundles root, and returns `DebugBundleExported { bundle_dir, manifest_path, logs_path, log_root, record_count, limit }`. Clients must display the returned paths as kernel-machine-local paths and must not send arbitrary output directories.
- Agent inspection and pane chrome should surface the session home kernel/machine alongside agent placement, worktree, provider run, extension grants, and remote extension manifest state so users can distinguish session authority from worker execution.

Remote native TUI composition:

- remote native TUI mode MUST compose existing protocol paths rather than create a second prompt/runtime protocol
- provider-native TUIs and Chariox TUIs attach to the home kernel session through the same client/session attachment semantics used locally
- provider-native TUI prompts MUST enter the home kernel through the same `SubmitPrompt` path as Chariox prompts
- the home kernel MUST dispatch remote execution through the existing leased-agent relay path (`SubmitLeasedPrompt`, remote prompt attachments, remote MCP/skill checks, and related completion/cancel paths)
- `ExecutionLeaseCreated` MUST include `relay_peer_protocol_version`; the home kernel must reject a worker that omits it or advertises a lower version before `SpawnLeasedAgent`, and persist the negotiated version on the binding. For a restored binding with a missing or mismatched version the home kernel MUST first ask the worker for its present version with `Ping` and record the answer on the same lease. A worker that still speaks an older version MUST be refused before any leased prompt/native-provider dispatch, so stale remote kernels fail with an upgrade/restart action instead of breaking during provider tool calls
- the worker kernel MUST talk to the provider through the same kernel-provider adapter/server path used by ordinary worker-owned provider runs
- relay peer protocol v43 adds an optional profile-bound launch credential to leased prompt and remote native-provider launch requests. Home resolves this field only from the selected Claude profile's Chariox-vault setup token and sends it inside the end-to-end-encrypted peer packet. The worker rejects provider/profile mismatches, moves the value into the existing non-serializable zeroizing launch environment, injects only `CLAUDE_CODE_OAUTH_TOKEN` into the official CLI child, and never writes `.credentials.json` or durable kernel state. Missing fields remain compatible for providers and already-running worker runs; a new unattended Claude run without the field fails closed.
- relay peer protocol 453 (local 1016, Landing 15, row 577) removes that field again: a leased prompt or native-launch request carries no provider credential, and a request that still carries it is refused as an unknown field. A leased Claude agent launches from the worker's own tracked copy of the account (docs/PROVIDER_ACCOUNTS.md, "Leased Claude agents"). A profile's `materializations` can name a `copy` target.
- worker output, notices, completions, and permission interactions MUST return to the home kernel through existing leased runtime projection and native interaction relay paths
- relay peer protocol v3 extends leased runtime projection with an optional worker `provider_run` snapshot. The home kernel MUST project that worker-owned run onto the home session/agent, including any resolved `provider_session_id` and resume state, because some providers such as Codex only expose the durable thread id after the first turn rather than at launch time.
- relay peer protocol v7 correlates projected completions with `home_prompt_id`. Workers retain the latest settled completion for pull-based replay, and home kernels MUST ignore a stale replay when that prompt is no longer active. This makes a completion recoverable when a fire-and-forget worker projection is lost without allowing the replay to settle a later queued turn.
- relay peer protocol 383 (local 934) acknowledges pulled projections; both kernels must speak 383. Each `drain_leased_runtime_projection` carries the required `acknowledged_projection_sequence`, the last projection sequence the home applied for that leased agent (persisted by the home). A worker answering with `projection_sequence` keeps that projection and answers every later drain with it until a drain acknowledges it, then drains new output. A reply lost on the way home (a relay writer closing at reconnect, a home timeout) is therefore answered again: no output is lost, and the home applies each sequence once. The worker no longer pushes a projection after a steer; the home's next drain carries it. A home recovering a settled worker receipt (restart, cancellation) applies and acknowledges the retained output of that run before its completion.
- relay peer protocol 384 (local 935) binds `complete_leased_prompt` to the exact prompt it completes: the request carries `home_prompt_id` and `worker_provider_run_id`, like `cancel_leased_prompt`. The worker completes the leased agent's prompt only when it is still that home prompt on that worker run; a completion of an earlier or already finished prompt is refused with `leased_prompt_not_current` and changes nothing, so the current turn keeps running. A home treats that refusal as the prompt having settled on the worker. When the home prompt is still the one running but on another provider run (a relaunch the home has not followed yet), the worker refuses with the distinct code `leased_prompt_run_changed`; that prompt has not settled, so the home keeps its turn active and retries the completion once it follows the successor run. Both kernels must speak 217.
- MP-08 / MP-10 / MP-11: Skills v2 (local 533 / peer 141) replaces the v8 skill-grant requirement contract. Home-selected instruction packages and scope/state/revision follow every leased execution placement through `EnsureRemoteSkillPackages`. Both request and receipt require the current `execution_lease_id`; each materialization binds its stable `skill_id` and complete digest. Received packages must not synthesize agent grants or become a worker catalog. The older standard-worker no-copy exception does not apply to skills. MCP requirements and placement are unchanged.
- relay peer protocol v9 adds idempotent queued-prompt steering for leased agents. The home kernel keeps queue/history authority and removes the queued prompt only after the worker acknowledges provider delivery; the worker keys delivery by the home queued prompt ID, rejects stale active-turn targets, and replays acknowledgements without injecting duplicate provider input.
- relay peer protocol v10 forwards provider-targeted terminal resizes to leased worker PTYs. The worker validates that the requested provider run belongs to the leased agent and acknowledges the applied dimensions; the home kernel does not report a remote resize as successful before that acknowledgement.
- the provider-native proxy/launcher MAY translate home-kernel session output back into provider-native UI protocol or PTY rendering, but it must not become a session authority or bypass the home kernel prompt queue
- the relay remains transport-only and must not inspect or transform provider-native prompts, outputs, attachments, permissions, or history
- slice-backed native TUI mode follows the same contract: provider TUIs and Chariox TUIs attach to the home kernel session, `slice_ref` selects a home-managed worker execution environment, and the slice worker uses the same worker-owned provider adapter/server path as remote leased agents

MP-08 / MP-10 / MP-11, Skills v2 local 533 / peer 141: `native_details`
accepts the focused agent and a provider/account/execution/inventory-bound native
selection, never a client-chosen native root. Its read-only projection carries
source provenance, the file manifest and declared version; unavailable bodies
remain explicitly unavailable. Catalog `preview` returns a home review receipt
binding the mutation hash, resolved source revisions and complete-content digests.
`mutate` requires that receipt ID. Home must verify its owner, scope, revision,
expiry and reviewed staged bytes; approval must not fetch newer source content.

MP-08 / MP-10 / MP-11: Project-scoped skills bind the Project ID, independent
of Workspace membership. Local 533 adds `CreateProject { name }` /
`ProjectCreated { project }` through the ordinary Project service/actor. A named
Project can have `workspace_ids: []`; its legacy `workspace_id` shadow is empty,
never an executable cwd. A session chooses a valid execution cwd separately; choosing it does not add a Project folder.

Native TUI MCP and skill placement:

- MP-08 / MP-10 / MP-11: local native TUI provider runs use the same agent-scoped MCP grant filtering and home-owned Skills v2 resolver as ordinary local provider runs; skill state and explicit selection control instruction delivery, independently of grants
- standard home-worker native TUI may expose home-authorized remote extension manifests to the worker. Home-owned active extensions remain grant/revoke authoritative on the home kernel and execute on home through relay peer calls; the worker only advertises the manifest and forwards calls. Each forwarded call carries `invocation_id`, optional `provider_tool_call_id`, `attempt`, and optional `idempotency_key`; home reconstructs the current tool definition before execution and rejects stale or forged worker metadata, including calls from a worker provider run that is not the current remote binding.
- when an extension is explicitly worker-local, the home kernel may still compute grant-derived remote MCP requirements and pass those requirements to the worker launch/prompt path so the worker can fail fast on missing or mismatched local worker definitions before provider execution
- MP-08 / MP-10 / MP-11: every execution placement, including standard leased/native workers and slices, receives the effective home-selected Auto/Manual Skills v2 packages through `EnsureRemoteSkillPackages`; Off is not newly transferred. Verified revision/digest receipts bind to the current home/session/agent/lease/Project before dispatch. Received packages remain lease-private materializations, never a shadow worker catalog
- slice-backed native TUI still executes worker-local MCP commands on the worker side, so worker-local MCP commands and environment must be available in the slice image or injected slice environment; Chariox vault credentials remain home-owned and are exposed to slice workers only through home-authorized credential proxy calls and one-operation secret injection
- capability grants remain agent-scoped in all modes; native TUI launch must not expose ungranted MCPs. Provider-native skills remain independent, read-only `From <Provider>` entries; complete-content dedupe and conflict projection follow the home Skills v2 resolver, without modifying native sources

Native TUI permissions:

- provider-native permission requests MUST be represented as one agent-scoped, kernel-owned `RuntimeInteraction`
- that interaction MUST be projected to every Chariox TUI attached to the session, regardless of whether the current turn was submitted from a Chariox TUI or provider-native TUI
- answering from a Chariox TUI resolves the kernel interaction and the provider adapter/proxy forwards the resulting decision to the provider
- where a provider-native TUI can submit an approval response through a stable proxy or hook seam, the native response MUST resolve the same kernel interaction rather than bypassing it; first valid resolution wins
- if the provider only exposes the approval through a rendered PTY, Chariox may detect the rendered prompt and create the kernel interaction, then inject the resulting decision back into the PTY using the provider's native selection semantics

Provider-native credential enrollment callback bridge (local daemon protocol 241):

- an attached client first sends `ArmDeploymentCredentialEnrollment` to its home kernel. The arm is bound to the authenticated user and relay realm plus the exact enrollment, profile, target version, session, focused agent, and attachment ownership
- arms are kernel-memory-only, one-time, bounded by TTL and capacity, and shared by local and relay command routers for that kernel process. Expired, mismatched, consumed, or wrong-kernel arms fail closed
- the expected hosted helper subject is `deployment-credential-enrollment:<enrollment_id>`. `RequestCredentialEnrollmentInteraction` is accepted only from the encrypted relay client lane when relay-authenticated caller metadata identifies that exact `Service` subject and the arm's user and realm. Request-body identity is not accepted as authorization
- a relay-authenticated `Service` caller is request-scoped: the kernel rejects every local-daemon request other than `RequestCredentialEnrollmentInteraction`, even when the token's user is a session member
- the helper sends the provider authorization URL inside the encrypted kernel payload. Cloud and the transport-only relay receive no provider URL or callback content
- the kernel creates one ordinary agent-scoped `RuntimeInteraction` containing the authorization URL, a `Cancel` choice, and a custom choice whose `input_kind` is `secret`. Every attached web or TUI client receives the same interaction, and the first valid response wins
- cancel and timeout return terminal status without a callback. A submitted callback is returned only in the awaiting helper response; it is not stored in session state, projected as an event, included in command payload logging, or entered in the in-memory or persistent command-result cache
- this bridge drives the official Claude CLI callback seam only. Chariox does not implement OAuth authorization, token exchange, PKCE generation, or provider credential storage

Native TUI hidden context:

- MP-08 / MP-10 / MP-11: state-selected Skills v2 instruction context and other Chariox-only prompt injections MUST be delivered on the provider-facing path without becoming visible provider-TUI text
- Codex native TUI hidden context MUST use Codex `thread/inject_items` developer messages before `turn/start` or `turn/steer`, preserving the attached thread and keeping `input` limited to visible user text and attachments. Resumed threads use the same bridge; newly created ordinary threads retain `thread/start.developerInstructions`. Injection failures MUST fail the prompt rather than fall back to visible user input.
- OpenCode native TUI hidden context MUST use the same OpenCode prompt request `system` field as ordinary OpenCode provider runs
- Claude Code native TUI MUST use the `UserPromptSubmit` hook `additionalContext` path for hidden context; the hook emits a scoped context request id, and the Chariox CLI bridge or worker kernel writes the matching context response before the hook returns
- Claude hook context responses are scoped to the session, agent, and provider run; they must not expose broad kernel authority or accept arbitrary provider-origin file paths
- if a Claude hook context response is unavailable before timeout, the provider-facing hidden context is empty and the native TUI remains coherent; Chariox MUST NOT fall back to visible PTY prompt injection for skill bodies or system prompt blocks
- MP-08 / MP-10 / MP-11: ordinary prompt text containing an unresolved `$word` is not evidence of a skill selection or missing skill context. Only a kernel-resolved selection failure may produce the explicit hidden selection-error response and refuse that turn; stale source-bound selections remain actionable errors.
- local Claude native TUI can answer hook context requests through the launcher bridge and home kernel; remote/slice Claude native TUI answers them on the provider-execution side so worker-local or slice-isolated skill material is used

Provider-specific transport:

- Codex uses a native WebSocket proxy in front of a kernel-managed Codex app-server launched through the normal provider adapter (MP-08 / MP-10). Local, remote-worker, and slice placement all materialize agent grants through that adapter before the provider TUI connects. The proxy routes native prompts into the home kernel and projects kernel-managed turns into the native TUI; the existing leased-agent path selects worker execution. `--server-in-kernel` remains accepted for compatibility.
- OpenCode uses a native HTTP proxy in front of a kernel-managed `opencode serve`. The server's password never leaves the kernel that runs it: the proxy sends prompts, stops, model choices (`UpdateAgentProfile`) and permission answers as the kernel's own requests, and everything else as `NativeProviderServer { session_id, agent_id, operation }`. The kernel that runs the agent finds its run, so a window outlives a restart that replaces it; while the agent has no run, the request is refused with `native_provider_not_running`; the window then has the run started again (`LaunchProviderRun` with `native_tui`, after 5 s and at most every 30 s, with the model the agent has in the kernel by then; not if the agent left OpenCode or its account), and so does the agent's next message. The window sends the model it shows with each message. The proxy tells it (`session.model.selected`) when the kernel's agent gets another one (`ListAgents`, every 2 s at most), so that only a model chosen in the window changes the agent. While a message typed in the window waits for the agent, the proxy reads the queue (`GetSessionState`, every 3 s at most) and takes the message out of the window (`session.inbox.cancelled`) when it was removed or changed there. `request` puts one request to the server, if it is on the kernel's list of what the window needs (what it reads, and a few changes to the agent's own conversation), and answers its status and body, up to 8 MB (without the keys and headers in OpenCode's settings); `open_events`, `read_events` (after a position, waiting up to `wait_ms`) and `close_events` read its event stream. Only who acts for the agent's owner may send it. For a leased agent the home kernel forwards it as `leased_native_provider_server` over the encrypted link, and the worker adds the password. A stream that ended, that nobody read for a minute, or that a kernel restart took away reads as `ended`; the client then opens a new one and reads the conversation again. The proxy asks its own window for a password that only the two know.
- Claude Code has no stable provider UI/server split. Local and remote native TUI mode therefore use a kernel-owned PTY: the provider process runs where execution belongs, and the launcher streams/render-controls that PTY while the kernel projects prompts, output, attachments, status, and supported interactions back into the Chariox session.

## 3.3.2.1 Agent Pane Feed (local 1015)

One kernel projection per agent pane: what the web pane shows, in the kernel's words, so a
provider's own terminal (`chariox <provider>`) shows the same
thing through thin adapters. Clients render it; they derive nothing.

```text
Request  GetPaneFeed { session_id, agent_id }                   // pane_feed.get
Response PaneFeed { feed }
Request  ReportPaneSettings { session_id, agent_id, model?, effort?,
                              execution_mode?, permission_level? } // pane_feed.report_settings
Response PaneFeed { feed }
Resource pane_feed, params { session_id, agent_id }             // kernel_resources (4.1.1)
```

`feed`:

- `title`: one line for a terminal title, `Room · agent · N cards waiting · goal`. Codex has no
  status line, so the launcher keeps it in the terminal title (OSC 0) until every card is settled.
- `identity`: Room id and name, agent id and name, `parents` (names above a sub-agent, top
  first), Project, `placement` (the worker machine of a leased agent).
- `settings` as the kernel records them: provider, account, model, effort, and `execution_mode`
  and `permission_level` with the Room's defaults applied. A native launch uses the Room's
  default permission mode, as the web client does.
- `state`: `idle`, `working`, or `waiting_for_answer` while a card of this pane is open.
- `goal`: the objective of the agent's running goal.
- `cards`: the cards shown in this pane (the agent's own, and its sub-agents' through
  `shown_in_agent_id`), oldest first, with `asker_name` when another agent asks, choices, the
  typed `reply` (`secret` for a typed secret or the Vault passphrase), `requested_at_ms`, and:
  - `text_terminal`: decided by the kernel. Choices, a short reply, a typed secret and the Vault
    unlock passphrase are answered in the provider's own form. A page region, a browser hand-off,
    a passkey choice, a payment, a file pick, an App confirmation or install, a sudo request and a
    provider sign-in are not; the terminal shows `open_elsewhere` instead.
  - `open_elsewhere`: `Open in Chariox: <link>`, or with no Cloud pairing a line naming the Room
    and agent. Every answer is the usual `RespondToInteraction`; first answer wins.
- `stripes`: `{ id, kind, text, detail, at_ms }` in the kernel's words, in this order: commands
  of the agent the kernel holds for memory or disk (`Queued`, "cargo build · waiting for memory,
  2nd in line"), queued prompts (`Queued`), triggers (`Schedule`, `HTTP`, `Notification`, with
  `detail` "3 fired · 1 skipped", `Done` or `Offline`), a stopped task (`Task` or `/goal`, `detail`
  `Stopped`), `/goal · STATE`, `Blocked` (a task blocked on its owner with no card), armed wakes
  (`/wait-in`, `/wait-every`, `Waiting`), metaagent tasks (`/meta · STATE`, `Blocked`, `Plan`,
  `Completed`, `/meta · queued`), workflow runs (`Workflow`: "Run #4 waiting on Claude usage
  limit" for a run its person must look at, else the run's prompt) and `Usage limit`. `at_ms` is
  a deadline or next run; a client counts down to it in its own clock. Clients derive no stripe.
- `notices`: the person's unread notices from this agent, newest first.
- `link`: `<paired Cloud origin>/terminal?session=<Room>&agent=<agent>`, none with no pairing.
  The web client finds the Room in the person's lists; the link carries no card content.

A card id a client has not seen is new: a launcher whose person is away writes a desktop
notification (OSC 9) for it. A watched `pane_feed` is read again on every Room and Inbox change,
so an answer from any client reaches every terminal within a second or two.

`ReportPaneSettings` records what a provider's own terminal changed (its model picker, Claude's
"always allow" or "auto mode" as the person's choice) so every client shows it. Only an agent a
provider terminal runs takes it; nothing is applied to the run, which already runs with it.
The optional `effort` field has three states: absent leaves the recorded effort unchanged,
null clears it, and a string sets it. This lets a terminal report an explicit clear to every client.

While a provider's own terminal runs the pane's agent, a provider permission card has no
deadline: the person sits at that terminal. Its timeout applies again within 5 s of the
terminal's run ending. Peers are unchanged: the feed is read on the home kernel.

### Claude Code's terminal

The kernel is Claude Code's adapter; nothing runs in the launcher. A `chariox claude` run (never
a Chariox-run `claude-headless` one) reads its own pane feed on the run's MCP notification
stream (the authenticated `GET /mcp` Claude Code keeps open) as the run's owner:

- Status line: the kernel writes at most three lines that the settings' `statusLine` command
  prints, refreshed every 2 s: Room, agent path, account, model, effort, mode and
  permissions (`Ask first` or `Full access`); the state and `N cards waiting` with the first
  card's `open_elsewhere`; stripes and notices. Claude hides it while a dialog is open.
- Cards, oldest first and one at a time, as Claude's own `elicitation/create` dialog: a
  `text_terminal` card is a form (one choice from a titled enum, a text field for the reply);
  any other is URL mode with `link`, or the status line only when there is no link. Accept
  sends the usual `RespondToInteraction`. Decline or Esc means "not now": the card stays open
  for every client, and this terminal does not open it again. A card settled elsewhere closes
  the dialog with `notifications/cancelled`. Claude's own permission prompt is its own dialog
  (the card's native origin is this run) and gets no second one.
- Settings: the status line command writes the model and effort Claude runs with, every hook
  the permission mode; the kernel reads them every second and sends `ReportPaneSettings` for a
  change. Claude's first model reading is the launch choice under its full name. A mode switch
  shows on the next hook (Claude runs none for Shift+Tab alone); `plan` is mode `plan`,
  `default` is `build` with `required`, `bypassPermissions` is `build` with `yolo`, and Claude's
  finer modes (`acceptEdits`, `auto`) keep the recorded permissions.

## 3.3.3 Metaagent Event Prompts

Metaagent event notifications are Chariox runtime-origin prompts. They are not
hidden provider context, and adapters MUST NOT deliver them through hidden
system/developer channels. The visible prompt text should identify the message
as a Chariox runtime event, summarize what happened, and point the metaagent to
`chariox.meta.read_event`, `chariox.meta.turn_overview`, or
`chariox.meta.turn_blob` for detail payloads that are too large for the prompt.

Each recorded event carries prompt-delivery state so a reconnecting metaagent
can reconstruct what happened:

- `recorded`: the event exists in the kernel inbox but has not reached a provider prompt path
- `submitted`: the kernel submitted a visible event prompt to the provider path
- `steered`: the event was attached to an already-active metaagent turn
- `queued`: the event prompt is queued behind an active turn
- `delivered`: the provider accepted or completed the corresponding event prompt
- `failed`: delivery failed and the event should be visible as a liveness fault until retried or superseded

Provider-specific delivery behavior:

- Codex: event prompts use the ordinary visible user-prompt path for the bound
  Codex thread. If the Codex run is active and supports same-turn steering,
  Chariox may mark the event `steered`; otherwise the prompt remains queued and
  visible in Chariox prompt history.
- OpenCode: event prompts use the provider session prompt API as visible
  prompt content. Hidden `system` context remains reserved for runtime
  instructions and MUST NOT carry event notifications. OpenCode event-stream
  completion should update delivery status without relying on PTY idleness.
- Claude Code: event prompts are submitted through the same visible prompt path
  used for user turns. `UserPromptSubmit.additionalContext` remains reserved for
  hidden context such as skill bodies and MUST NOT carry event notifications.
  When Claude is exposed through a kernel-owned PTY, Chariox may render or steer
  the visible event prompt through that PTY only as provider-visible prompt
  input, not as a hidden hook response.

Required metaagent events, including owned-agent turn completion, owned-agent
turn failure, and owned regular-agent runtime interactions, must preserve
ordering per metaagent. Optional workflow subscriptions may share the same
visible prompt mechanism, but filtering and durable inbox state remain
kernel-owned. A missing provider run or delivery failure must be surfaced in
the event status and retry path rather than being silently dropped.

## 3.3.4 Regular Agent Room Tools (MP-08 / MP-10 / MP-11, A01)

PR1 is always enabled. Ordinary provider runs receive
`chariox.room.*`, command/guide discovery, public room history/trace, and the
existing workflow-code/registry tools. Legacy `/meta` remains available during
migration. Aliases share the kernel admission path; they do not create another
prompt or authority path.

Local daemon protocol 450 adds immutable `spawned_by_agent_id` to agent
projections and `created_by_agent_id` to workflows, runs and queued workflow
prompts. Missing legacy creators decode as unknown; controller identity never
backfills creator authority. Spawn creator is derived from the authenticated
provider actor, not accepted from a client command. Relay peer shapes are
unchanged in this PR.

Local daemon protocol 1000 replaces `spawned_by_agent_id` and the agent's
`controlled_by_metaagent_id` with one edge, `parent_agent_id` (`{"agent_id"}`,
absent for a root), and adds `spawn_key`, the parent's command id of the spawn
that created the agent. A caller above an agent controls it, at any depth,
whatever either agent's permission level or mode; any other agent of the same
owner, in any of the owner's Rooms, controls it as a peer when its own level
and mode are at least the agent's (row 405). An agent below it is never its
peer: it messages the agent, urgently too, and never controls it. The owner
changes the edge with
`SetAgentParent {session_id, agent_id, parent_agent_id}` (answered by
`AgentParentChanged {agent}`), and so does an agent of the owner, with the
owner's reach and no sudo window (`agent parent <agent> <parent|none>`). Both
agents are in the named Room, the new parent is an agent the caller acts for,
and it is never the agent itself or one of its descendants. The agent keeps
its id and history; its sub-agents and open decisions move with it, and their
next turns run within the new parent chain's limit. It leaves the old
parent's tree (`agent children`, `child_finished`); the old parent keeps only
the peer control every agent of the owner has. A message held for an agent
the owner stopped is delivered once the agent gets a new parent, as after the
owner's next prompt. A Room agent controls its subtree with `agent cancel`, `agent deadline
set|get`, `agent children`, `agent steer`, `agent message`, `agent promote` and `agent spawn`, and reads `agent usage` and
`agent profiles`. A message that is not urgent waits in its receiver's queue and never starts or steers a turn: a session lists it in
`queued_agent_messages` (`id` `agent-message-<n>`, `agent_id`, `sender`, `preview`: the first 200 characters, secrets redacted,
`truncated`: the message is longer; at most the next ten per agent, so a Room's state stays small; the recipient reads the whole
text from its inbox), and the person cancels it or sends it now with
`CancelQueuedPrompt` / `SteerQueuedPrompt` on that id; its sender promotes it with `agent promote <message-id>`. `agent spawn` takes `--account-profile`, `--permission
required|yolo`, `--deadline 90s|30m|2h|1d` and `--command-id`; a child never
has a higher permission level or mode than its parent, and a retry with the
same command id returns the same child. A child's directory may be inside the
parent's workspace or worktree, or in another Git worktree sharing the canonical
Git common directory of the parent's worktree. `agent spawn --dir <path>` selects
an existing directory; `--worktree <path> --branch <branch>` creates a worktree
from the parent's repository, including outside the parent's folders. An unrelated
existing directory or repository outside those folders is refused. The end of a child's work reaches its
parent as one urgent `child_finished` inbox event carrying `child_agent_id`,
`success`, the typed turn `outcome` and `deadline_reached`. It comes when the
turn ends; work the child left running is named in `background_work_still_running`
(absent when there is none), and its later end is the child's own event. When a newer wait of the
child took over what the task waited for, `continues_in_task` names the newer task and `note` says
that nothing was interrupted. Once all of the earlier task's work has ended, `ends_earlier_tasks`
names it in the notice of the newer task, or, when that task ended first, in the notice of the task
whose turn got the work's end or handled it from the inbox. Agents read `continues_in_task` as `continues_in_work`. The result of
`chariox.agents.run` carries the same fields. Its `public_answer.excerpt` carries the child's answer or explains why there is no
text answer and identifies the child agent and prompt to open in
`chariox.history.turn`. The answer is the turn's last message (behind a short one, under 1,024
characters, also the messages before it, which get the room it leaves), whole up to 4,000
characters and 7,000 bytes of JSON.
A longer one is its beginning up to the end of a word and one line that says how many characters
are missing and how to read them; `missing_chars` carries the number. The same text goes to an
agent on another kernel and to one that asked for a reply and gets the final answer. A reply sent
as a message (`Reply to message N: ...`) settles its request whole; a message over 32 KiB of JSON
is refused to its sender, never cut. `other_tasks_unfinished` is true while the child still works or
waits on another task. A turn that waited on a question when the kernel
restarted ends as `interrupted_by_restart`. The kernel
never deletes a finished sub-agent for its parent: it can still own running units,
live wakes or results nobody collected. Acking the event with `handled: true` keeps
the child, and only `agent delete` removes it. The relay peer protocol needs no
change for it.

Relay peer 442 adds `SetLeasedAgentDeadline {leased_agent_id, deadline_ms}`, answered by
`LeasedAgentDeadlineSet {leased_agent_id}`. The home sends it before it records the
deadline of an agent it leased to a worker (`agent spawn --kernel K --deadline`, `agent
deadline`, or a parent's deadline reaching a remote descendant). The worker arms the
deadline on the backing agent of the leased agent, so its own scheduler stops the run with
the home offline. The deadline-edit protocol makes `deadline_ms` required and nullable on both
local and peer requests: a time extends or shortens, and null clears. The worker
confirms the edit before the home commits it. Reached deadlines cannot be reset.
A deadline counts kernel uptime. The deadline tick leaves a heartbeat while a deadline is armed;
a starting kernel moves every armed deadline later by the time since that heartbeat, so `agent
deadline get` shows the remaining time continuing where it stopped, and the home sends each
leased agent's worker the shifted `SetLeasedAgentDeadline`, to every worker at once, until the
worker confirms. The worker kept counting while the home was stopped and enforces the value it
holds: a worker that refuses for good (a non-retryable answer, such as a deadline it already
reached) keeps it, so the home goes back to that deadline and says why in the room.

Local daemon protocol 1000 makes a
sub-agent's decision one card with one holder. The kernel keeps the holder (the
nearest parent that may answer, else the user) as state for routing and audit and
does not project it. A sub-agent's decision carries `shown_in_agent_id`, the room agent
whose panel shows it, from the moment it is raised (local 1006): the user sees it and may
answer it while a parent agent holds it, and the first answer wins. An external agent
following the room hears the same interaction id as an `interaction` event with
`value.shown_in` set once the user holds it; a decision a parent agent holds is not
listed to followers until it reaches the user. A holder agent gets an urgent
`child_decision` inbox event (`interaction_id`, `child_agent_id`, `child_alias`,
`question`, optional `detail` and `detail_truncated`, `choices`, `text_allowed`,
`needs_answer`). `detail` is the card's own text beyond its title (the command a permission
card allows), with secret-shaped values redacted (a secret with no recognizable prefix or
shape can pass) and cut at 1000 characters with a closing `…`; it is absent when the card has
no text beyond its title. `detail_truncated` is `true` only when the text was cut: the cut part
can hold the command that matters, so a holder passes such a decision with `agent pass`
instead of allowing it unless it can read the full card. The holder answers with the room
command `agent answer <interaction> <choice-id|text>` or hands it on with `agent
pass <interaction>`; both return `ChildDecision {status}` with `status` one of
`answered`, `passed`, `not_holder`, `settled_by_user`, `unknown_interaction`,
`invalid_answer`, and no text; `--room`, `--kernel` and `--machine` are refused
with `peer_decision_refused`, because a peer never settles a decision. The decision moves up at once, with no model turn, when its holder's turn
ends, errors, is cancelled or is blocked. A decision answered by a parent closes
as `resolution.via = "parent_agent"` and writes an `interaction.answered` audit event whose
`answered_by_agent` names the parent and `child_agent_id` the child that raised it. The relay peer protocol needs no change for it.

Agents may spawn without room agent-count limits, message any current room
agent, create workflows, and observe/run peers' workflows. A parent can delete
agents below it, including a child placed in another Room on this kernel.
Workflow mutations require the caller
or its direct child as immutable object creator. A peer workflow invocation
creates a separately caller-owned run, without changing definition ownership.
Running a peer's saved source may create a caller-owned definition/run; it
does not rewrite the peer artifact's provenance or application history.
PR1 agent-authored workflow declarations cannot provision extension grants;
owner-admitted capability paths remain separate until the capability-grants PR.
Current room, run/lease and creator fences apply after waits before effects;
a replaced provider run cannot receive an asynchronous room-tool result.

A peer a Room agent creates on another kernel with `agent spawn --room --kernel` ends
with its creator. Before sending the request, the kernel records the link under the spawn
`request_id`. An offline retry keeps the earlier attempt's link. When the creator is deleted, or its room ends or is deleted, the kernel deletes
each peer it created through the ordinary agent delete, audited as `agent.deleted`; on another
kernel that is the same-owner `DeleteRoomPeer` request (relay peer 442), which names only the spawn's
`request_id`: the receiving kernel finds the peer by the spawn key, whatever its room is called
now. A delete that arrives before its spawn created the peer waits for a spawn that is acting
and otherwise is remembered as the spawn's answer, so that spawn is refused and creates
nothing; `RoomPeerDeleted` answers both. A link stays until its delete is done, so an
unreachable kernel or a restart only delays it; a pass every 30 s and at start finishes what is
left, and a link older than seven days is dropped with an error log. Agents the creator only
messaged or followed, and sub-agents (which follow their parent), are not touched.

An agent may give a new agent its first prompt with `agent spawn --task '<text>'`.
The spawn carries the task to the kernel that owns the new agent. Admission
uses the new agent’s authority, limited by the spawner. Across kernels the agent
keeps the admitted mode and permission ceiling for agent-initiated settings
changes. The transcript records the spawner as `prompt_author`. Replaying the same spawn does not start
another prompt. A message sent separately to a peer remains an inbox message.

Before delegation, message submission or workflow invocation, the kernel
persists `room.obligation.registered` with actor/room/run/prompt, kind and
resource reference. A dispatch receipt records accepted resource identity or
a proven pre-admission rejection. Receipt-write failure after admission must
preserve dispatch and return the obligation/resource IDs so callers inspect
existing work before retrying. The receipt transaction finishes before newly
admitted provider dispatches are spawned, including when the receipt fails,
so a failing receipt cannot batch-roll back those startup writes.
Ambiguous post-commit failures retain intent;
PR1 does not add automatic replay, settlement, yield or recovery scheduling.
Those lifecycle semantics belong to PR2.

### Settings change while a turn runs, and a usage limit (local 1011)

A person or an agent changes a running agent's settings with the requests that change an idle one,
`UpdateAgentProfile` (provider, account profile, model, effort) and `UpdateAgentConfig` (mode,
permission level, directory). A running turn no longer refuses them: the kernel writes the new settings
to the agent at once, and answers `AgentProfileUpdated` / `AgentConfigUpdated` with `applies`
(absent is `now`): `now` (the agent was idle, or its provider takes the setting in place: the next tool
call reads the new mode or permission level; Claude sets both when its process starts, so for it they
follow `at_step_boundary`), `at_step_boundary` (the turn goes on in a new provider
process when its current tool call or message has finished, as the same prompt, task and pane turn,
with one kernel note of what changed; several changes of one step make one swap) or `at_turn_end` (the
provider cannot go on in a new process, for example another provider family, so the next turn starts
with the change). A tool call, question or permission wait that is still open is never ended. The
kernel records each accepted change as the durable event `agent.settings_changed` (old to new, who
asked, `reason`, when it applies) and writes one pane line, "Model changed to X, continuing.", when the
process took it. The first request that runs a changed process replaces it; a provider-native TUI is
read-only as before, and a leased agent still refuses while its turn runs. The cost of the swap is a
cold prompt cache for the first request of the new process (an account or model switch re-reads the
conversation at full price); the kernel has no prices and the change card does not count it.

An agent changes its own settings, or those of an agent below it, with the room command
`agent settings set [<agent>] [--model M] [--effort E | --clear-effort] [--account-profile P]
[--provider P] [--reason TEXT]` or, in a second command, `[--mode build|plan] [--permission
required|yolo] [--dir PATH]`; the command is the `UpdateAgentProfile` / `UpdateAgentConfig` request
with `reason` and the caller as the origin, so there is no other authority and no allowed set: an agent
changes its own settings, and an agent above it those of the agents below, exactly as the person does, with no
refusal and no card. The change applies mid-turn as above and stays; `agent.settings_changed` records who
asked (the origin of the call) and the pane line names them. The result of the command reads "applied, continuing" once the process takes the
change after the command's own tool call ends.

`agent settings [<agent>]` shows the active settings and any pending profile. Add `--at-turn-end`
to a provider profile change to keep a local agent's active turn on its current profile. The
command takes the same selections as the ordinary profile update and sends
`UpdateAgentProfileAtTurnEnd`. If validation needs a model list that is still loading, the
request waits for that account's list and reports any discovery error directly. Once validated,
an idle agent returns `now`. A busy agent returns `at_turn_end`
with `agent.pending_profile` containing the validated provider, account profile, model and effort.
The kernel saves that profile and applies it at settlement, before the next turn starts. If the
kernel restarts during the turn, the pending profile remains until recovery settles the turn.
A new request replaces the pending profile, and an ordinary profile update supersedes it. The
headless CLI accepts `chariox agent settings [set] <agent> [--session ROOM]`. It uses
`GetAgentSettings {session_id?, agent}` to read settings by ID, reference or alias, including
for a sub-agent. An ambiguous name requires a Room or agent ID.

### Lasting instructions of one agent (local 1090)

`UpdateAgentConfig.instructions` sets what one agent follows in every conversation, on every
provider; an empty text removes it. It is sent alone, counts from the agent's next message and needs
no confirmation. `SpawnAgent` and each `SpawnAgents` item take the same field, a sub-agent does not
inherit it, and a copy or replacement of an agent keeps it. A text over 8,192 bytes is refused with
its size and is never cut. `GetAgentSettings` returns `instructions: {text, changed_at_ms,
changed_by}`; `changed_by.kind` is `person`, `agent` (with `agent_id` and the `name` it had then) or
`external_agent`. `agent.settings_changed` records the size of the old and the new text, not the text.
The room command is `agent settings set [<agent>] --instructions TEXT | --clear-instructions`.

The kernel puts the text into the standing text of each run, after the runtime instructions and the
rules for all agents, which stay above it. Where it disagrees with AGENTS.md or CLAUDE.md, it wins;
those files are neither read nor changed. After a compaction Claude gets it again with the turn's
ids. The home kernel sends a leased agent's text with the launch and prompt messages it already sends.

The user setting `browser.h264` (`true` by default; `SetUserConfigValue`, read back in `GetUserConfig` as
`config.browser.h264`) says whether Browser and screen video may be H.264, the codec that can use the OpenH264 Video
Codec provided by Cisco Systems, Inc. Off, the kernel takes `avc1.420033` out of every `display_subscribe` offer and
picks VP8 (or VP9) from what is left: it neither downloads nor loads OpenH264, and uses no hardware H.264. A Tab crop
(`tab_display`) is H.264 only and is refused with `tab_video_h264_off`; the page mirror goes on, with its videos in VP8,
and `chrome_window` is null, so a client draws its own toolbar. A Room's screen runs in its slice, whose kernel does not
know the setting: the home kernel removes H.264 from the offer it forwards. A change ends the running streams with the
same `display_retired` refusal as a navigation, and each viewer subscribes again. A Computer screen in VP8 needs PyAV
on the machine; without it the refusal says to turn the setting on or install the library.

Two known limits of the setting. It does not reach a slice's own screen viewer
(Selkies): it always encodes H.264, in software with x264, never with OpenH264. Last, a slice's kernel
does not know the setting: once a Room browser in a slice was watched in H.264, its encoder goes on with VP8 after the
setting is switched off, and keeps Cisco's OpenH264 loaded, unused, while that encoder process lives.

When a turn ends with the usage-limit outcome, the kernel records `AgentInstance.usage_limit_stop`
`{prompt_id, provider, account_profile, account_label, stopped_at_ms, resumes_at_ms?, refused?,
state}` with `state` one of `asking`, `armed {at_ms}`, `resuming {since_ms, sent}` or `declined`. The reset
time is read from the provider's own words ("resets 4pm (UTC)", "resets Oct 28, 9pm (UTC)"); with
none the kernel backs off. A stop is status on the agent's row (`usage_limit_stop`: paused, with `resumes_at_ms`),
not a card, and the kernel raises a card only when the person has something to decide. The user setting
`agents.usage_limit_resume` left unset (the default) arms the stop at the reset and resumes by itself, with no
card, unless the person has a real choice: another account of the provider with room, and no orchestrator
above the agent owning the switch. Then the stop is `asking` and the kernel raises one decision,
`usage-limit-<agent>-<stopped_at>-<refused>`, titled **Usage limit reached**, with `resume_when_back`,
`not_now` and `continue_on:<profile>` choices; `not_now` raises nothing further. A person who set `ask`
themselves decides the resume: the stop is `asking` with no card at the stop and none before the reset; at
the reset one decision, `...-back`, titled **Usage is back** ("<agent>: usage is back."), with `resume_when_back`
(**Resume**) and `not_now` (**Leave paused**, the stop becomes `declined` and the row still says paused, with
`agent resume` to go on). `automatic` arms the stop at the reset time and never raises a card.
The kernel alone resumes: its one-second scheduler fires an armed stop at its time,
the first agent of an account alone for 20 seconds, then one every 5 seconds until the account is limited again (an agent an urgent message waits for goes on at once), so nothing depends on an agent that may sit on the same exhausted account,
and a restart finds the stop on the agent again. A task that was blocked by the stop goes on as the same
task; otherwise the agent gets one kernel prompt in the same conversation. The stop follows the turn that
failed last, so a resumed task that stops again is found again. `sent` is set once the resume turn was
admitted: a `resuming` stop that was never sent (the kernel went away first) is armed again at once, unless the
continuation was admitted: a turn of the agent runs, or the agent started a turn at or after the claim (the
continuation already finished; the agent's own saved turn start is the receipt, not the history), and the stop is then marked sent, so finished work is not sent again; a
resume the task could not take is kept armed for the next second. When the provider refuses
again the kernel retries after 1, 5 and 15 minutes (after 15, 30, 60 and 120 minutes when no reset time
was named) and then asks again. The person's decision is `UpdateAgentConfig.usage_limit`, given alone:
`{"action":"resume_when_back"}`, `{"action":"not_now"}`, `{"action":"cancel"}` (takes an armed resume
back) or `{"action":"continue_on","account_profile":"..."}` (moves the turn to another account and goes
on now). Given for an agent that no usage limit stopped, `resume_when_back` resumes and `cancel` (or `not_now`)
cancels its blocked task (see the blocked-task text under Hybrid Tasks); `continue_on` is refused.
A `declined` stop is part of `usage_limit_stop` so the row says paused. A sub-agent is in no room agent list, so its stop travels as `usage_limit_stop` on its `AgentTreeNode` of
`ListDescendants` (omitted when none; withheld from a viewer who may not read the node's parameters).
`child_finished` carries `resumes_at_ms` while a resume is armed. The room commands `agent
resume <agent>` and `agent resume cancel <agent>` let an agent above take an armed resume back at any
time and arm one unless the person set Ask me themselves; nothing depends on them. While agents wait for
an account whose newest reading is used up, the kernel reads its meter every minute. A reading that shows usage back
before the named reset sets `at_ms` of every armed stop of the account to that moment: an `at_ms` in the past means the
agent goes on as soon as its turn comes, and clients show no reset date then. `resumes_at_ms` keeps what the provider named.

### Agent deadlines (MP-08 / MP-09 / MP-10 / MP-11)

Allocated local protocol **585** adds `SetAgentDeadline {session_id, agent_id,
deadline_ms}` and `GetAgentDeadline {session_id, agent_id}`. Both return
`AgentDeadline {deadline}` with the executing kernel's durable deadline receipt.
The owner or an authorized coordinator may extend, shorten or clear a deadline
with the same request; a required null `deadline_ms` clears it. The kernel rejects new work after it is
reached and retries physical cleanup; `reached_at_ms` and `stopped_at_ms` distinguish
admission fencing from completed cleanup. The first stopped receipt and the
outside agent event with `reason:"deadline_reached"` commit together; cleanup
retries do not repeat the event. A kernel restart enforces overdue
work on startup. This does not add a relay shape; peer **181** is inherited.
Leased executors require their own deadline enforcement and are refused here.

`RelayStatus.status.capabilities` advertises `agent_deadline_v1` only when these
requests are implemented. Coordinator adapters check that capability before
sending either request. Without it they report no kernel deadline and may keep
a coordinator-side timer, whose process, network and access grant are required;
that timer is not durable kernel enforcement.

## 3.3.5 Durable Agent Tasks and Events (MP-08 / MP-09 / MP-10 / MP-11, A02)

MP-08 / MP-09 / MP-10 / MP-11: the integrated acceptance contract uses local
protocol **591** and relay peer protocol **197** (the agent-model line's 537/145
allocation and the landing's 567/175 are merged into this number). It combines main 520/128 direct browser/terminal carriers and
owner-managed machine/context admission with the agent-model 513/121 union:
it retains the agent-model
493/102 task, wake, Goal and leased-watcher contracts; main's local 490 bounded
relay response framing and socket-local receipts; and the native display,
App-view, Notes, grant, capture, DOM-mirror and agent-tab contracts integrated
at local 491. The display history includes bounded stripes (447), binary frames
with WebP tiles and scroll rectangles (466), and relay display push/ACKs (475).
Binary transport downgrade does not admit an obsolete worker runtime: remote
lease creation, restored bindings, Room browser forwarding, context transfer and
hosted slice receipts require peer 181 or newer. The aggregate also includes main's
local 491 / relay peer 101 (#974) kernel ownership, Room list and Room
workflow contracts. Client feature floors are listed separately below; the
merged 585/181 allocation identifies the integrated runtime contract; the landing's
567/175 `fonts` op `absent` list is part of it.

MP-08 / MP-10 / MP-11: 573/181 fences the leased assessment control identity.
The worker maps `completion-assessment:<backing-prompt-id>` to
`completion-assessment:home:<home-prompt-id>` only through its private durable
admission binding. Other assessments cannot supply this check's verdict, even
when their bytes arrive after its prompt boundary. Both kernels must speak 181;
178 workers do not provide this identity. Ordinary failed completions retain the
worker termination and settle as failed work.

MP-08 / MP-10 / MP-11: 934/383 makes the leased projection drain acknowledged
(see the leased runtime projection rules above). A kernel on an older peer cannot
drain an acknowledged projection.

MP-08 / MP-10 / MP-11: 935/384 binds the leased prompt completion to its exact prompt
(see the leased prompt rules above). 590 stays reciprocal for upgrade and rollback; 373 is
the oldest unpinned intermediate removed to make room. The worker also refuses every client
request (attach, prompt, mutation, read) on the hidden backing session of a leased agent with
`leased_backing_session_refused`, naming the home session, including a local terminal that carries
no user (the local membership exemption does not cover it); peer requests from the home are unaffected.

MP-08 / MP-10 / MP-11: coordinator-allocated 513/121 adds the paired terminal
actor normalization for display metadata/credits and the historical workflow
read policy. A run with neither immutable agent creator nor invoking-user proof
is visible only to the authenticated kernel owner, even when another member
has Full collaboration. List, Get, snapshots and updates mark it with
`created_before_ownership_tracking=true`; current endpoint/Room ownership never
reassigns it. Web/TUI label it **Created before ownership tracking · read-only**.
Coordinator decision of 2026-10-13 17:12: the authenticated kernel owner may
stop/cancel a non-terminal historical run, including a captured Room Stop.
Pause and Resume remain denied for everyone; other callers and all controls of
terminal historical records remain denied before idempotent shortcuts. Stop
never creates invoker proof or removes the historical label. New admissions retain
the transactional immutable proof. The shared agent-tab inventory minimum is 486
(`kernelBrowserAgentTabsMinimumProtocolVersion`), enforced by the OSS CLI's
`/access tabs` command. Owner-managed context transfer retains the C5 minimums
of local 520 and peer 128. The OSS CLI has no separate Goal or window-sudo
feature-version gate. The paired Cloud client defines its own web feature
floors; they are not shared OSS minimums or implied by the aggregate allocation.
The version-bound aggregate snapshot
and encrypted lease-admission drill cover both parent contracts and rejection
of older worker contracts.

MP-08 / MP-10 / MP-11: coordinator-allocated 513/121 adds the paired terminal
actor normalization for display metadata/credits and the historical workflow
read policy. A run with neither immutable agent creator nor invoking-user proof
is visible only to the authenticated kernel owner, even when another member
has Full collaboration. List, Get, snapshots and updates mark it with
`created_before_ownership_tracking=true`; current endpoint/Room ownership never
reassigns it. Web/TUI label it **Created before ownership tracking · read-only**.
Coordinator decision of 2026-10-13 17:12: the authenticated kernel owner may
stop/cancel a non-terminal historical run, including a captured Room Stop.
Pause and Resume remain denied for everyone; other callers and all controls of
terminal historical records remain denied before idempotent shortcuts. Stop
never creates invoker proof or removes the historical label. New admissions retain
the transactional immutable proof. The consuming web floor is 513.

MP-08 / MP-10 / MP-11: local protocol **516** orders a DOM mirror read
(`mirror_next`) behind every earlier `mirror_input` of the same mirror
subscription and generation that reached the kernel first; the read never holds
later input. A 516 client writes the read right behind a key, so the key's echo
shares one relay round trip with input; kernels through 515 retain the
input-reply-then-read path. The target's 513/121 lacked this ordering, so the
coordinator allocated 516/124 above it; 511 is no longer an ordering floor.

MP-08 / MP-10 / MP-11 G08: legacy recall tools (`chariox.search_recall`,
`chariox.query_recall`, used while room agent tools are off) keep the
`scope` values `current_session` and `all`; the argument shape is unchanged.
Both values resolve to the caller's own session, including under `/sudo`; any
other `session_id` is denied before lookup. The room history tools
(`chariox.history.search`, `chariox.history.read`) follow the same rule.
`chariox.history.turn` also reads one turn in another room of the same owner: its answer and, when
it failed, its `outcome` and `failure_reason`, and nothing else. The caller names the exact
`agent_ref` (agent id) and `turn_ref`, and either is above that agent or was told that turn's answer
in its inbox. A guest's turn reads no other room. An agent
in a live `/sudo` window reads another session through `chariox_kernel_request`
with the typed recall request, which needs the owner's per-operation scope
approval and is audited.

MP-08 / MP-09 / MP-10 / MP-11 A10: leased watched processes use the existing
signed, lease-scoped peer connection. Home owns the task, registration and inbox;
worker owns a durable launch receipt and the common watched-process supervisor.
Start is pinned to the current home prompt, worker run, placement and lease.
Queries and cancellation retain that exact launch identity across turns. A lost
Start response is reconciled by query, never by another execution. Worker restart
or lost supervision produces source loss; a persisted PID is not a live handle.
Older workers fail admission before creating a launch. Kernel-managed cwd,
permission approval, output protection and pinned process signals apply on worker.

A watched command that the provider's own sandbox does not cover asks one kernel
interaction ("Run watched command outside the provider sandbox?") with the choices
Allow once, Allow for this agent and Deny. Allow for this agent is the only grant: it covers every
later watched command and job of that agent on this kernel until the agent's
permissions change, its room ends or a parent revokes it. There is no per-command
or per-watch grant, so an agent that polls with many watches raises one card, not
one per watch. A command a leased worker runs for its home has no grant (Allow once
and Deny only), because a grant would sit on the worker, out of the parent's reach.


Local protocol 452 projects independent
`agent_work` in the shared session snapshot. The kernel owns their SQLite
ledger, attributed inbox, obligations and exact provider acceptance receipts.
Task prompt IDs stay stable through admission, queueing, promotion and replay;
provider-native settlement must reconcile the same task. New user work cannot
hide an older incomplete task. The shared TUI status prioritizes blocked tasks
and shows wait reason/deadline and aggregate unresolved obligations. Web and
native clients must consume the same projection; client integration is required
before claiming visibility on those clients.

MP-08 / MP-09 / MP-10 / MP-11, local protocol **936**, relay peer **385**:
`chariox.request_popup` accepts optional `wait` (default `true`). Blocking
questions keep their existing response and turn lifetime. With `wait:false`,
the tool returns `{interaction_id, registration_id}` immediately. Its ordinary
`RuntimeInteraction` adds optional `asking_task_id`; older clients can ignore
that field and answer using the unchanged `RespondToInteraction` request.
No additional card or client request is introduced.

Local protocol **1012** / **1041**: the reply to `RespondToInteraction` is a small acknowledgement,
`InteractionResponded {interaction_id, choice_id, outcome}` with `outcome` `answered` or `dismissed`;
it no longer carries the Room `session`. A Room can be larger than the most a state-changing request
through the kernel gateway may return (the request ran, yet the caller was told it failed). A
client reads the Room after an answer from its events, or with `GetSessionState`. An answer to a
card someone already closed is still an error that says so, never an outcome. On a waiting Question
card (`work-blocked-*`), choice `dismiss` hides the card everywhere while the agent keeps waiting
and returns `outcome: "dismissed"`; choice `stop` ends the wait and returns `outcome: "answered"`;
a text `reply` resumes the agent and returns `outcome: "answered"`.

An async question is the `interaction` kind of the existing durable wake
registry. The asking task owns its obligation and completion registration;
`events.yield` may include that registration alongside other sources. A turn
whose only unresolved obligations are questions may finish normally: settlement
retains those registrations as a wait. Other unfinished work still requires
normal completion or an explicit valid yield. The question survives native turn
completion and kernel restart, including its original absolute deadline.
The retained wait uses the latest outstanding question deadline, bounded by
clients' four-digit ISO year range. A question without a timeout contributes a
deadline 30 minutes after settlement, using the same default as explicit waits.

A failed provider turn keeps the task blocked with the provider failure reason
and its pending questions intact. The owner must reconcile and resume or cancel;
a question does not convert a failed turn into a healthy wait. Answers remain
in the durable inbox for reconciliation after owner resumption; automatic
delivery cannot restart the blocked provider.

The first admitted answer commits a `source_completed` inbox event with the
resolution in `payload.public_answer`: `interaction_id`, `status`, `choice_id`,
exact `reply`, authenticated `answered_by`, `user_id`, `agent_id`, `client_id`
and `connection_class`, plus the usual wake/task attribution. The existing
inbox delivery and provider acceptance machinery starts the next idle turn;
retries cannot produce another occurrence. Session membership and existing
grants govern who may answer. A deadline produces `status:"timed_out"` with
the fixed default choice/reply when configured, or null choice/reply otherwise;
its answerer fields are null. Stop, task cancellation or agent/session removal
withdraws the question without applying its timeout default. Withdrawal uses
`source_lost`, including the existing `public_answer.cancelled:true` receipt
when a task cancels its wake. An ended asking task receives no new provider
turn. Resolution commits before projection removal, so restart closes a leftover
resolved card.

Ordinary provider runs receive `chariox.events.subscribe`, `subscriptions`,
`unsubscribe`, `inbox`, `ack`, `yield` and `blocked`. Each requires current
`task_id` and `origin_prompt_id`; room/run/turn fences precede resource lookup
or mutation. A valid yield names admitted completion registrations; open work it
does not name is never refused: it stays open and the result lists it as
`open_work_not_waited_on`. `cancel` takes wake ids to cancel in the same call, and a
turn that ends without a wait drops the timers it armed (waiting on a timer
keeps it). `deadline_ms` is optional for ordinary and goal tasks:
without it the kernel sets `wait.deadline_ms` to 30 minutes after the yield.
A source may wake the task earlier; reaching the deadline closes the transcript
wait row as timed out and wakes the retained task with `deadline_reached`.
Waiting commits only
when the official provider turn settles. Source completion/loss and overdue
waits wake the retained task; ACK and provider acceptance remain distinct.

MP-08 / MP-09 / MP-10 / MP-11: `chariox.events.cancel_wake` also accepts an
earlier task's retained source from the same agent, room and owner. The caller
still supplies the running turn's task and prompt IDs. Source ownership stays
with the original task; its cancellation outcome invalidates the original
wait, and a watched process settles only after physical exit. An owner Resume
or corrective continuation takes precedence over that task's pending inbox
delivery, so the event cannot create a replacement task during admission.
Cancelling a wake that already ended (fired, exited, lost or cancelled) is
idempotent: the answer is `settled:true` plus `final_state`; an unknown wake ID
stays an error.

Row 470: an agent with several prompts has a task per prompt, and an earlier task may still wait
on a timer or watched process. A newer task's `yield` takes over the live timers and watched
processes of earlier tasks that wait on nothing else (no goal, no unread outcome, no other work to
settle) and ends those tasks quietly, so one source firing is one wake. An earlier task whose wait
times out beside a newer task of the same agent starts no turn: a newer waiting task takes its
sources over; a newer working task defers the timeout until it waits or ends. A wake the agent
cancels from any of its own turns leaves a handled receipt, never a turn. A second
`chariox.events.process` for the same argv, label, match text and directory returns the armed
watch with `already_watching: true`. Read-only: `chariox.events.subscriptions` carries `waits`,
every wait of the agent's other tasks, and `chariox.events.wakes` takes `wake_id` to read one wake
and its task's wait. No serialized shape of a client protocol changes.

A workflow node that yields remains supervised by its durable task after the
native provider turn ends. The returned workflow run ID stays live and
addressable for cancellation. Wake and owner continuations retain the same
workflow/node context; cancelling the run cancels its bound tasks and resources.
Orphan reconciliation and workflow completion must respect those retained
tasks, including physical resource settlement after cancellation. The canonical
`workflow_run` obligation and legacy `workflow` spelling share completion-source
admission and settlement, so cancellation also releases the parent's wait.
This lineage is private kernel storage and adds no serialized client fields.

A final answer with unresolved obligations other than the async-question wait
described above gets one persisted corrective turn,
then blocks if still invalid. Unfinished work without a live wake source is
corrected or shown as blocked, never silently left idle. The kernel sweeps every
30 seconds. Timer acknowledgements and repeated continuations do not limit
automatic wakes. Fifteen minutes waiting without progress
produces a notice. A delivery a kernel restart or a lost turn interrupted is settled
by the kernel before each sweep, never by a person: when the receiving turn took the
event (a queued or running prompt, or a task of its own) it is accepted; otherwise the
same event and sequence return to pending with a fresh refusal budget (receipt state
`recovered`) and the normal inbox path delivers it to a later turn at most once. A
steer is always put back. Damaged ledger/source rows are retained and quarantined; a
damaged interrupted row is skipped and logged without stopping the pass. A task whose
only open work is finished sources with an unacknowledged outcome ends done after the
one correction instead of blocking.
MP-08/MP-10/MP-11: each admitted delivery gets a full two-minute receipt
window. Repeated refusals while idle have a separate bounded retry clock;
an active recipient turn clears that clock. Unsupported or refused steering
stays queued through long turns and retries when the recipient becomes idle.
Steer rejections do not start the idle-refusal clock; idle refusals start it at
receipt time. An exhausted idle refusal ends as a failed delivery, with a receipt
for the sender or wake and without an owner decision. A damaged refusal clock is
retained and quarantines only its
own delivery through the owner-action path; supervision of other Rooms continues.

`chariox.send_agent_message` defaults to nonurgent and no reply. A send returns at once
with the message id (`status` `queued`, or `steering` for an urgent one); delivery runs
on the kernel's own account afterwards, so a busy receiver or a change to the sender
never fails or duplicates it. Nonurgent
messages wait behind active work; idle/yielded receivers wake. Urgent messages
use the existing exact-turn steer path, with rejected/unsupported steering
retained for a later wake and uncertainty pinned. Explicitly stopped receivers
keep pending items. `reply_requested=true` creates one correlated reply
obligation. An answer comes from the task started by the request. If the
recipient handles the request in another task, the sender receives a
`source_lost` event with `public_answer.kind = "no_answer"` and a reason. Ordinary
messages do not settle requested replies or create courtesy feedback loops.

A blocked task is status, not a card (Local 1015, the Landing 14 union). The projected task in
`RuntimeSession.agent_work` carries `unblock {steps, resume_command, cancel_command}` (never stored; set only
while the task is `blocked`, for a task the owner settles by command): what unblocks it, `agent resume <agent>` and
`agent resume cancel <agent>`. The agent's row shows blocked, the reason and these words. A helper's parent is told
once, with an urgent `child_blocked` inbox event
`{child_agent_id, child_alias, child_work_id, reason, unblock, resume_command, cancel_command, needs_answer: false}`;
a root agent has no one to tell. A task that the usage limit leaves blocked is told the same way when its turn ends, and
`unblock` says when it goes on by itself; under Ask me it says that the person decides, and both commands are absent. A resume the provider refuses again is not told again. The person (`chariox agent resume [cancel] <agent>`, `UpdateAgentConfig.usage_limit`)
and the agents above the blocked agent resume (`agent resume <agent>`) or cancel (`agent resume cancel <agent>`)
it: the same authority that answered the retired **Agent needs your action** decision (`work-blocked-…`), which is
no longer raised, and an older one is withdrawn. A card is raised only for what no command can give: the
agent's own question (below), a secret, a login, a payment or a consent each have their own kind of card.
A block the agent raises
itself with `chariox.events.blocked` is its question to the owner: the task gets
`owner_action: "question"` and the decision is titled **Question**, a `choice`
whose message is the agent's own words, with `custom_choice {id: "reply"}` and
one choice labelled **Dismiss** (id `cancel`, kept for older clients), never Resume. A reply
resumes the task and reaches the agent as "The owner answered your question". Dismiss only
hides the card from the Room: the task keeps waiting, the card stays actionable in the person's
Inbox, and every client reads the same projection. Only the separate **Stop <agent>'s task**
choice (id `stop`) cancels the task. The question blocks the task only while nothing else of it
runs: beside a running delegate, job, watched process or terminal watch, or once the asking turn
starts, follows or messages other work, the task works and the question is the non-blocking
question card of `request_popup` with `wait:false` (the tool result carries `blocked: false` or
`owner_question {interaction_id, registration_id}`; see `docs/AGENT_WAKES.md`). The correction and Resume
instruction name every unresolved obligation, its source label when available,
and the calls that settle it, using the actual registrations and receipt sequences.
Resume revalidates the blocked revision and
retained receipts; progress or reconnect alone cannot resume. Cancellation retains obligations until actual owned
resource settlement. MP-08/MP-10/MP-11: cancellation applies to the addressed
task; an older independent wait still receives its source completion or deadline
wake. Historical task ordering is not an agent stop disposition.
The agent's **Question** decision is the one kernel-operation decision that is not terminal-only: an external access holder, or an owner's agent driving the Room through reach, answers it with `RespondToInteraction`, and its outside event carries the question instead of a pointer. Every other kernel-operation decision stays terminal-only.
Legacy `/agent task` commands still address Meta tasks;
they are not selectors for regular `agent_work`. Process/timer watcher sources
belong to PR3 and leased delivery reconciliation to PR10; unsupported leased
paths fail visibly instead of fabricating acceptance.

## 3.3.6 Hybrid Goals (MP-08 / MP-09 / MP-10 / MP-11, A12)

With room agent tools enabled, `/goal [--interval N] <objective>` prompts of the owner's
terminal, or of an agent that acts for the owner, enter ordinary prompt admission on the
focused ordinary agent. The same two may pause, resume, edit and cancel a goal. A schedule, an
App or a message never starts one: only a prompt that its sender submitted itself does.
The interval defaults to 10 minutes and accepts 1–60. `/sudo /goal` uses the
existing fresh elevation interaction; goal and elevation duration remain
independent. Delegates inherit neither goal mode nor elevation.

`agent_work[].goal` has schema version 1 and binds its immutable goal/task ID
to owner, room, agent and original prompt. It persists the protected objective,
objective revision, elapsed active/wait time, interval/next due, continuation
sequence, evaluation intent/result, check count and verified final answer/evidence.
Obligations, progress, blocked interactions and delivery receipts stay in the
shared task ledger. No separate goal scheduler or relay/Cloud authority exists.

Each work-turn end admits one same-provider `completion_check` turn, bounded
by 60 seconds and an 8 KiB public assessment. Its bounded public context carries
obligation and registration coverage. It runs through the same provider actor
using a fresh tool-free official-provider conversation in a neutral directory;
ordinary conversation/resume state and permissions remain available for later
work. Native shell, file, network, configured MCP and runtime tools are disabled
before dispatch. Unsupported unstructured assessment paths block explicitly.
It cannot use sudo, recursively evaluate or count its assessment as progress. The home kernel
validates achieved/continue/waiting/blocked against current objective and ledger
bindings. Achieved requires no open, settling or failed obligations. Valid
continue retains sources and admits one durable continuation; valid waiting
requires coverage and a deadline no later than the goal interval. Malformed/timeout
checks block once with explicit owner recovery. A plain turn (no goal, obligation
or wait) only gets a task row and its task id in hidden context: it is never
checked, corrected, held to a wait or blocked, and a failed plain turn is
cancelled.

Owner controls use the existing `SubmitPrompt` frame:
`/goal pause|resume|cancel|interval|edit <goal-id> <task-revision> [value]`.
The TUI binds short commands to its displayed goal revision; web buttons send
the same command. Stale/foreign controls fail. Pause/edit suspend looping while
retaining obligations; edit fences prior evaluations. Resume revalidates retained
resources and admits one continuation without renewing sudo. Source events and
reconnect cannot resume a blocked goal. All clients read the same home goal row.

New `/goal` no longer invokes `planner-worker-reviewer`. Existing templates,
`/loop` and workflow history remain available. Legacy records without trustworthy
command provenance continue draining and require explicit owner adoption:
`/goal adopt <run-id> <owner-confirmed objective>` on the authoritative ordinary
entry agent, from the owner or an agent that acts for the owner. Adoption atomically fences the run ID, records its original
invocation reference, and tracks the existing run/nodes as covered obligations.
It never replays a template launch. Completed/cancelled runs stay terminal;
restart retains the migration receipt, source cursors and finite check-in.

The goal shape, compact task acknowledgements and `completion_check` origin were
introduced at local protocol 493 and are retained in the integrated 513/121
contract above, with matching snapshots and dependent Goal client gates.

## 3.4 Workflow Coordination Semantics

Multi-agent workflow coordination is a daemon-owned structured protocol concern.

Delivery priority inside v1:

- circular topology is the earlier implementation target
- hierarchical topology remains in scope for v1, but is expected to land later in v1 after lower-level runtime and protocol foundations are stable

Required rules:

- node-to-node communication MUST use structured handoff payloads
- workflow progression MUST be driven by node completion reports, not raw provider turns
- workflow routing, barrier/fan-in handling, and termination decisions MUST NOT depend on forwarding raw terminal transcript output between agents

## 4. Common Message Envelope

All structured messages should carry a minimum common envelope. Some fields are lane-specific or message-class-specific.

Common fields:

- `version` (protocol version, currently `v2` for the shared local daemon protocol)
- `lane` when applicable (`capability` | `control`)
- `type` (event/action identifier)
- `request_id` when request/response matching is needed
- `command_id` when the message represents a kernel command or a command-caused event
- `session_id`
- `agent_id` when agent-scoped
- `provider_run_id` when provider-scoped
- `workflow_run_id` when workflow-scoped
- `node_run_id` when node-scoped
- `target_node_id` or `target_node_run_id` when routing workflow handoffs
- `payload`
- `meta` (timestamps, source attachment id, causation id, correlation id, trace id)

Future unified node-transport fields should also allow:

- `connection_id`
- `attachment_id`
- `member_role`
- `event_id`
- `resume_from_event_id`

Relay peer protocol v15 carries the home kernel's private hidden prompt context in
`SubmitLeasedPrompt`. This preserves catalog manifest markers and other kernel-owned
context when a queued prompt is dispatched to a leased worker; older workers are
rejected by the existing relay peer version check.

Relay peer protocol v25 requires `SubmitLeasedPrompt.expected_profile`, containing
the home-selected provider, stable provider-account ID, optional model, and optional
effort. It carries no credentials. The worker reconciles this profile before replay
or admission, using its lease owner's existing account registry. An unavailable
account blocks admission rather than selecting a different account. Profile changes
and prompt admission are serialized per leased agent through provider launch and
prompt ownership assignment. Confirming an unchanged profile is safe during a
replayed active turn; changing it requires an idle agent. This makes the next prompt
use the profile committed at home even if an earlier worker update acknowledgement
was lost. Incompatible peer versions must be rebound before dispatch.

A worker refuses a `SubmitLeasedPrompt` before the receipt fence and provider launch
when the selected account cannot start work there (not authenticated, or no usable
credential) with the non-retryable relay error code `provider_account_unusable`. It
is an additive error code in the existing error field, so it carries no peer protocol
number. The home treats it as a known pre-admission rejection and settles the prompt
as failed with the worker's message instead of reconciling it as indeterminate. A home
that predates the code treats it as an unknown error and reconciles through the
worker's `Rejected` receipt.

A worker also refuses a `SubmitLeasedPrompt` that needs another provider run (another
profile, changed Project inputs, MCP set or tool catalog) while the last turn is still
finishing on the current one. The code is the retryable `leased_turn_still_running`,
additive in the same error field, without a peer protocol number. The worker stores no
receipt for it, so the prompt stays open, and the home sends the same prompt again for
up to 30 seconds until that turn has ended.

Version 25 also removes the separate `ForwardWorkflowProviderFailure` request and
its acknowledgement. Workers settle failed leased turns locally without waiting
for a home RPC. The existing runtime projection carries the terminal diagnostic
and correlated, replayable completion. The home settles only the matching active
turn and releases the failed workflow's workspace claim; queued work is preserved.
Since protocol 397 a leased turn is not rerun on a substitute.
Rejected profile acknowledgements preserve the queue. Delayed managed projections
cannot re-establish a cleared worker-run binding after a profile change.

## 4.1 Current Kernel Transport Baseline

For the current local baseline, the kernel exposes a request/response plus pushed-event surface over a daemon-owned WebSocket transport.

Transport scope (current definition):

- connects clients (CLI, relay, agent adapters)
- maintains live session state subscriptions
- emits output/notices/config updates to attachments
- enforces prompt flow control policies (queue advancement, idle/timeout completion, cancellation transitions)
- provides request/response dispatch for the local transport
- bridges the transport contract across local and remote transports

Current implementation notes:

- the TypeScript CLI now defaults to `ws://127.0.0.1:${CHARIOX_KERNEL_PORT:-43118}/kernel`
- the Rust daemon process hosts that WebSocket listener directly
- local credentials travel on the upgrade's `Authorization: Bearer <token>` header, not in any frame. A kernel started with `CHARIOX_KERNEL_LOCAL_AUTH_TOKEN(_FILE)` (managed and hosted workers) refuses upgrades without that token with HTTP 401. Any other kernel generates a fresh `chx_kat_`-prefixed token at each start and writes it to the owner-only file `<state dir>/kernel-local-auth/<port>.token`, where the state dir is `$CHARIOX_HOME/state`, `$XDG_STATE_HOME/chariox` or `$HOME/.local/state/chariox`. Local clients read that file on every connection to a loopback endpoint and present the token. Since protocol 412, upgrades without the token, or with a wrong one, receive HTTP 401 naming the token file and the Unix socket; refusals are logged (rate-limited, never the token itself)
- the Unix socket serves the same websocket protocol with OS peer identity and process-bound access grants; an ungranted peer can only request access
- the current wire shape now supports request/response plus pushed kernel events over one long-lived connection
- subscriptions carry optional `resume_from_event_id`
- the kernel emits monotonic in-process `event_id` values on pushed events
- heartbeat events are part of the current transport so the CLI can detect and recover stale connections
- reconnect/resubscribe is now part of the intended local CLI behavior
- current replay is bounded by the daemon's retained recent-event window; if a resume cursor falls outside that window, the M4.5 contract requires an explicit replay-gap response plus a fresh projection snapshot
- event ids should not be treated as daemon-restart durable until a persisted event log or equivalent projection checkpoint/tail-event store lands

### Waiting on long work, whichever way the agent waits — carried by local 1024 / relay peer 460

Row 868. An agent whose turn ended while long work runs shows as waiting, and clients say
`Waiting on: <what>`. The agent picks how to wait; the kernel tracks every way:

1. **Kernel-started:** `chariox.events.process` with `argv`, or a terminal plus
   `chariox.events.terminal`. `events.process` runs on Linux and macOS (process-group ownership
   from the containment layer; macOS cannot reach a member that left the group). By default
   `events.process` launches `argv` confined inside Bubblewrap/Seatbelt (`confinement: "confined"`).
   When the starting run has CLI access, a watched command can run `chariox` by name
   with the same access as the agent's shell. A disposable home receives no such access.
   An owner-acting Chariox Full-access unrestricted build run on a local host kernel (not a leased
   worker, guest, non-owner, or managed-isolation kernel) may pass `confinement: "unconfined"` for
   namespace-using commands, disposable test kernels, and browser drills; there is no silent
   fallback, and the tool response, `process_output_matched`, and `process_exited` events report
   the `confinement` mode that ran. Unconfined runs are always time-bounded (`timeout_ms`, default
   15 minutes, max 30 minutes; local host only, refused on leased workers; preserved across
   hot-reload handover; exceeding `deadline_ms` terminates the process session and reports
   `timed_out: true`). Passing `disposable_home: true`
   with `confinement: "unconfined"` provisions a private `0700` `CHARIOX_HOME`/`TMPDIR`/`XDG_*`
   tree (and forwards `DISPLAY`/`WAYLAND_DISPLAY`/`XAUTHORITY` on Linux) and removes it once the
   process session physically settles on exit, timeout, cancel, or shutdown. Optional `origin` plus
   `env` (`VAR -> credential_id` or unique description) and/or `stdin` (`credential_id` or unique
   description) inject bound Vault command credentials into the watched `argv` launch (refused
   with `pid`), record Vault Activity, mask every occurrence of the injected values as
   `[vault:<credential_id>]` before `match_text` or output retention, keep secret values out of
   durable wake rows, history, logs and hot-reload handover (withholding post-reload output while
   keeping exit supervision), and ask the owner to unlock when the Vault is locked.
2. **Hand over a PID:** `chariox.events.process` with `pid` and `label` (no `argv`). The PID must
   be a running process of the agent's own run: on Linux it carries the run's
   `CHARIOX_PROVIDER_RUN_ID` and the kernel's owner marker, on macOS it is below the provider; it
   started after the provider did; and it is not the provider or the provider's own server. The
   wake is an `adopted_process` wake with `detail.adoption: "handed_over"`.
3. **Declare only:** `chariox.events.timer` with `declare: true`: `label` says what, `delay_ms`
   when the agent expects it. It shows as wait kind `declared` (`detail`, `due_at_ms`), ends
   unseen when the agent's next turn starts (whoever starts it), holds no message, and wakes the
   agent once if overdue.
4. **Automatic net:** at turn end, a process of the run that is still alive becomes an
   `adopted_process` wake: one left detached (`left_running`), or one still below the provider's
   shell tool (`below_provider`). The provider's own long-lived processes are excluded per
   provider: Claude's commands run in a shell that sources its shell snapshot; Codex and OpenCode
   start each command in a session of its own, while their servers (MCP and language servers,
   `codex-code-mode-host`, the provider program) do not. Claude reports its own background tasks:
   such a wake (`provider_wakes: true`) waits 20 s after the command ends and is settled unseen when
   Claude starts the agent's turn itself, so one end is one turn.

An adopted command's end (`background_command_ended`) carries `exit_code` when the kernel read it
from the zombie before its parent reaped it, else `null` with a note, `success: false` and
`end: "unknown"`: the agent reads "ended, result unknown" and looks at the output. The person's cancel
(`CancelAgentWake`, `CancelAgentWait`) ends the wait and stops what runs: a watched process as
before, an adopted command and everything below it (TERM, KILL after 3 s, each by PID and start
time), a terminal's command with Ctrl-C. The agent gets a notice at its next turn (for a declared
wait: to stop the work it started for it) and is not woken. The wire change is the
`AgentWaitKind` value `declared` (snapshot `agent-declared-wait-1024.json`). A Stop
carries the list the person approved (`CancelActivePrompt.expected_stop_ends`, the agent's
`stop_ends`); when the agent's list holds other items (order aside), or a turn started although the Stop expected none
(no `expected_prompt_id`), nothing is cancelled and the answer is `StopScopeChanged {session_id,
agent_id, stop_ends, active_prompt_id?}` for the person to confirm again (snapshot
`stop-scope-1024.json`). Without the field, Stop is unchanged. Every agent's runtime
note carries one line on waiting for long work. Focused checks: `cargo test -p chariox-kernel --lib
row868` and `node --test packages/kernel-client/dist/wait-reason.test.js`.

### Same-machine browser carrier (local protocol 520, MP-08/MP-11)

MP-08 / MP-11: at protocol 520, relay-addressed detached/native TUI launches
and Room list kernel switches automatically use the shared authenticated
terminal direct lease described below when fresh same-machine discovery exists.
Older and alias-only targets retain their authenticated relay transport. Terminal clients
keep their bound relay identity fresh only through the hosted terminal renewal
above. Renewal re-authenticates relay sockets only; a direct carrier is never
sent `client_connect` and stays authorized by its lease, which is renewed over
the relay with the current identity. The local lease remains capped at
30 seconds; direct sockets cannot renew themselves.
Local presence and a matching `RelayStatus.daemon_id` do not authenticate a
loopback TCP listener or authorize disclosure of a local bearer credential.

The kernel's CLI listener keeps refusing every request that carries an
`Origin` header. A paired web terminal whose kernel runs on the same machine
can instead use a dedicated loopback carrier that has no authority of its own:

1. Over its existing encrypted relay lane, the browser sends the client request
   plaintext `{"local_browser_connect":{}}`, encrypted with the browser key whose
   SHA-256 thumbprint the relay-verified client identity carries. The kernel
   requires a live `client` identity with a user, the kernel's own Cloud realm and
   that sender key. Only the relay carrier mints grants. The response is
   `{"LocalBrowserConnectIssued":{"endpoint","grant","kernel_id",
   "endpoint_epoch","expires_at_ms"}}`; the grant is a random single-use value
   that expires after 30 seconds or with the identity, whichever is first.
2. The kernel lazily binds literal `127.0.0.1` only (an ephemeral port by
   default so several kernels can share a machine; `CHARIOX_KERNEL_BROWSER_PORT`
   pins one; `off` disables). The grant carries the bound endpoint. The upgrade to
   `ws://127.0.0.1:<port>/v1/browser` must come from a loopback peer, carry exactly
   that `Host`, no query and no proxy headers, and exactly one `Origin` equal to
   the origin of the paired Cloud `api_url` (HTTPS, or HTTP on loopback for local
   development). Anything else receives HTTP 403. At most eight connections
   may be unauthenticated at once; a new one evicts the oldest, so idle local
   connections cannot hold the endpoint.
3. The kernel sends `{"kind":"local_challenge","kernel_id","endpoint_epoch",
   "challenge"}`. Within five seconds and a 16 KiB frame the browser answers
   `{"kind":"local_connect","proof":<encrypted payload>}`: `{"grant","challenge",
   "origin","kernel_id","endpoint_epoch"}` encrypted from the identity-bound
   browser key to the pinned kernel key. The kernel redeems the grant (removed
   before checking), and requires the same key thumbprint, challenge, origin, kernel
   and epoch. It replies `{"kind":"local_connected","daemon_public_key","proof"}`
   where `proof` is `{"grant","challenge"}` encrypted from the kernel key to the
   browser key. The browser accepts the socket only if that proof decrypts under
   the pinned kernel key; an impostor listener cannot read the grant. Failures send
   `{"kind":"close","reason"}`.
4. After admission the socket carries the relay client frames unchanged:
   `client_request`, `client_subscribe` and `client_unsubscribe` in;
   `client_response`, `client_event` and `close` out. Requests and subscriptions run
   through the relay dispatch, command-result cache and relay event log with the
   admitting relay identity, so command ids, replay cursors and authorization are
   identical on both carriers.
5. MP-08/MP-11: admission starts a lease ending at the grant's expiry, at
   most 30 seconds. Every 10 seconds per kernel the web client obtains one
   30-second relay token from Cloud's lightweight
   `POST /browser/relay-kernel/local-lease` (it also mints grants with it) and,
   over one encrypted relay connection, requests `local_browser_renew` for each
   grant of that kernel redeemed with the same browser key, with a strictly
   increasing one-use `sequence` starting at 1. The kernel renews a grant only
   for the browser key, user and realm that redeemed it, so a batch never mixes
   grants of different keys; the Cloud web client uses one browser key per tab,
   so one token and connection serve all of that tab's lanes and clients.
   Every attempt, including each relay failover, spends its sequence; the
   kernel accepts any sequence at or above the next expected one and returns
   `LocalBrowserLeaseRenewed` with `expires_at_ms` and `next_sequence` (the
   accepted sequence plus one), so a retry after a lost response recovers
   while every used sequence stays refused.
   Only a live relay-verified client with the original browser key, user and
   realm can renew. The kernel refuses long-lived renewal identities, expired
   leases, unredeemed/retired grants, replays and direct-carrier renewals.
   Successful renewals remain quiet; refusals emit a warning at most once per
   10 seconds per kernel process, with the reason and no grant or caller keys.
   On an otherwise valid active lease, a live identity whose expiry is more
   than 40 seconds ahead of the kernel clock returns
   `local_browser_lease_clock_skew` with a system-clock synchronization hint,
   without consuming the sequence. A kernel clock ahead of Cloud can instead
   cause ordinary identity-expiry or lease-expiry refusals; this diagnostic
   covers the future-expiry ceiling only.
   Cloud stamps identity expiry on its clock and the kernel reads it on the
   user's clock with a 10-second skew allowance: an identity counts as short
   when it expires at most 40 seconds ahead of the kernel clock, so a machine
   clock up to 10 seconds behind Cloud keeps direct mode. The lease ends at the
   earlier of 30 seconds on the kernel clock and the identity's expiry, so it
   never exceeds the identity's expiry; a kernel clock ahead of Cloud shortens
   each lease by the same amount, and direct mode tolerates up to about 15
   seconds of it (about 10 seconds when one renewal is also lost). The session
   takes that freshly verified identity's expiry and keeps the subject it was
   admitted with (Cloud mints every lease token with a new subject; kernel
   browser displays and mirrors belong to the caller that opened them), allowing
   continuous renewal across identity expiry.
   Thus even a cached authorization issued before Cloud revocation cannot
   extend the session beyond its expiry. The browser
   retries one failed renewal after one second, well inside the lease; a
   second consecutive failure or a kernel-key or sequence mismatch retires the
   local transport epoch before reconnecting through the relay. Socket
   backpressure does not delay the kernel lease deadline.
6. The session closes with `relay token expired` at the latest identity's
   expiry, `local browser lease expired` at the lease deadline, and
   `local browser authority revoked` within 250 ms when the kernel's Cloud
   pairing, realm, account, user, Cloud origin or relay key changes (for example
   `LogoutCloudRelay`). The kernel owns expiry even if the browser stops timers.

MP-08 / MP-11: the paired Cloud browser tries the authenticated loopback
carrier automatically from protocol 520 for its own kernels. Shared-session
viewers retain the relay. There is no application consent step; Chromium may
present its own Local Network Access prompt. A pending browser permission
request is not a connection failure. Once connected, the kernel-key challenge
and bound-client grant are required before any runtime request is sent.
Reload restores the automatic preference. After an ordinary carrier loss,
clients keep working over the relay and retry local admission after a bounded
cooldown. A kernel-key mismatch blocks local attempts until an explicit retry.
V1 uses literal `ws://127.0.0.1`; a publicly trusted TLS endpoint is a separate
future contract.

The web Local/Relay indicator is projected only for a target that has completed
a local kernel-key proof, including a remembered proof on reload. Cloud
ownership, an issued loopback URL, and an immediate browser error do not prove
same-machine placement. When a previously proven local kernel is online but
its socket is immediately refused before reaching the listener, the indicator
can carry one profile-wide notice suggesting Chrome or Firefox. Browser family
controls wording only. First-visit Safari locality requires a trusted
browser-machine association; this protocol does not currently provide one.

MP-08 / MP-11: from protocol 520, relay-addressed detached and native provider
TUIs automatically attempt direct admission for fresh, id-addressed local
targets through the short, key-bound terminal grant and renewal contract above.
Older kernels, alias-only targets, and targets without fresh same-machine
discovery retain the authenticated relay carrier. A long-lived terminal relay
token cannot mint or renew a browser lease. Local presence and a matching
`RelayStatus.daemon_id` over TCP must never substitute for kernel identity proof.
The TUI Local/Relay projection uses fresh same-machine discovery metadata for
display only; it does not authorize a transport change. There is no indicator
or offer for a target absent from that machine's kernel discovery.

Current pushed event contract:

- all pushed events use the `KernelOutgoingFrame::Event` envelope with monotonic `event_id` plus an `event` payload tagged by its `event` string
- `terminal_output` carries terminal records and should be used for terminal append/update rendering without forcing `session.state.get`

MP-08 / MP-09 / MP-10 / MP-11, local protocol 1006: the encrypted
plaintext of a relayed `terminal_output` event starts with `CXT1`, a big-endian
u32 JSON header length, the JSON event header, and the terminal bytes. Each
record's `bytes` field in the header is `[offset, length]` into that payload.
Ranges are contiguous, in record order, and cover the payload exactly; empty
records have a zero-length range. The header is at most 1 MiB. Live events and
replayed events use the same encoding. Polled `TerminalOutput` replies use the
same CXT1 framing, with the ordinary `{"TerminalOutput":{"records":…}}` header;
they are not nested in CXF1 framing. Other ordinary events and replies remain JSON.
Clients restore the existing byte-array record shape before delivery, and an
origin gateway restores it before forwarding an event to its local caller.
The relay continues carrying opaque encrypted frames; its peer protocol stays
444. Local socket events and persisted history retain their existing shapes.
See [the terminal transport drill](drills/MP08_TRANSPORT_TERMINAL_BYTES.md).
- Local daemon protocol v370 keeps recipient-scoped bounded output drains scheduled while records remain, even after the producer stops. Local and relay subscriptions preserve byte order and heartbeat scheduling; an empty drain does not schedule more work. Event shapes, relay peer protocol, and client minimum versions are unchanged (MP-08 / MP-10).
- `runtime_notices` carries runtime notices for the subscribed attachment/session
- `assistant_message_completed` carries `session_id`, `provider_run_id`, optional `agent_id`, `message_id`, and `completed_at_ms`
- `session_snapshot` is the full subscribed-session projection and remains the fallback after attach, replay gaps, explicit recovery, and structural changes
- `agent_activity_changed` carries `session_id` and the complete agent activity map for activity-only projection updates
- `agent_tree_changed` carries `session_id`, the `root` agent whose sub-agent tree changed and the same `rev` the external-agent `agent_tree` event carries; it is sent beside `agent_activity_changed`, once per changed tree, only to members whose `ListDescendants` shows the agents of that tree (the root's owner, or a member who can view agent traces), and a client reads `ListDescendants` again
- `provider_run_changed` carries `session_id` and the current provider run, or `null` when no provider run is active
- `session_metadata_changed` carries `session_id` and a `metadata` patch with alias, last-used timestamps, hidden state, focused agent, and workspace live-sync mode
- `runtime_interactions_changed` carries `session_id` and the current active runtime interactions for permission/choice prompts
  - protocol 293 gives each interaction exactly one subject: existing `agent_id`
    or `kernel_operation_id`. Kernel decisions work in sessions with zero agents;
    they neither focus an agent nor create another prompt area.
  - both subjects use the existing `RespondToInteraction` request and terminal
    projection. Only the authenticated terminal user who owns a kernel operation
    may answer its decision. Provider, agent-tool and remote-kernel paths cannot
    approve it; the subject is assigned by the kernel, not accepted from an App.
    The one exception is a rental decision (`chariox.machines.acquire`, a job's
    VM): it is an ordinary pending decision that the person or an agent acting for
    them answers, the holder above the requester with `agent answer <interaction>
    approve|deny`, or an agent of the same owner in another Room with `agent answer
    <interaction> approve|deny --room <room>`. The requester and its own
    sub-agents are refused by the answering agent's identity, so an agent never
    approves its own rental. After an OK the requesting agent runs the rental
    itself.
  - kernel decisions have explicit choices, no custom reply and no automatic
    choice. Timeout, abandoned operation and shutdown cancel the pending decision.
    The same monotonic deadline applies when resolving after a queued session lock.
    Decisions are single-use; the kernel sets no cap on how many are pending, and a
    second decision for the same subject is refused as already pending.
    Terminal presentation remains outside App content and App-controlled input.
- `room_list_changed` carries only `inventory_version` and requires clients to refetch the full Room list snapshot when fields outside the row patch change, including provider accounts, Git credentials, external provider sessions, relay inventory, remote kernels, and terminals
- `room_list_rows_changed` carries `inventory_version`, `schema_version`, `generated_at_ms`, optional `launch_target`, changed session rows, and `removed_session_ids`; clients should apply it as a row patch instead of refetching the full Room list snapshot
- `provider_catalog_changed` carries `generated_at_ms` and the current provider catalog
- `slices_changed` carries `generated_at_ms` and the current slice list
- `workflow_run_updated` carries `session_id` and the updated workflow run for workflow-run-only updates
- `heartbeat`, `transport_resumed`, `replay_gap`, `session_unavailable`, and `transport_closed` are transport/recovery signals; heartbeat and successful resume should not force full session, Room list, or prompt-history reads, while replay gaps require clients to discard optimistic deltas and request a fresh projection

Managed remote-kernel control uses local daemon protocol version 280. The kernel
client surface includes:

- Room list inventory fields for provider accounts and safe Git credential
  summaries
- managed-environment create, list, detail, lifecycle, keep-running, and transfer
  preparation requests
- direct managed-context transfer start and status requests plus an explicit
  launch-target request
- multi-Workspace Project updates and exact slice repository selections

MP-05 / MP-08 / MP-11 owner-managed admission (local 480, relay peer 88)
adds `ownerManaged` to the same `StartManagedContextTransfer` request. Exactly one
of `ticket` and `ownerManaged` is allowed; owner-managed requests require
`interactive: true`. The client supplies only destination identity pins and
inventory selections. The source kernel derives source identity, context ID and
canonical plan digest, validates Project/Workspace/worktree ownership and obtains
a Cloud ticket. A disconnected source refuses the request. The selected destination
must be an enrolled ordinary kernel owned by the same account/user in the same realm.

Managed-context transfers (Project/slice development context, kernel Extension snapshot and the
package that carries them) have no fixed total file, Extension, repository or byte ceiling. The
sender writes the archive and package to disk and the receiver admits the declared size against the
free space of the volume that holds it (the transfer store for the received archive, the
destination staging volume again after staging and cloning for the checkout) and the in-memory kernel
snapshot against half of available memory (Linux `MemAvailable` capped by the memory cgroup
headroom, macOS reclaimable pages; a machine that cannot report memory gets a fixed 512 MiB)
before it accepts, refusing with a message that names the volume and how to recover. The
manifest's per-component sizes and digests, and the per-artifact digests inside the archive, are the
receipt the receiver verifies; per-file, per-package and parser bounds are unchanged. No wire shape
changes.

MP-08 / MP-11 owner destination bindings are
`{kind:"owner_managed_machine", machineId, kernelId}`. Plans, import arms,
persisted operations, authoritative receipts and launch targets retain this binding.
`environmentId` / `target_environment_id` is absent only for this branch; mixed
or missing bindings are rejected. The source issues owner tickets with
`POST /v1/owner-managed-context-tickets` (peer directory at
`GET /v1/owner-managed-context-tickets/peers`). Consumption, export and import checks
share `POST /v1/managed-kernels/context/ticket`, discriminated by the
`ownerManaged`, `ownerManagedExport` or `ownerManagedImport` body; they never use the
managed-environment authority.
The target independently validates a Cloud ticket against the encrypted source
identity and its own enrollment; every arm/begin/chunk/finalize/status operation
retains the existing capability, identity/key, realm/user, digest, TTL and size checks.
Chunks remain encrypted kernel-to-kernel relay packets.

MP-08 / MP-11 `source_kernel_without_credentials` is part of the canonical plan
and package binding. Provider accounts and Git credentials are kernel-forced `none`.
Its source exporter does not read the credential registry or Vault values. Native source
confirmation gates packaging and transfer for every owner copy. A selected Project
uses its native Project review; kernel-only copies use an idle source-owner session
with an owner-bound, human-only kernel-operation RuntimeInteraction naming the destination
Machine. Meta delegation, ordinary agents, Host clients and sudo agent turns cannot
answer this review; the owner terminal can continue or cancel. Without such a session
the copy is refused with retry guidance. Cancellation or expiry stops export. Environment
values are omitted and Vault value access is denied for Project review. Kernel payload
checks reject credential dependencies, Vault snapshots and credential-bearing extension
files; Project checks reject sealed Project environment values.
Project files and Git history with recognized secrets, or that the guard cannot
classify, travel only as Vault-routed artifacts. A file copies as ordinary data only
when it is strict UTF-8 text (optional BOM, no NUL or binary control) passing the text
policy for its path, or an allow-listed asset whose extension and signature agree
(common images, fonts, PDF, zip/gzip, wasm, audio/video) and whose printable runs carry
no recognized secret. Declared UTF-16/32 text, malformed text, `.json`/`.jsonc` files
that do not parse (comments and trailing commas are allowed) and other binary files are
Vault-routed. The review lists their paths and kinds, never contents. The source records
each artifact in the owner's encrypted Chariox Vault, verifies the read-back and seals it
to the target, bound to context, source, target, Project and object path. The target
authenticates that binding, records the artifact in its own encrypted Vault, verifies the
read-back and only then materializes it in the isolated workspace. Such a copy requires an
unlocked encrypted Chariox Vault on both kernels. Admission keeps the 16 MiB per-file,
1 GiB scan and 120 second limits. A write that would exceed the Vault size limit fails
before the owner's Vault is replaced. Every plaintext artifact is still checked for
credentials. Only context transfers run this Vault/history review; ordinary Project
environment adjustments do not. Target import uses an
isolated target-owned workspace and the existing additive extension publication
journal/collision checks. It does not replace runtime configuration or credentials.

MP-08 / MP-11 progress and completion use the existing start/status responses.
Completed owner-managed launch resolution uses the durable context ID/digest receipt
and owner/realm/key binding; its response has `destination` and omits `environmentId`.
Each owner copy publishes a fresh workspace and registers it as target Project
`copy-<contextId>`, so copying an updated Project again adds a Project beside the earlier copy.
It never reports completion to the managed-environment endpoint. Clients must check
`owner_managed_context_transfer_v1` on both kernels and local >=480 / relay peer >=88.
Cloud presence publishes `owner_managed_context_transfer_protocol_version: 1` plus
the peer protocol version; the older managed-context source marker alone is insufficient.
Web activation still requires end-to-end acceptance, including target first-login readiness.

Every kernel that implements the direct source side of this contract advertises
`managed_context_source_protocol_version: 1` in its Cloud relay-presence
metadata. Cloud lists a kernel under `Kernel context from` only while that
marker, the kernel relay public key, an active owner-bound machine identity, and
a fresh authenticated heartbeat are all present. The capability marker is
independent of the local daemon protocol version so Cloud never infers transfer
support from an unrelated client protocol bump.

These messages coordinate a launch but do not move runtime authority into Cloud or
the client. A source-backed launch is bound to one source target, one target
kernel, one context id, and one plan digest. Package chunks travel through the
encrypted relay peer lane directly between those kernels. The target durably
commits each offset before acknowledgement and returns an idempotent consumed
receipt after completion. Retryable disconnects resume from the committed target
offset. Clients must surface failure and must not substitute Empty context.

Kernel-context schema v2 makes a stdio MCP portable only when its executable,
working directory, and referenced runtime files are contained by the dedicated
package directory `<user-mcp-root>/<mcp-name>/`. Export snapshots that directory,
hashes every file, preserves executable bits, and normalizes command paths before
transfer. Host-path arguments, ambient or literal credential environment values,
and paths outside the package are rejected. Import verifies the package before
materializing it below the target user's MCP root and rewriting command paths.
HTTP MCP definitions carry configuration only and never a local runtime package.

An imported managed Project reports target-owned Workspace and worktree paths.
The target kernel persists and publishes that Project before it returns the launch
target, so a retry or restart cannot expose a launch target that session creation
cannot resolve.

Minimum request set:

- `session.create`
- `session.list`
- `session.resolve`
- `session.attach`
- `session.detach`
- `session.delete`
- `agent.spawn`
- `agent.destroy`
- `agent.focus`
- `agent.cycle`
- `agent.list`
- `provider_run.launch`
- `session.state.get`
- `session.notice.poll`
- `prompt.submit`
- `prompt.complete`
- `prompt.cancel`
- `session.config.update`
- `terminal.output.poll`
- `terminal.resize`
- `session.end`

Minimum response/result shapes:

- session creation returns structured session metadata
- session resolution returns structured session metadata
- attach/detach returns structured attachment metadata
- agent lifecycle/focus operations return structured agent metadata plus updated focused-agent state where relevant
- provider launch returns structured provider-run metadata
- session state reads return canonical queue and config state
- notice polling returns structured daemon notices scoped to the requesting attachment within the session
- prompt submission returns structured prompt status (`started` or `queued`) plus canonical session state
- prompt completion returns structured completion details and the next started prompt when relevant
- prompt cancellation returns the updated prompt state; for provider-backed turns the daemon advances queued work only after the provider confirms the stop
- config update returns canonical session config state, version, and updated session state
- terminal output polling returns structured terminal-output fan-out records, including distinct provider text, reasoning, tool, error, status, and transient `provider_terminal` output kinds
- `provider_terminal` carries fullscreen native-renderer bytes only; clients must not treat it as semantic transcript, turn activity, history, or completion evidence
- end-session returns structured final session metadata

Current session-management semantics:

- user-facing clients should prefer `session.delete` over an implicit "end on exit" model
- `session.resolve` and `session.delete` accept a `session_ref` that may be:
  - full session id
  - unique session-id prefix
  - alias
  - unique alias prefix
- `session.create` accepts an optional alias
- deleting the currently attached session invalidates the attachment and the client should transition to an unattached "no session" state instead of forcing process exit
- `session.delete` is a real delete operation: after runtime teardown the session is removed from the daemon registry and can no longer be listed, resolved, or reattached
- teardown removes the session's kernel agents. Provider-owned conversations remain saved in the provider profile and return to the external provider session inventory for import into a new session; Room lists should label these as saved provider conversations, not unattached live agents
- if a session reference is ambiguous, the daemon rejects it with a structured ambiguity error

Current agent-management semantics:

- the local daemon API now includes top-level session-agent management operations (`spawn`, `destroy`, `focus`, `cycle`, `list`)
- focused-agent state is part of canonical session state and is intended to determine which top-level agent receives direct user interaction
- direct prompt submission now targets the focused top-level agent in the local runtime
- provider runs are now tracked per top-level agent and the daemon can park/resume them as focus changes or the session returns to idle
- session history and terminal-derived structured output records are now agent-scoped for the local multi-agent path
- pane-capable clients can now render per-agent transcript surfaces from daemon-owned state, although the current TypeScript CLI split-pane surface is still an initial slice rather than the final generalized layout

Local cancellation policy:

- any currently attached client in a session may request cancellation of that session's active prompt
- cancellation is session-scoped rather than attachment-owned because the active provider turn is shared session state
- user cancellation settles the active turn while retaining the agent's provider conversation and resume identity for the next prompt

This local API MUST remain daemon-owned, local-first, and compatible with later workflow-mode runtime surfaces.

Architectural note:

- the WebSocket request/event transport is the primary CLI path
- the request/response IPC surface remains a bootstrap, harness, and compatibility transport
- both transports should normalize mutating requests into `KernelCommand` values during the M4.5 refactor
- future kernel-client and kernel-agent communication should converge on one long-lived event-capable connection model

Current local runtime note:

- the primary local CLI implementation is now a TypeScript OpenTUI client
- `chariox-cli` currently launches that TypeScript client through a small Rust compatibility wrapper
- the Unix-socket local transport remains useful for daemon smoke coverage and compatibility shims, but it is no longer the primary local user path

Current slice-management surface:

- `slice.list`, `slice.create`, `slice.get`, `slice.start`, `slice.stop`, `slice.delete`, `slice.display_endpoint.get`, `slice.logs.get`, `slice.state.save`, `slice.state.status`, `slice.state.reset`, `slice.backup.create`, and `slice.backup.restore` are daemon-owned local requests.
- Local Docker slice records persist their assigned host port set in `local_docker_ports`; clients may display these diagnostics, but launch, relay, display, and log behavior must use the kernel-owned values rather than reconstructing ports from the slice id.
- Protocol v280 adds `slice.create.display_backend`, accepting `novnc` or `selkies`. Unknown values fail decoding. Headed slices persist the selection in `display_endpoint.kind`; provisioning and later desktop lifecycle commands derive the backend from that record, not a client's process environment. Headless slices have no display endpoint. Protocol v322 makes omitted headed backends select Selkies for new slices; `novnc` remains an explicit rollback selection and durable slices continue to use their recorded endpoint kind. Clients that create headed slices using the product default require v322.
- A Selkies endpoint advertises `view`, `websocket`, `h264`, and `software_encoding`. It does not grant keyboard, pointer, clipboard, or resize authority. Those remain kernel-owned Environment operations. Its local URL identifies the private slice process, not a publicly usable viewer link. Selkies never uses the legacy raw HTTP display tunnel. Clients that select or interpret this backend require v280; clients that do not use it keep their existing minimum version.
- Protocol v281 defines encrypted display fragments with `protocol: "chariox-display-v1"`, a connection-specific `stream_id`, sender direction (`kernel` or `viewer`), a zero-based per-direction `sequence`, message `kind` (`text` or `binary`), `final_fragment`, and `data_base64`. The entire fragment is encrypted with the existing relay payload encryption to the admitted peer key. Each fragment carries at most 64 KiB of raw data, and a reassembled message is at most 4 MiB. Wrong peer, stream, direction, version, replay, out-of-order, malformed, and oversized packets permanently close that channel. Reconnect requires a fresh stream identity. This fragment layer grants neither admission nor input authority and has no history persistence. Protocol v293 supplies its runtime admission path; plaintext Selkies bytes must never enter the legacy tunnel. Clients using these encrypted fragments require v281.
- Protocol v293 and relay peer protocol v30 add kernel-owned Room viewer admission. A Selkies `slice.display_endpoint.get` request must carry `session_id`, `attachment_id`, and `viewer_public_key`; their optional wire representation preserves the legacy one-argument noVNC request. The home kernel accepts a local client or a remote client whose authenticated relay-key thumbprint matches `viewer_public_key`. It rejects service, metaagent, and kernel callers, and verifies attachment membership, attachment owner, persisted Room-to-slice placement, running slice state, and the Selkies backend before contacting the bound worker. The worker independently verifies the authenticated home kernel key plus exact Room and slice provisioner binding before registering a display target. A successful response adds `stream_protocol`, `stream_id`, and `peer_public_key` to the endpoint.
- Protocol v294 and relay peer protocol v31 add the first human Computer Action, `pointer_click`. The local request derives the human Actor from the authenticated caller, requires that Actor's explicit desktop takeover, validates the current runtime generation and canonical viewport revision, checks coordinates and click count, and admits the mutation through the Room Action ledger. The Action snapshot and history retain typed redacted arguments containing the pointer coordinates, button, click count, and viewport revision. That same argument record and the authenticated Actor define the opaque idempotency key's operation identity. An exact retry returns the original Action state after viewport change or input release and never repeats physical input; a different Actor or payload conflicts. The home sends an accepted Action to the Room's bound worker over the existing authenticated controller route. The worker revalidates the authority envelope and coordinate bounds, then executes the pointer command against the headed desktop without forcing browser focus. Physical Computer input has no transport replay command. If delivery succeeds but its response is lost, the Action fails without automatically clicking again.
- Each admitted target is an expiring 60-second, key-bound, single-use opening grant. Claiming it creates a separate short active-view lease that only the worker kernel renews while the admitted WebSocket remains attached. Viewer close, relay loss, stream failure, or kernel shutdown drops that lease and reaps the private adapter; reconnect obtains a fresh endpoint and stream identity. Remote display URLs require `wss://`; only an explicitly loopback relay may use `ws://` for local drills. Each encrypted direction has at most 16 queued fragments. Ingress saturation closes the channel instead of silently dropping a sequence number; downstream input waits at most two seconds under backpressure, and cleanup is bounded. The relay may route the outer tunnel and encrypted packet envelopes but cannot decode video or viewer controls. The display channel accepts only read-only video controls; keyboard, pointer, clipboard, settings, resize, and Environment authority remain on normal kernel operations. Released Web decoding and TUI viewer-launch UX remain separate client work and are not implied by this transport checkpoint.
- MP-01 / MP-08 / MP-10 / MP-11: ordinary local Docker slices enable `slices.linux.allow_provider_sandbox_compatibility` by default so official providers can create their inner namespaces; users may explicitly set it to `false` and recreate the slice to retain Docker's default container security profiles. `slices.linux.allow_unconfined_seccomp = true` disables only Docker's seccomp profile. `slices.linux.allow_provider_sandbox_compatibility = true` separately disables seccomp, unmasks Docker's system paths, and selects the host-installed AppArmor profile named by `CHARIOX_SLICE_APPARMOR_PROFILE`. The configuration schema describes the complete default grant. Hosts that restrict unprivileged user namespaces must load the shipped `chariox-slice-provider.apparmor` policy and select `chariox-slice-provider`; Docker's built-in `unconfined` profile does not override that Ubuntu restriction. Before starting the worker runtime, provider compatibility mode runs a real Bubblewrap namespace probe and fails if the selected Docker security boundary cannot create it. Broker-backed managed hosts may force compatibility mode inside their dedicated rootless Docker daemon for those Docker slices. Explicit local DEV enrollment enables compatibility in its rootful, unmapped Docker engine only when its root-owned enrollment records `providerSandboxCompatibility: true` after installer acknowledgement. Older enrollments without that field retain default security profiles. The complete grant adds SYS_ADMIN, NET_ADMIN and SYS_PTRACE, disables seccomp, unmasks system paths and uses the selected AppArmor profile (default unconfined); container uid 0 maps to host uid 0, including the setuid Bubblewrap helper. Fresh and omitted local settings use compatibility mode; an explicit `false` remains an opt-out. Managed hosts retain their dedicated rootless Docker boundary. This slice-only inner boundary does not apply to a provider launched directly by a Path-1 disposable worker VM, which uses the ordinary kernel provider path with no Bubblewrap requirement. The managed broker joins only the rootless daemon's user and mount namespaces, pins each validated publication directory by device and inode, and publishes it as a stable broker-owned bind mount. Docker never receives the original publication path or a `/proc` magic link. Durable handle records let the broker reuse mounts after its own restart and recreate them after a daemon restart; slice destruction removes the records and mountpoints.
- Slice lifecycle status is `stopped`, `starting`, `stopping`, `running`, or `unhealthy`. Start must only report `running` after the worker kernel has been discovered; otherwise the slice remains `unhealthy` and diagnostics are available through `slice.logs.get`.
- Slice records also carry display-only operation diagnostics: `last_operation`, `last_operation_status`, `last_error`, and `last_operation_at_ms`. The kernel updates these on lifecycle operations and restart reconciliation; clients may render them in status/doctor views, but must continue to treat `status` as the lifecycle state and audit/log records as the detailed diagnostic source.
- Daemon health `slice_lifecycle.issues` identifies each unhealthy slice or failed slice operation by slice id/name, status, last operation/status/error, sessions, agents, and worktree so clients can point users directly to the affected slice before they open logs/audit or restart/delete it. `slice_lifecycle.provider_auth_issues` separately identifies attached-agent slices with no provider account summaries or with `unknown`/`not_configured` provider auth, including provider, alias/identity, sessions, agents, and worktree. Clients should surface this from kernel health and point users to `/slice doctor`, `/slice audit`, and slice auth login/import before they send more provider prompts.
- Local daemon protocol v371 adds optional `runtime_process_identity` to `RelayStatus` for MP-10. Linux kernels report their own PID, Linux boot ID and process start ticks from native metadata, without argv, environment or account data. Legacy and non-Linux kernels omit it. The collector uses the normal kernel public API or authenticated TLS relay route, independently checks the live process executable against the signed release and requires that kernel to be a provider-child ancestor. Relay peer protocol remains v64.
- Local daemon protocol v370 projects nullable `runtimeStartedAt` from the Cloud managed-environment summary through the kernel to clients. Shutdown observation requires v370 so the three-hour minimum is measured from the authoritative runtime start; older/pre-bootstrap summaries may omit it and decode as null. Ordinary runtime behavior and other client minimums are unchanged.
- Local daemon protocol v369 and relay peer protocol v64 coordinate canonical signed daemon admission. A signed `Kernel` token registers only its canonical kernel subject, including production-shaped temporary peer IDs derived from that subject; display aliases do not authorize another daemon ID. Signed `Machine` tokens do not register daemons. Trusted `Service` admission and legacy self-host tokens retain their existing behavior. New slice kernels use their unique `slice:<id>` worker reference as both canonical daemon ID and display alias, so their existing bootstrap, key-bound runtime and recovery tokens identify the actual registered worker. The owner-only `allowed_targets` transport scope remains separate from the worker registration identity. Existing client minimum protocol versions remain unchanged.
- Local Docker slices use the kernel-configured relay when it has a token and a non-loopback `ws://` or `wss://` URL, so hosted Cloud and self-hosted relay deployments expose the slice worker on the same relay fabric as other remote workers. A hosted slice initially receives a short bootstrap token limited to registration and heartbeat. After discovering its relay key, the home kernel obtains a key-bound token that targets only that owner kernel and installs it through the encrypted peer lane with a fresh activation nonce. The worker queues the encrypted install acknowledgement before closing its bootstrap relay socket. After reconnecting, the worker must return that nonce in a worker-originated confirmation whose relay caller identity is bound to the installed key. The owner matches the slice, worker id, relay subject, full relay key, and nonce, then requires same-key live presence plus an encrypted ping before reporting the slice as running. The slice receives no Cloud session or machine credential. Loopback or incomplete relay configuration falls back to a private per-slice relay owned by the home kernel; clients should render the projected `relay_endpoint.private` flag rather than guessing from the URL.
- Kernel restart reconciliation must not leave runtime-only states active. Local Docker reconciliation inspects the host container: missing/stopped previously running slices become `stopped`, still-running or unverifiable runtime state becomes `unhealthy`, and interrupted `starting`/`stopping` transitions become `unhealthy`.
- Local 1094 (relay peer unchanged): while the machine starts a slice, `slice.list` answers one `starts` entry for it: `slice_id`, `step` (`building_image`, `loading_image` for the ready-made image of a release, or `starting`), `running_ms` by the machine's clock, and optional `activity`, what the image step works on. A first image build can take hours, and a client may stop waiting for the answer of `slice.start` long before; `status` stays `starting` until the start ends. Clients show `activity` as text only. No client minimum changes: the field is absent when nothing starts.
- `slice.logs.get` returns structured log entries for local Docker slice provisioner actions and recent container logs. Clients should render these as diagnostics only and must not treat log text as control data.
- Slice provider auth import/login/alias/remove requests are scoped by provider and the kernel owns displayed provider auth summaries. Removal purges the slice-side provider credential files and clears matching auth summaries from kernel state; `opencode` removes all `opencode:*` account summaries for that slice.
- Local daemon protocol v770 / relay peer v320 exposes `GetProviderUsageSnapshot {}` with opaque `account_id`, provider/profile id/label, `auth_state`, safe configured `services`, and provider-observed usage meters. Account identities group provider-reported email identities across kernels; profiles without such an identity group only when the machine and native credential scope match. Identity hashes never use credentials. Unobserved/unconfigured native defaults without usage are omitted; explicit profiles retain their status. Clients group by account identity, keep fixed order and select each meter's latest observation. No credential/profile locations leave the kernel. `GetAgentUsageSnapshot {session_id, agent_id}` still requires Room membership and returns observed context and execution route without remote admission credentials. Usage references require protocol 770; missing balances/windows are never estimated.
- Local daemon protocol v1013 adds the `models` array to `GetAgentUsageSnapshot`. Each row gives the provider family, model ID, and that agent's observed input, output, cache-read and cache-write token totals. Input includes both cache categories. The kernel calculates `api_equivalent_nanodollars` at standard short-context API list rates and the shortest cache-write TTL. Clients receive the integer as a decimal string, or `null` when the kernel has no applicable rate. The current accounting sources are Codex App Server usage updates and Claude Code result model totals. Relay peer v450 carries the worker's measured model totals with the matching leased prompt completion.

- Local daemon protocol v267 adds kernel-owned provider-account CRUD, profile-scoped auth/login/logout/status, provider-neutral usage meters, and account-aware catalog requests. Room list projections expose safe profile metadata and materialization state, never profile paths or credential payloads.
- `GetProviderCatalog` carries provider/profile overrides plus `local`, `worker`, or `slice` execution location. Cache identity includes owner, request/profile selection, and location. Worker/slice requests require a matching kernel-projected materialization record.
- Provider account selection is immutable within one provider run. Updating an existing agent's provider/account/model uses the normal bounded context-handoff and run replacement lifecycle; it does not mutate provider auth in place.
- Relay peer protocol v18 carries the selected encrypted provider-account materialization before the first leased-agent spawn that needs it. The relay routes the opaque packet only. The worker validates lease ownership and installs a distinct profile root only when that profile is absent. Once installed, the worker kernel owns the profile and its provider-native state: later agent launches resolve the existing profile without exporting, retransmitting, refreshing, or replacing its files from the home kernel. A profile already installed manually on the worker is reused under the same rule. Credential replacement is an explicit target-kernel operation, not a side effect of agent launch.
- Relay peer protocol v22 adds managed-slice relay credential activation and renewal. Relay tokens remain redacted from debug output and travel only inside encrypted peer payloads. The slice validates the token subject, owner target, machine, action set, expiry, and worker-key thumbprint before installing it. A token change forces a new relay socket; the relay independently closes active scoped connections at expiry. Before the refresh window closes, the slice requests a replacement from its recorded owner over the same encrypted owner-targeted lane.
- Relay peer protocol v23 adds an offline-recovery credential beside the short-lived active credential. The recovery token is bound to the same slice relay key and exactly one owner target, permits only `daemon.register`, `daemon.heartbeat`, and `peer.request`, and is capped at 30 days. It cannot route packets or receive peer events. The slice persists it atomically with the relay owner and key, uses it only when the active credential is missing or expired, then asks that owner for a replacement active/recovery pair over the encrypted peer lane. Each successful refresh rotates the recovery credential. A restart after an outage spanning active-token expiry must retain this same-key recovery path; a key or owner mismatch fails closed.
- Relay peer protocol v24 adds the nonce-bound `ConfirmManagedSliceRelayToken` request and `ManagedSliceRelayTokenActivated` response. The bootstrap credential cannot send a valid confirmation because it lacks the worker-key-bound kernel identity required by the owner. Owner expectations and worker retries are short-lived and bounded; a matching confirmation remains idempotently acknowledgeable for a short window so response loss does not strand the worker. A v24 owner rejects a worker that returns the older install response or cannot perform the confirmation handshake, so mixed-version activation fails closed and requires the owner and slice worker to run the same release.
- MP-08 / MP-09 / MP-10 / MP-11: a Docker slice has 20 reserved Codex session endpoints. Worker admission counts idle and running Codex leased agents against that pool and refuses another agent with `provider_capacity_reached` before creating its backing session or agent. Delete an unused Codex agent or choose another worker. The endpoint ceiling does not guarantee that the container can run 20 providers: the default 4 GiB memory and 1024-process/thread limits supported roughly 12 Codex agents in a startup drill, with the actual count depending on provider threads, desktop activity and tools. Set `slices.linux.memory_mb` and the provisioner's `CHARIOX_SLICE_DOCKER_PIDS_LIMIT` for a larger workload, then validate it; increasing these resources does not enlarge the endpoint pool.
- Slice saved state is a kernel-owned product concept, not a Docker-management UX. `slice.state.save` overwrites the active state for the slice, `slice.state.status` returns the active saved-state metadata, `slice.state.reset` removes the active state and leaves the slice's own container and home as they are, `slice.backup.create` creates an immutable named backup, and `slice.backup.restore` transactionally restores a stopped, agent-free slice. Protocol v301 adds backup archive digests and Docker image identities: restore rejects legacy, corrupt, mismatched, cross-slice, or ambiguous backups before mutation, captures an internal rollback generation, and durably journals that recovery intent before it recreates the container or home volume. The restored state and journal resolution are published in one durable event; only then may the kernel reclaim the previous active generation and rollback backup. If replacement, active-state capture, or durable publication fails, the kernel restores the rollback generation and republishes it as active. After a process or host interruption, durable replay finds any unresolved journal and performs the same rollback before normal runtime reconciliation; failed rollback remains journaled and retains its artifacts so startup fails closed instead of accepting an uncertain machine state. While that journal remains unresolved, the kernel quarantines the slice and rejects start, stop, delete, state, backup, authentication, and Environment operations; it also refuses to journal a second restore for the slice. Durable commit or rollback resolution clears the quarantine. On managed slices, that same resolution event records the broker acknowledgement still owed for the published home generation; the kernel retries it at startup and before the slice's next restore, refuses a new restore while it is owed, retains any rollback archive it names until acknowledged, and never rolls the committed resolution back. A successful restore leaves the slice stopped. Saved state is composite: a Docker image tag and a `/home/slice` archive under the Chariox slice state root. Before save or backup mutates either generation, every local kernel sharing the Docker engine contends on one host-wide disk-admission lock. Chariox first quiesces the source; live capture stops the desktop and pauses the remaining container processes. While the source remains quiesced and the admission lock remains held, Chariox measures the real home volume, target writable layer, Docker capacity, and state-root capacity, budgets archive overhead, retains 2 GiB on both filesystems, and completes commit and archive publication. Missing or unsafe measurements fail closed, the read-only measurement helper is removed, and a paused live source is resumed even when admission rejects the snapshot. Slice records expose only metadata (`saved_state_ref`, `saved_state_status`, `saved_state_updated_at_ms`); clients must not inspect archive contents or expose them to provider transcripts.

The saved-state archive budget includes apparent home bytes, compression slack,
and a conservative per-entry tar-metadata bound. When Docker and state storage
share a filesystem—or Chariox cannot prove they are separate—the peak budget
includes the committed layer plus both the helper and destination archive
copies in that one pool.

Local Docker slices also start with finite process and file-descriptor limits.
The defaults are 1024 processes/threads for the container and a soft/hard
`nofile` limit of 8192 for each inherited process. Chariox reapplies the mutable
process cap before starting an existing container and verifies its immutable
`nofile` setting before any service or authentication command runs. A legacy or
differently configured container fails closed with recreate guidance; stop and
destroy remain available even when the configured limits are invalid.

The local resource-exhaustion fault drill lowers limits only inside disposable
child probes. It exhausts open files and process creation separately, requires
the operating system to return an actionable `EMFILE`/`ENFILE` or `EAGAIN`
diagnostic, and proves an established terminal socket still completes a round
trip at the boundary. Probe descriptors, sockets, and child processes must be
gone before its external evidence report can pass.

- `slice.create.from_saved_state` may reference an existing saved-state id/name. Local Docker restore uses the saved image tag instead of the configured base image and extracts the saved home archive into the fresh slice home volume before normal provisioning continues. Restore still allocates fresh ports, relay identity, and worker identity through the normal slice start path.

Current session-lifecycle note:

- the local implementation still exposes `session.end` as an internal/runtime operation, but the intended user-facing local client contract is persistent detached sessions plus explicit `session.delete`
- `session.end` and `session.delete` are intentionally distinct:
  - `session.end` is an internal/runtime operation and may still be reused for resumable daemon-owned transitions
  - `session.delete` is the user-facing destructive operation and removes the session from the daemon registry after teardown
- the current local implementation now uses 16-character lowercase hexadecimal session ids with optional aliases and unique-prefix resolution
- detaching the last terminal does not cancel an active provider turn or queued
  prompt backlog. The kernel keeps source attribution in private durable prompt
  state, advances queued prompts without a live attachment, writes output and
  completion to durable agent-scoped history, and retains unresolved runtime
  interactions for later attachments
- bounded terminal fanout records are recipient-scoped and are not the recovery
  source for a long disconnection. Reattachment uses the session snapshot and
  durable history before it accepts live tail output

OpenCode current runtime note:

- the daemon already routes OpenCode prompt submit through the provider-native local HTTP session APIs
- the daemon already consumes OpenCode output and completion through the provider event stream
- provider-native TUI mode can supply an external OpenCode structured endpoint so the native launcher can proxy both kernel and provider-TUI traffic before forwarding to `opencode serve`
- active-turn cancellation is routed through the OpenCode abort API and reconciled from provider events before queued prompts advance
- PTY remains a liveness/process-management surface for the OpenCode server process, not the primary prompt/output transport
- the same daemon-owned local request/response surface remains the client contract while the adapter becomes more provider-specific internally

### MP-08 / MP-10 / MP-11: bounded multiplexed relay transport (local 532, peer 140)

Browser, TUI, kernel and temporary peer/metadata relay sockets negotiate
`chariox_transport=chunks-v2`. This socket-local framing wraps the existing
opaque encrypted envelopes. It grants no admission authority, changes no
request correlation, and does not apply to direct local kernel sockets.

Every egress text envelope, including the connection acknowledgment, uses JSON
`transport_chunk` frames with `transfer_id`, `offset`, `total_bytes` and `payload`.
Offsets/totals count UTF-8 bytes of the original envelope. Each serialized frame
is at most 16 KiB. The receiver immediately sends `transport_ack` with that ID
and the exclusive offset received; only a complete original envelope reaches
application dispatch. Small binary encrypted events remain binary, followed by
a zero-total/zero-offset/empty-payload chunk checkpoint with its own increasing
ID. Its receipt accounts for both the preceding binary envelope and checkpoint.
Larger binary events use the existing encrypted JSON envelope and bounded
chunks; the ciphertext is never decrypted or inspected by the relay.
The lane's unreleased local534/peer142 allocation adds the optional query
`chariox_window=262144` beside `chariox_transport=chunks-v1`. Updated clients
request a 256KiB bound so a typical catalog can leave in one transport flight.
An older relay ignores this additive hint and retains its existing bound;
without the exact hint, the new relay also retains64KiB. The chunk size,
receiver grammar, total bound, ordered receipts, independent small/control
traffic and all admission/encryption checks are unchanged. The hint alone
without `chunks-v1` does not opt a socket into bounded framing.


Relay egress text envelopes larger than 16 KiB use JSON `transport_chunk`
frames with `transfer_id`, `offset`, `total_bytes` and `payload`. Offsets and
totals count UTF-8 bytes of the original envelope. Each serialized chunk is at
most 16 KiB; at most 64 KiB of unacknowledged chunk bytes are written by default. The
receiver immediately returns `transport_ack` with the same transfer ID and the
exclusive byte offset received, then dispatches only the completely reassembled
original envelope. Totals are bounded to 64 MiB, IDs increase per connection,
and a receiver admits one contiguous transfer. Invalid bounds, duplicate or
cross-transfer receipts, overlap, unknown chunk fields, and nested transport
frames terminate the connection without retaining payloads in errors.

A socket admits at most four active transfers and 128 MiB of aggregate declared
assembly, with a 64 MiB per-envelope maximum. Buffers grow only with received
bytes. Completed wire writes release their assembly/lane slots immediately;
their exact outstanding receipts retain byte credit in the shared window. A
completed message awaiting its receipt is not an unfinished assembly. This
keeps small events and replies pipelined across the RTT within the same limits.
IDs increase in first-wire-write order, not completion order; an earlier
active stream may finish after a later one. Unknown/reused IDs, changed totals,
overlapping offsets, unknown fields, nested transport frames and invalid
checkpoints close the connection without including payloads in errors.

All data shares one 256 KiB unacknowledged wire window, including frame metadata,
small replies, binary envelopes and checkpoints. A single-chunk message (at most
16 KiB) may additionally use a 32 KiB reserve, so an interactive frame never
waits a round trip behind a window full of bulk data. Receipts must match the
oldest outstanding wire frame, across IDs; a receipt for another stream cannot
release credit. Each side queues receipts for at most the frames that window
plus reserve admits (`MAX_UNACKED_FRAMES`); a conforming peer acknowledging a
whole window in one burst never overflows the queue, and an overflow closes the
connection with a logged `receipt_queue_full` end reason. There is no unchunked 2 MiB reply bypass. Up to two correlated replies
can progress concurrently (e.g. catalog plus first viewport), with one lane each
reserved for requests and events. Requests retain FIFO within their lane and
display events retain FIFO per subscription, so a small frame of one display
stream (the browser band) never queues behind another stream's bulk frames;
when several messages can start, a single-chunk message starts first. Only events of this socket's acknowledged `kernel_browser_display`
route may pass an unfinished correlated response; ordinary terminal/peer events
still wait behind the earlier snapshot. The relay uses its existing route scope
and sender binding, never decrypted payloads, to choose the scheduling lane. Unknown
lifecycle envelopes are ordering barriers for requests/events. Correlated replies
can pass barriers to avoid request/reply deadlock. Chunks rotate fairly among
active streams, so display events do not wait for an entire snapshot and a
continuous event stream does not starve the snapshot.

Ping/Pong and Close retain the separate bounded control queue. Close takes
precedence over unfinished data. Transport receipts do not acknowledge kernel
operations. Heartbeat, token expiry, revocation, routing scopes and encrypted
payload admission remain unchanged.

The updated relay rejects an explicit older/unknown `chariox_transport` capability
with HTTP 426 before switching protocols. Unopted legacy sockets can receive
small envelopes; a large envelope closes with an actionable updated-client
reason. An older relay can ignore the new opt-in; updated receivers still accept
its ordinary envelopes, but multiplex/window guarantees require the updated
relay. Kernel API-specific client minimums remain unchanged because this changes
relay framing rather than daemon operations. The 532/140 transport snapshot
binds capability, wire fields, checkpoints and limits; generated protocol pins
must match the runtime constants.

## 4.1.1 Unified Node-Transport Direction

The intended node architecture now assumes that the kernel should eventually act as a general router for:

- local clients
- remote clients connected through relay
- local agent endpoints
- remote agent endpoints connected through relay

Recommended direction:

- one long-lived kernel-owned bidirectional protocol
- request/response messages for control
- pushed daemon events for prompt/session/provider updates
- relay forwarding without changing daemon authority

This does not require all provider adapters to use the same wire transport internally.

## 4.1.2 Shared Room environment protocol direction

Local daemon protocol v304 and relay peer protocol v40 add the typed
`CancelDownload` controller command and `DownloadCancellation` result. The
existing `slice_browser_downloads` runtime tool accepts either `{}` to configure
downloads or `{"cancel":{"browser_generation":2,"guid":"observed-guid"}}`.
The generation and GUID must come from `slice_browser_events`. The home kernel
derives the Room and agent from the authenticated runtime call, admits an
attributed Browser `download_cancel` Action against the Room desktop, and routes
the command through the existing bound-worker lease. It does not use the focused
tab as the cancellation target or require the originating tab to remain open.
The worker rejects malformed, stale-generation, unobserved and terminal download
identities. Home and worker validate the acknowledged generation and GUID.
`cancellation_requested: true` acknowledges the command; only the subsequent
download progress event with `state: "canceled"` proves terminal cancellation.
Connection failure must not be reported as successful cancellation. This adds
no client-local execution path. Existing client minimums remain unchanged and
the empty-argument download configuration remains compatible. Both home and
worker kernels need relay peer v40 for cancellation; an older worker cannot
decode the new command and must not be treated as having canceled the download.

The slice browser controller derives its download free-space reserve from the
same `CHARIOX_SLICE_MIN_FREE_MB` value used by slice provisioning (256 MiB by
default). Every runtime launch forwards the current value explicitly, including
when provisioning reuses an existing container, so an old container environment
cannot weaken an updated reserve. It measures the configured download filesystem
before enabling
downloads and fails closed when capacity is unavailable or below that reserve.
It rechecks capacity when a download starts and while progress is active. If
the reserve is crossed, the controller cancels every active download in that
browser generation; its terminal `download_progress` event carries
`cancellation_reason: "disk_pressure"`. Download safety is keyed by the CDP
download GUID and does not wait for optional frame-to-tab attribution, so an
immediate download from a newly created frame is still checked and canceled.
Concurrent download starts request a follow-up check, so one in-flight
measurement cannot cause a later download to escape admission. This extends the
controller's open event payload rather than the local-daemon or relay envelope,
so it does not change either protocol version.

Relay peer protocol v41 adds document-bound `Tab` controller commands and
results for `activate` and `close`. The public `slice_browser_tab` runtime tool
accepts a stable opaque `tab_id` returned by `slice_browser_status`; the home
kernel resolves that ID to the current controller target and document, admits
an attributed Browser Action against the authoritative Room tab, and sends only
the controller-private identities to the bound worker. The worker rejects stale
documents and unsupported actions. After the physical operation, home
reconciles the complete tab registry before returning the new focused tab and
tab list. This makes popup and new-window tabs controllable and closable without
exposing CDP target IDs or creating a second tab authority. Local daemon
protocol remains v304 because no local request, response, or client projection
changes; home and worker kernels both require relay peer protocol v41 for this
runtime tool.

Relay peer protocol v42 adds document-bound `History` controller commands and
results for `back`, `forward`, and `reload`. The public
`slice_browser_history` runtime tool accepts a stable opaque `tab_id` returned
by `slice_browser_status`. Home resolves the tab to its current controller
target and document, admits an attributed Browser mutation against that Room
tab, and sends only controller-private identities to the bound worker. The
worker rejects stale documents, unsupported actions, and unavailable history
directions. A successful operation preserves the stable Room tab identity and
home reconciles the complete tab registry before returning its new URL and
document revision. Same-document history may preserve that revision; a new
document advances it. Local daemon protocol remains v304 because no local
request, response, event, or client projection changes. Home and worker kernels
must both support relay peer protocol v42 before this runtime tool is used.

Local daemon protocol v305 adds `SubmitRoomEnvironmentBrowserAction` for
authenticated human Browser mutations. The first action is document-bound
history navigation: `back`, `forward`, or `reload` against a stable Room
`tab_id`. The request carries no Actor or controller-private target identity;
the session lane derives the human Actor, requires that Actor to own the
Browser-tab input target, resolves the current controller document, and uses
the same Room Action ledger and relay command as provider agents. The existing
`RoomEnvironmentActionSubmitted` response returns the attributed Action and
the fully reconciled Environment. Idempotency keys are scoped to the shared
ledger. An exact retry returns its original Action without repeating physical
navigation, even after ownership is released. A new request with a stale
runtime generation, unknown tab, missing takeover, or changed document fails
closed.

Local daemon protocol v306 extends `SubmitRoomEnvironmentBrowserAction` with
document-bound tab activation and closure against a stable Room `tab_id`.
Both operations use the existing controller tab command and shared Action
ledger. They require the authenticated human Actor to own the target Browser
tab, and reserve both that tab and the desktop while the physical operation is
in flight because focus and tab closure can change the shared graphical view.
The kernel reconciles the full tab registry before returning. An exact
idempotent retry returns the original Action even after closure removes the tab
or ownership is released; stale generations, unknown tabs, missing takeover,
and conflicting desktop ownership fail closed.

Local daemon protocol v307 adds the `provider` credential use and injection
policy. Clients may list the non-secret credential metadata, but the kernel
resolves the value only for a provider launch. The resolved value is excluded
from launch serialization, provider-run persistence, relay payloads,
projections, and debug output. Existing clients do not depend on the new enum
value, so their minimum supported protocol version does not change.

Local daemon protocol v308 adds `SetProviderAccountCredential`. An attached
client sends a provider, stable account profile, hidden credential value, and
an explicit overwrite flag. The kernel verifies account ownership, requests a
Chariox Vault unlock through the existing runtime interaction when needed, verifies
the supplied Claude token with one bounded official model turn and no tools, and atomically
writes the secret plus provider-only credential policy. The successful verification records
the account authentication observation, so both `claude` and `claude-p` can
launch through the same stored credential. Subscription usage windows and native token-presence status are not authentication evidence. A failed check leaves the prior secret
and account observation unchanged. Account status and refresh verify the current stored token through the live
runtime Vault configuration; native-file login state cannot substitute for it. Command
history and debug output redact the value. No client currently requires this
operation during normal session attachment, so minimum supported protocol
versions do not change.

Local daemon protocol v309 and relay peer protocol v43 add transient remote
provider-launch credential delivery. The home kernel may resolve only the
selected Claude account's vaulted setup token after validating the Room agent,
profile, and worker lease. The secret crosses only the encrypted peer packet,
is redacted from debug output, and is zeroized after the worker moves it into
the official CLI child's `CLAUDE_CODE_OAUTH_TOKEN` environment. Claude
`.credentials.json` files are excluded from ordinary account replication and
rejected by worker and managed-context import paths. Existing clients do not
depend on this internal kernel-to-kernel field, so minimum client versions do
not change.

This section defines the logical contract for the Room-owned browser and graphical Environment. Local daemon protocol v269 introduces the membership-scoped `GetRoomEnvironmentState` request and `RoomEnvironmentState` response carrying the complete snapshot below. Protocol v270 adds membership-scoped `StartRoomEnvironment`, `StopRoomEnvironment`, and `RetryRoomEnvironment` requests plus the shared `RoomEnvironmentUpdated` response. Start creates the Room's default Environment on first use, keeps its identity on repeated start, and accepts only initial viewport dimensions; later start requests retain the kernel-owned viewport without validating their ignored viewport fields. Stop preserves Environment identity and runtime generation. Until the Milestone 2 managed controller reports process completion, stop records the `stopping` transition and synchronously returns the Environment as `stopped`, so start-after-stop remains available. Retry preserves Environment identity, invalidates failed runtime handles, increments runtime generation, and returns the lifecycle to `starting`. Protocol v271 adds `UpdateRoomEnvironmentViewport`. The request carries dimensions and the revision observed by the caller. It does not accept client-supplied Environment, Actor, owner, or new revision values. The session lane derives the namespaced `user:<user_id>` Actor from the authenticated caller and the kernel assigns the next revision. Protocol v272 adds membership-scoped `RequestRoomEnvironmentInputTakeover`, the `RoomEnvironmentTakeoverUpdated` response, and pending-takeover state in the shared snapshot. Protocol v273 adds membership-scoped `ReleaseRoomEnvironmentInput` and the authoritative `RoomEnvironmentInputReleased` response. Both input requests carry only the Room and target; the session lane derives the human Actor from the authenticated caller. Protocol v274 adds stable Action sequence numbers and the `queued` Action state to the shared snapshot. Protocol v275 adds membership-scoped `GetRoomEnvironmentEvents`; a client sends its last observed cursor and receives ordered events plus the next cursor, or an authoritative snapshot when the bounded replay window has a gap. Protocol v276 adds the Action `cancellation_requested` projection. Human takeover cancels queued agent work immediately and marks every blocking running Action for controller cancellation without falsely declaring it terminal. Protocol v277 adds membership-scoped `CancelRoomEnvironmentAction`; the session lane derives the human Actor, queued Actions become terminal immediately, and running Actions remain reserved until controller confirmation. Protocol v278 adds submission, start, and finish timestamps plus closed redacted terminal outcomes to every Action projection. Protocol v279 adds membership-scoped `ListRoomEnvironmentActionHistory`; pages are newest-first, use an exclusive Action sequence cursor, and remain complete when the bounded snapshot compacts terminal Actions. Rejections use stable `environment_*` error codes on the relay surface and include that code in local IPC error text. The remaining mutation and pushed-event surfaces are still design contracts. Adding any request, response, event, or serialized field below requires the normal protocol version bump, snapshot update, minimum-client decision, and focused cross-boundary drill.

Protocol v295 adds stable Actor presentation colors, pointer presence in the Environment snapshot, the `PointersChanged` event, and membership-scoped `UpdateRoomEnvironmentPointer`. The request carries the runtime generation, viewport revision, and either desktop-pixel coordinates or null to clear the pointer. It never accepts an Actor identity. The session lane derives the human Actor from the authenticated caller. Clearing an absent pointer is idempotent and does not register Actor presence. Pointer presence creates no Action, reservation, takeover, or input ownership. The kernel clears stale pointers when an Actor disconnects, the viewport changes, the runtime is invalidated, or the Environment stops or fails. Consecutive pointer changes supersede one another in the bounded replay log while still advancing the event cursor. Motion therefore does not evict unrelated Room events, and clients that observed the prior cursor still receive a later change.

Protocol v379 adds the Room browser bar. Ordinary Tabs' windows (every window without an App view) cover the desktop fullscreen by default, like App views, so the stream shows the same page the canonical viewport lays out for agents. Membership-scoped `SetRoomBrowserBar` (`{session_id, visible}`) shows the bar instead: those windows are maximized with Chromium's tab strip and address bar, and the bottom of a page taller than the remaining area is clipped for viewers (agents still see the canonical viewport). The session lane derives the human Actor; the change is refused while another Actor holds desktop input, like a viewport change. The snapshot carries `browser_bar_visible` (omitted while false), and a change emits `TabsChanged` (no new event kind, so existing clients' replay keeps working and refreshes the snapshot); the kernel passes the flag with every controller `browser.reconcile` (the worker `Reconcile` command's `browser_bar_visible`, omitted while false), so a restarted controller or a new window takes the current state. A worker controller older than the flag leaves windows as they are.

Protocol v380 lets Apps place their agent panel. A manifest's `ui.agentPanel` (`{placement: right|bottom|none, size?}`, 120–1200 CSS px, `minKernelProtocol` ≥ 380) is the App's default; its page may ask for another through the bridge (`window.chariox.panel.set({placement, size?})` / `get()`, a `chariox.panel` view call the kernel answers with `{placement, minimized}`, never the App). Membership-scoped `SetAppViewPanel` (`{session_id, installation_id, placement?, minimized?, reset?}` → `AppViewPanelSet {installation_id, placement, minimized}`) records the user's choice for that App's views in the session; it wins over the App's, and `reset: true` first drops it, handing the panel back to the App. `EnvironmentAppPanel` carries `placement` (`right`/`bottom`) and `minimized` (a bar at the bottom); an App Tab with no panel has `app` without `panel`. The kernel sends each App page its CSS size beside the panel (`browser.app.open` `page`, `browser.app.layout {target_id, page}`); every change emits `TabsChanged`.

Protocol v296 and relay peer protocol v32 add bounded Room Environment screenshot transfer for TUI clients. `CaptureRoomEnvironmentScreenshot` carries only the Room and attachment. The home kernel accepts local or remote clients, validates Room membership and attachment ownership, resolves the running bound slice, and asks that worker to capture the shared desktop. The worker independently validates the authenticated home kernel key and exact Room/slice provisioner binding. It stores the PNG as an operational-only artifact and returns only its opaque ID, SHA-256, size, media type, and safe display name. Worker paths never cross the relay and screenshot artifacts do not enter the archive outbox. `ReadRoomEnvironmentScreenshotChunk` repeats the caller, attachment, Room, slice, and artifact-scope checks for every offset and limits each response to 131072 bytes. Clients must enforce a total-size limit, require ordered nonempty chunks, verify the final SHA-256 and EOF position, and publish the file atomically on the client host.

Protocol v298 and relay peer protocol v34 bind a browser secret fill to the exact document URL inspected before vault resolution. The worker controller rechecks that URL inside the same document-scoped operation that focuses and fills the opaque element reference; a same-document URL change and a target that cannot receive focus fail with distinct stable errors before secret insertion, and the secret is never sent through global keyboard input. Clients that do not invoke browser secret insertion need no new behavior, but home and worker kernels must use the same relay peer version.

Protocol v299 and relay peer protocol v35 add the owning `document_index` to every browser DOM snapshot node. The home kernel uses this internal association to authorize a vault credential against the exact top-level or iframe document that owns the target element, while explicit `expected_url` and `expected_host` guards continue to describe the visible top-level page. Missing or invalid document metadata fails before vault resolution. The frame URL is passed back only as the action's document-bound insertion guard and is not added to MCP browser field projections. MP-08/MP-11 amendment (Miguel 2026-10-09): secret paste accepts an editable input, textarea or contenteditable field. The kernel binds the Vault fill to its frame/backend node/document/generation. Each capture masks only its plain-text box with small device-pixel padding; password fields already render dots. Show-password toggles are rechecked each capture. Removal, document/generation change or user clearing/replacement retires tracking. No echo, container/order/bidi/budget, iframe or media mask remains.

Protocol v300 and relay peer protocol v36 add Computer credential input. A Computer credential must declare both `allowed_uses = ["computer"]` and `injection = { kind = "computer" }`. The home kernel validates that policy and resolves the secret without a per-paste confirmation. A leased worker forwards only the credential handle and its authenticated active-run context to home through the existing credential-tool request; it must not resolve the Computer secret or admit an Action against its private provider session. Home admits the redacted Action against the authoritative Room and sends the one-operation secret through the existing encrypted Room controller command. The physical worker types the value from process stdin into the already-focused desktop control; it does not focus Chromium or use the clipboard. The tool result may expose the credential handle, actor, target, action ID, and outcome. Action history records the actor, target, lifecycle, and outcome without the credential handle or secret. Debug and helper output are also secret-free. Because X11 cannot universally prove that an arbitrary native control masks its contents, the inserted region is masked in the agent's observations; Browser input binds the exact filled field and masks it on capture only while it is plain text. This correction reuses the existing v300/v36 serialized shapes and therefore requires no version bump.

MP-08 / MP-11: local protocol v374 and relay peer v67 bind Computer credential approval to the native display target. The home queries `computer_secret_target` through the ordinary Room controller command and projects the window identity, native focused-control identity and geometry in one RuntimeInteraction. `SecretText.expected_target` is required; unbound input fails closed. Home rechecks after approval/unlock and rejects a changed Room generation. The worker checks the target before typing and between single-keystroke batches; an X server grab prevents another display client changing native focus between the check and delivery. A changed observable focus, window or geometry aborts with an actionable error. Already delivered keystrokes cannot be rolled back. Computer mode observes X11 native focus/geometry, not DOM field identity or masking within a shared native surface. User-confirmed masking remains the guarantee boundary; the prompt says that approving an unmasked field can expose the credential. Browser mode retains automatic expected-host and editable-field validation with fill-target capture protection.

MP-08 / MP-11: the worker excludes agent screenshot, OCR, text-from-frame and generic screenshot capability capture while Computer insertion executes. Capture already in progress settles before typing begins. Capture and insertion permits stay with the blocking helper through completion or cancellation, including dropped async callers. Human display transport remains available. The legacy raw Computer-secret resolution request is rejected in favor of home-owned Room insertion. These changes apply to ordinary and managed placement through the same kernel paths; client feature minimums are unchanged.


Protocol v302 and relay peer protocol v37 complete the shared human Computer mouse and keyboard input surface. `SubmitRoomEnvironmentAction` adds `pointer_move`, `pointer_drag`, `pointer_scroll`, `keyboard_text`, and `keyboard_key` beside the v294 `pointer_click`. Every action uses the same authenticated human Actor, explicit desktop takeover, current runtime generation, canonical viewport revision, opaque idempotency key, Room Action ledger, and bound-worker controller route. Pointer coordinates are canonical desktop pixels and must remain inside the current desktop bounds. Drag identifies both endpoints and the left, middle, or right button. Scroll uses signed discrete wheel steps: negative horizontal means left, positive horizontal means right, negative vertical means up, and positive vertical means down. At least one axis must be nonzero and each axis is bounded to 120 steps per Action. Keyboard text is nonempty UTF-8 bounded to 64 KiB. Keyboard key input is a nonempty ASCII xdotool key or chord name, bounded to 128 bytes, with a repeat count from 1 through 32. Human Computer input targets whichever desktop application already owns focus; it never activates Chromium implicitly. Text and chord payloads travel to the worker helper over stdin and are redacted from Debug output. The durable Action record keeps only text byte/character counts or a key repeat count, never keyboard contents. The in-memory idempotency ledger compares a domain-separated HMAC of keyboard contents, keyed by the home kernel identity, so a reused key with different same-length input conflicts without exposing a guessable content digest. As with v294 clicks, physical input is at-most-once and has no replay command after an ambiguous delivery failure.

MP-08/MP-10/MP-11, allocated local protocol426: `SubmitRoomEnvironmentAction` adds `keyboard_hold` (`key`, `duration_ms`) and `pointer_hold` (`x`, `y`, `button`, `duration_ms`). Provider `slice_keyboard` and `slice_mouse` expose `action=hold` through that same Room admission, bound Environment route and Action cancellation. A hold presses, waits 1–10000 ms, then releases before completing the Action; it never leaves native input held between Actions. The desktop remains reserved while holding. Human takeover cancels through the existing Action and process-group/reset path; release settles before a cancelled acknowledgement. Native interruption also releases in the helper's finalizer. Holds never refocus a desktop application. Keyboard holds use existing base-layout key names and explicit modifier chords (for example `shift+Left`); unmapped/duplicate keys, invalid durations and pre-existing native holds fail closed. Ordinary text and Unicode continue through the text helper. Keyboard history stores duration only, and HMAC idempotency binds the redacted key contents while Action arguments bind duration. Pointer history retains canonical coordinates, button, duration and viewport revision. Existing clients which do not request holds retain their supported minimums; hold callers require426. The relay envelope remains unchanged; a protocol411 worker rejects the new inner enum discriminant instead of silently applying a tap. Separate persistent down/up calls are not part of this bounded contract. Physical input retains the at-most-once and no-replay rule.


Relay peer protocol v38 adds the typed `ObserveRoomComputer` request and `RoomComputerObserved` response for provider-facing screen status, OCR, and text lookup. The home kernel derives the Room and agent from the authenticated provider run, requires the Room's running bound slice, holds its Environment-use guard, and sends the request only to that physical worker. The worker independently validates the authenticated home kernel key and exact Room/slice provisioner binding before running the bounded screen helper. A leased provider first forwards the normal runtime-tool call to home; a direct-home provider enters the same home authority directly. Status returns the home-owned canonical viewport and a client-attachment marker, not the worker's private viewer or display details. OCR and text lookup may reference an opaque artifact ID from `slice_screenshot`; the worker resolves it only after verifying source kind, media type, Room, slice, size, stored bytes, and PNG signature. Caller-supplied Room image paths are rejected. Text lookup emits every non-overlapping occurrence in visual reading order with native screenshot-pixel coordinates. Its result preserves `match` as the first occurrence or null and adds `matches` plus `match_count`; these additive fields live inside the existing opaque runtime-tool payload and do not change a typed relay or local-daemon shape, so they require no additional protocol-version or client-minimum bump. Raw helper stdout and stderr, artifact paths, viewer URLs, and find queries are absent from Debug output and the worker result. Observation results are bounded to 256 KiB per helper stream and do not enter the mutating Room Action ledger. The focused direct-home and leased-provider drills cross the real encrypted relay and verify authority, canonical dimensions, Unicode OCR, multiple-match, no-match, and native-scale coordinates, opaque artifact reuse, cross-Room rejection, redaction, and cleanup. No local daemon request or response changed, so client minimum versions remain unchanged; home and worker kernels must share relay peer protocol v38.

Provider runtime calls to `slice_mouse` and `slice_keyboard` reuse those Computer actions. For a leased agent, the worker forwards the authenticated call to home through the existing runtime-tool relay route. Home derives the Room and agent Actor from the active provider run, admits the Action against the authoritative Room, and returns the resulting Action and Environment metadata. The physical worker only executes the existing controller command. It does not create a private Room authority or a second action history. Keyboard contents remain absent from the Action record and result. The tool argument additions for horizontal scroll, pointer button, and key repeat are backward-compatible JSON fields, and the execution reuses the existing v302/v37 command shapes, so this correction requires no protocol version bump.

Protocol v303 and relay peer protocol v39 add the shared Computer clipboard contract. Human clipboard writes are a `clipboard_write` Room Action and require the authenticated caller's current desktop takeover, runtime generation, and opaque idempotency key. The action's content identity uses the same home-keyed, domain-separated HMAC rule as keyboard text. History retains only UTF-8 byte and character counts. `ReadRoomEnvironmentClipboard` is a separate human-only observation that requires the same takeover and runtime generation but does not enter the Action ledger. Both directions are bounded to 256 KiB and carry their text in zeroizing values whose Debug output is redacted. The home sends writes and reads only to the Room's bound worker over authenticated relay peer protocol v39; the worker revalidates the home/Room/slice binding and uses the physical helper's stdin/stdout without putting content in arguments. `slice_clipboard_write` gives direct-home and leased providers the write path through the same home-owned Room Action authority; no agent clipboard-read tool exists. A provider running directly inside a local slice may use the same stdin-only physical write helper when no Room controller is present. Existing v302 Room requests retain their wire shape and remain decodable. A restored worker binding with no advertised relay version, or with relay peer protocol v38 or older, fails closed until it rebinds at v39. Existing clients retain their prior minimum version. A client that writes or reads the human clipboard contract requires local daemon protocol v303, and a home/worker pair using it must both support relay peer protocol v39.

`pnpm --filter @chariox/cli run computer-clipboard:x11-drill` exercises the physical clipboard helper against real Xvfb, Chromium, and `xclip` in the existing slice image. It verifies exact empty, Unicode, whitespace, trailing-newline, repeat-read, and 256 KiB boundary behavior; forces helper failure to prove plaintext temporary-file cleanup; scans logs and captured output for clipboard residue; records only digest and size metadata; enforces bounded container resources; and removes all disposable state on success or failure.

`CARGO_TARGET_DIR=/absolute/shared/cargo-target pnpm --filter @chariox/cli run computer-input:room-e2e-drill` crosses the complete local product path with one home kernel, one headed worker slice, a slice-bound agent runtime MCP, and direct local plus relay-attached remote TUIs. It verifies physical pointer move, single click, right click, double click, text-selection drag, and two-axis scrolling; non-US keyboard text under the physical X11 locale; select-all and replacement; exact key repeat; preserved focus; exact agent and human clipboard writes; human-only clipboard read after takeover; agent rejection during takeover; redacted attributed Action history; content-free keyboard and clipboard notices; and cleanup and leak scans. Physical X11 text reuses the pinned Selkies XTEST keyboard implementation and its persistent, recyclable Unicode key mappings. A 40 ms process-local cadence with an X11 round trip after each key prevents delayed input from continuing after the kernel kills the input process group. Input reset releases all held keys, including printable keys, and pointer buttons. Typing does not touch the clipboard or insert through the DOM. The slice container reserves its configured provider-listener ranges from Linux ephemeral source-port allocation before Chromium starts, so outbound browser traffic cannot make provider-bridge startup intermittent. The agent establishes keyboard focus with a Room-authorized physical pointer click before injecting X11 keyboard input. The drill also cancels physical keyboard input after it has begun: an authenticated human first takes desktop ownership, starts a human Action, and explicitly cancels that own Action through local TUI `/room cancel`; a second agent Action is cancelled by remote TUI human takeover. Cancellation and takeover use one per-Room interrupt lane that remains responsive while the ordinary session lane awaits physical execution. Both paths must stop further typing, record exactly one requested cancellation, reset physical input before reuse, withhold human ownership until reset completes, and project the terminal Action to both TUIs without retaining input. Pointer drag must select text without changing the Chromium window geometry. Each TUI Action notice includes the Action sequence so consecutive Actions with identical actor, mode, kind, and outcome remain individually observable. `computer-input-cancellation:room-e2e-drill`, `computer-pointer:room-e2e-drill`, and the older `computer-clipboard:room-e2e-drill` name are aliases for the same aggregate drill. The drill reuses the v303/v39 contract and adds no serialized shape.

Physical keyboard text retains the 64 KiB UTF-8 limit. Its worker deadline is
five seconds plus 100 ms per Unicode character, allowing the 40 ms physical
cadence and keymap/scheduling overhead. The home uses that same deadline plus
ten seconds for relay delivery and completion. This does not delay explicit
cancellation or takeover. Other Computer actions retain their short deadline.
The standalone typing helper has a two-hour watchdog above the maximum valid
worker deadline; SIGTERM restores lifted modifiers and releases its active key
and layout-group lock. Kernel SIGKILL cancellation still requires the existing
explicit input reset before target ownership is released.

The same v302/v37 Computer actions use the existing `CancelAction` command; the
Room Action ID is also the worker execution identity, so no new serialized shape
or protocol version is required. The worker registers the live screen helper
before execution, and cancellation terminates that helper's complete process
group. It then releases the supported modifier keys and mouse buttons before the
original command reports `ActionCancelled`. The home keeps the Action and its
input reservation non-terminal until that response, so a pending human takeover
cannot be granted while physical input may still be active. A reset failure is a
visible execution failure rather than a false cancellation acknowledgement.

`pnpm --dir apps/cli computer-secret-input:x11-drill` exercises that Computer path against a real Xvfb display and focused password control in the existing slice image. It verifies the exact value by digest without retaining the secret, confirms the clipboard is unchanged, captures a masked screenshot, scans OCR, logs, and helper output for leakage, confirms no Browser Controller participates in input, enforces CPU, memory, and process limits, and removes the disposable container on success or failure.

The v276 takeover semantics also displace queued Actions from every other Actor on the target, preserve queued work belonging to the new owner, and retain the first accepted cancellation cause when explicit cancellation and takeover overlap.

The current `session_id` is the wire identity for the product Room until a deliberate migration introduces `room_id`. New code must not create both identities for the same runtime domain. `environment_id` identifies the default shared Environment within that Room.

### Environment snapshot

Protocol v282 adds durable physical placement through two shared requests:

- `BindRoomEnvironmentSlice { session_id, slice_ref }` is membership-scoped and requires the Room owner. It reserves a headed slice for the Room and returns its canonical slice ID. Repeating the same assignment is idempotent. Assigning a second slice to the Room, assigning another Room's slice, ambiguous references, and conflicting worker references are rejected.
- `GetRoomEnvironmentSlice { session_id }` is readable by Room members. Both requests return `RoomEnvironmentSlice { binding }`; `binding` is null when unassigned, otherwise it contains `session_id`, `slice_id`, `owner_kernel_id`, and `worker_kernel_ref`. No provider account data, endpoints, or credentials are included.

The reservation is the optional `environment_session_id` in the durable slice record. Old records decode as unassigned and retain their prior JSON shape. A successful bind is committed through `slice.updated` before it is published in memory. Stop and Room deletion do not erase the physical reservation. There is no implicit reassignment or unbind request that could expose a retained browser profile to another Room.

These requests configure placement only. They do not start a container, move a controller, admit a viewer, or persist the full Environment action ledger. Binding must be consumed and revalidated by the worker/controller and secure viewer routes before multi-Room product enablement. Clients invoking placement require v282; clients using only earlier Environment controls keep their existing minimum versions. Rollback to a kernel that does not understand the reservation is not safe for multi-Room use.

Protocol v283 and relay peer v19 add `RoomBrowserController` requests for controller
acquire, tab/viewport reconciliation, and release. The home kernel resolves its
persisted Room-to-slice reservation and uses that slice's recorded relay endpoint.
The worker executes physical controller operations only. Environment lifecycle,
stable Tab identities, actor ownership, and projections remain home-kernel state.
These operations do not require an agent execution lease.

The worker must be provisioned with the home kernel ID, home encryption public
key, Room ID, and slice ID through `CHARIOX_ROOM_ENVIRONMENT_HOME_KERNEL_ID`,
`CHARIOX_ROOM_ENVIRONMENT_HOME_PUBLIC_KEY`, `CHARIOX_ROOM_ENVIRONMENT_SESSION_ID`,
and `CHARIOX_ROOM_ENVIRONMENT_SLICE_ID`. Partial or inconsistent bootstrap data
is invalid. Each request must match all four values, including the decrypted
sender key and authenticated transport peer ID. The worker must never learn
ownership from the first request or fall back to a different Room's controller.
Worker-local Room lifecycle requests cannot claim the provisioned controller;
only the authenticated home relay path may acquire, reconcile or release it.

An already-running worker without this binding rejects controller access. It
must be restarted through the provisioner after binding the Room; binding alone
does not restart running agents. Older workers reject the new request variant
and require an upgrade before this routing can be used. This checkpoint routes
startup, reconciliation, and shutdown. Protocol v284 and relay peer v20 extend
the same authenticated route with structured snapshots. The worker validates
the target/document and returns bounded physical observations; the home validates
them again and assigns Room-owned opaque element references. Home agents in a
bound Room can discover and call the existing status, find, text, and text-wait
runtime tools without running inside the slice. Tool discovery and dispatch
derive the slice from the provider run's Room, never from caller-supplied IDs.
Unbound home agents do not gain access to local screen helpers.

Protocol v285 and relay peer v21 add locator actions to the same physical route.
Home-owned element resolution, stale-reference checks, actor admission, action
serialization, and terminal history surround worker execution. The worker validates
action parameters and timeout before sending input to its controller; the home
validates the returned target/document and action kind before recording completion.
Fill payloads are excluded from request debug formatting. This is not a vault or
secret-insertion acceptance claim. Home MCP advertises click, fill and submit
alongside the read tools. The public-path routing drill observes changed page
state and the home action ledger, and verifies that human input ownership blocks
agent mutations until explicit release. Browser-tab takeover uses the same
browser-component readiness as browser actions while the desktop is starting;
desktop takeover still requires desktop readiness, and controller recovery
blocks new input admission. Navigation and the remaining tools are not yet enabled for
home agents.

Protocol v286 and relay peer v22 carry a fresh 128-bit execution identity with
each locator action and add `CancelAction` on the same bound-worker route.
Cancellation still requires the provisioned home ID/key, Room and slice tuple.
The worker tracks only live physical executions by Room and execution identity;
it does not create another action ledger or decide input ownership. A stale or
unknown identity is a no-op. The home retries cancellation with the same identity
if it races worker registration, retaining the original execution future.
Cancellation delivery bypasses the original action's slice operation guard and
supervisor lock so it can reach a busy controller. The original action keeps
its guard until its response. The controller reads `browser.cancel` alongside
its bounded serial operation queue, using the original stdio request ID.
`CancellationRequested` is only a delivery acknowledgement. Only the original
operation's `ActionCancelled` response confirms physical cancellation and lets
the home finish the action as cancelled and grant pending human ownership.
The controller checks cancellation before input and between pointer movement
and button press, while keeping the browser available for subsequent actions.

Protocol v287 and relay peer v23 distinguish graceful cancellation from a
forced physical fence. If controller cleanup does not complete inside the
combined command and action timeout, the worker kills and reaps the controller,
then reports the fence to the home. The home finishes the Action as cancelled,
starts the controller against the surviving browser, and reconciles its new
generation. Reconciliation invalidates old element references while preserving
stable Room tabs, external browser state, and the single human input owner. The
cancelled call does not return until recovery either succeeds or fails visibly;
failure leaves Browser and Browser Controller health unavailable with a
recovery diagnostic.

Protocol v288 and relay peer v24 add non-mutating locator-action receipt
recovery. The worker retains the last 256 terminal receipts in memory, keyed by
Room and execution identity. A receipt stores the terminal result and a SHA-256
request fingerprint, not the fill payload. If the encrypted terminal response
is lost, the home sends `RecoverAction` with the identical request envelope. An
identical completed request replays its receipt, and an identical in-flight
request waits for the original execution; neither sends physical input again.
Reusing an execution identity with a different target, document, node, action,
or timeout fails closed. An evicted receipt or worker restart makes recovery
return explicit loss of completion proof and never turns the recovery request
into a new physical Action. Existing clients' minimum versions remain unchanged
because this is a home-worker transport contract. The real-relay drill discards
one encrypted response after the external browser records its mutation, then
proves that the public Room tool succeeds, the Action ledger completes, and the
physical click count increases exactly once. A second fault removes the receipt
before recovery and proves a clear failure, one physical click, and subsequent
fresh-action availability.

Protocol v310 and relay peer v44 extend the same execution registry to uploads.
The authenticated agent upload path uses kernel mutation admission and records
the agent, Tab, document revision, and terminal outcome. Human ownership blocks
dispatch. Upload and RecoverUpload carry one home-generated execution ID; the
worker fingerprints the target, document, node, and file list. A duplicate or
lost-response recovery returns the original receipt without uploading again.
Missing receipts and identity reuse with different arguments fail closed.
Existing clients' minimum versions remain unchanged; workers must negotiate
the new peer version rather than silently ignoring upload cancellation.

Human takeover or Action cancellation reaches the controller through the same
CancelAction/stdio browser.cancel path as locator input. Uploads check the
AbortSignal after asynchronous preparation and immediately before sending files
to Chromium, then release any resolved object before reporting cancellation.
An acknowledgement alone does not prove physical completion or rollback. If
files were already dispatched, the final physical result remains authoritative.
A stalled controller is fenced by the existing bounded cancellation timeout
before the home releases input ownership.

Protocol v311 and relay peer v45 extend that execution registry to download
setup and permission changes. Each admitted configuration has one random
execution ID and a fingerprint binding the command kind, target, document,
permission name, and setting where applicable. RecoverDownloadConfiguration
and RecoverPermission only recover the original execution; missing receipts
or mismatched arguments never dispatch a new mutation. Workers must negotiate
the new peer version. Existing Web and TUI minimum versions are unchanged.

Configuration uses the same CancelAction/stdio browser.cancel path as uploads.
The controller checks cancellation before changing download behavior or browser
permission state. Once the CDP mutation has been dispatched, its physical
result remains authoritative; cancellation acknowledgement is not rollback.
The kernel retains the shared input reservation until terminal proof or the
existing bounded controller fence settles the execution.

Protocol v312 and relay peer v46 extend the same execution registry to tab
activation and closure, history navigation and reload, URL navigation, and
dialog replies. Human browser actions and agent actions pass their execution
ID through the shared mutation lane. RecoverLifecycle binds that ID to the
typed operation, target, document, and arguments, and only reads the original
receipt. A lost receipt cannot cause a second physical action. Cancellation
before physical dispatch settles the Action as cancelled; after dispatch the
physical result remains authoritative. Queued URL navigation keeps the Tab
selected at admission even if browser focus changes. Existing client minimum
versions remain unchanged; workers must negotiate peer v46.

Protocol v313 adds `PrepareBrowserImport`, `ApproveBrowserImport` and
`CancelBrowserImport` terminal requests. These carry consent metadata only,
never cookies. The kernel derives the initiating user from trusted local or
verified relay caller context, checks Room membership, verifies attachment
ownership and interactive capability, and requires relay client identity to
match that attachment. Consent binds the source client/key/realm, source store,
exact domain/partition selection, overwrite choice, destination Environment,
runtime generation, Tab and document revision. Approval must repeat the exact
selection while it is current; it cannot be replayed. Agents, services, peers,
unverified relay callers and automation-only attachments cannot approve imports.
Cancellation requires the owning user and Room but may follow navigation or
Environment shutdown. Pending consent expires after 120 seconds.

The response is `BrowserImportConsent` with an opaque request ID and status
`prepared`, `approved` or `cancelled`. Approval alone does not apply cookies.
Encrypted connector pairing, exclusive destination application, writer
quiescence and durable crash recovery remain required before an apply request
can be exposed. Existing Web/TUI minimum versions and relay peer version stay
unchanged; clients using these new consent requests require protocol 313.

Protocol v314 adds `ClaimBrowserImportSource` and `AuthorizeBrowserImportSource`,
each carrying `{request_id, selection}` with the same strict metadata-only
selection. Claiming consumes an approval once and returns `source_claimed`.
Authorization returns `source_authorized` only while that read remains current.
Both requests revalidate the authenticated initiating client/key/realm, Room
membership, interactive attachment ownership and destination generation/document.
The source connector must check authorization before reading cookies, between
queries and before releasing the batch. A cancelled, expired or stale read must
discard its result. Authorization does not extend the original 120-second expiry.

The reading phase owns no destination writer: cancellation removes it and expiry
allows a new request. Destination application still requires a private, separate
claim within trusted exclusive execution. Once that claim succeeds, source-read
authorization is no longer valid. There is no public apply request, cookie payload
or crash-recovery bypass in these requests. Source clients require protocol 314;
existing Web/TUI minimums and the relay peer version remain unchanged.

Protocol v315 requires live import-consent validation on transport replay. All
five browser-import requests bypass the shared command-result cache. Reusing a
command ID cannot return an earlier approval, source claim or authorization after
cancellation, expiry or destination changes. The ledger remains the authority
for one-use transitions; clients must treat a failed replay as denial, not retry
cookie reads using a previously successful response. Import clients require
protocol 315; unrelated Web/TUI and peer minimum versions are unchanged.

Protocol v316 binds all five import relay requests to the authenticated client's
sender key. After decrypting the request and before dispatch, the kernel requires
a Client identity with a future expiry and a public-key thumbprint matching the
encrypted sender key. A copied token alone cannot authorize import reads, change
consent or cancel an import. Missing identity, missing key, expired identity and
non-client subjects are denied before ledger mutation. Ordinary browser requests
retain their existing ephemeral-key behavior. Import connectors must use their
paired key throughout consent and source reads and require protocol 316; general
Web/TUI and peer minimums are unchanged.

Protocol v317 wraps the encrypted response to each of those five import requests
as `{request_nonce, response}`. The nonce is copied from the authenticated request
envelope, not its outer relay request ID or reusable command ID. Import clients
must pin the kernel sender key and compare this nonce with the exact request
attempt before accepting its response. A retry uses a fresh encryption nonce and
cannot accept an earlier attempt's response, even when its command ID is reused.
This prevents a relay from replaying or swapping old consent replies under new
outer request IDs when the client retains its paired key. Pre-317 unbound replies
must be rejected. Import clients require 317; ordinary relay replies, local IPC
response shapes, general Web/TUI minimums and relay peer version are unchanged.

Protocol v321 and relay peer v49 complete the private browser-cookie delivery
path. Protocols 319 and 320 were already assigned, so the recovery commands and
exact domain-result shape advance monotonically. A paired client sends
`{browser_import_delivery:{request_id,selection,payload_base64}}` only as the
plaintext of the existing authenticated encrypted `client_request` frame.
`payload_base64` decodes to a JSON array bounded to 512 cookies and 512 KiB. The
authenticated ingress rejects ciphertext above 768 KiB before decode and admits
at most 32 concurrent deliveries independently of connector limits.
This envelope is not a `LocalDaemonRequest`, is rejected on unencrypted/public
request paths, and requires the same live Client identity, attachment thumbprint,
sender key, realm, consent request, immutable selection, and current destination
generation/document used for the source read. Consent/source metadata requests
remain cookie-free.

The home kernel claims exclusive Environment execution and writes its durable
recovery row before routing the redacted `import_cookies` peer command. The worker
passes the payload only to its bound browser-controller process. That process
uses the encrypted mode-0600 recovery journal, quiesces cookie writers, validates
the target/document and kernel-owned scope, applies through CDP, verifies browser
readback, durably records the outcome, and removes the journal before returning
exact ordered `{domain,status,cookie_count}` entries covering every frozen
selected domain once. `imported` requires a positive count and `no_cookies`
requires zero. On controller startup/reconnect the kernel alone reacquires the
Room controller, resumes matching outcome cleanup or rolls the encrypted journal
back, and clears quarantine only after the worker verifies journal deletion.
Uncertain application retains quarantine and returns a
fixed error; it is never cached or automatically replayed. Ordinary action/event
history and diagnostics receive only command kind, IDs, byte counts, and the
bounded result, never cookie values. Workers must negotiate relay peer v49 and
delivery clients require local protocol 321. Consent-only clients may remain at
317. Kernel and Linux slice images must be deployed together for this version.

Protocol v288 also removes the worker's advisory restart result. After
a fence, the home is the only authority that starts and reconciles the
controller.

Protocol v289 and relay peer v25 route dialogs, download-directory setup,
uploads, and permission decisions through the same authenticated Room worker
controller. The home still resolves stable Tab and opaque element identities,
checks document revisions, and owns agent input admission; the worker validates
the decrypted home ID/key plus Room/slice tuple before touching the physical
browser. Dialog prompt text and upload paths are redacted from request debug
formatting. Upload path bounds are validated during relay deserialization as
well as at the home API, and controller responses never return filesystem paths.
The existing dialog runtime tool is advertised to a home agent only after this
physical route is available. The real encrypted-relay drill covers nested frame
and shadow-root references, a shadow-root click that opens a popup, stable popup
Tab reconciliation, public dialog handling, download setup, file upload,
permission changes, caller isolation for every new command, and process cleanup.
Existing clients' minimum versions remain unchanged because these are
home-worker transport additions, not new public local-daemon request shapes.

Authenticated agent download setup and permission changes also use the shared
kernel mutation queue and Action ledger. Download setup reserves the Desktop
and every current Tab because Chromium applies it browser-wide. Permission
changes reserve the Desktop and current Tabs on the selected Tab's HTTP(S)
origin. Human ownership of an affected target blocks dispatch; ownership of an
unrelated-origin Tab does not block a permission change. Before a queued change
executes, the kernel checks that its target set still matches the reservation.
A changed scope fails with an explicit refresh-and-retry error. Controller
restart recovery settles the admitted Action before reconciling the controller.
This admission change adds no serialized fields or protocol variants.

Protocol v290 and relay peer v26 route bounded browser-event polling through
the authenticated Room worker that owns the browser controller and event
journal. The worker validates generation, cursor, and batch limits before
returning strictly ordered console, network, page, target, dialog, download,
crash, and browser lifecycle events. The controller removes console arguments,
request headers and bodies, URL credentials/query/fragment data, dialog text,
and unsafe network errors before an event enters the journal. Relay diagnostics
expose event identity and data-field names but redact all event data values.
The home maps controller target IDs to kernel-owned stable Tab IDs and drops
events for targets outside that Room. Cursor catch-up and replay gaps remain
explicit, bounded outcomes rather than implicit loss. The real encrypted-relay
drill covers event routing, stable Tab projection, secret-canary exclusion,
cursor resume, caller isolation, and controller cleanup. Existing clients'
minimum versions remain unchanged because the public local-daemon request shape
does not change.

The Room runtime MCP publishes the controller-backed browser integration tools
under both their stable `chariox.*` names and the existing unqualified provider
aliases. `slice_browser_status` returns the controller's
`browser_generation`; agents pass that generation with a bounded cursor and
limit to `slice_browser_events`. A replay gap is an explicit unsuccessful tool
result whose structured payload still carries `replay_gap`, `next_cursor`, and
the current generation so the caller can refresh state instead of guessing.
`slice_browser_downloads` and `slice_browser_permission` act on the focused
stable Room Tab. `slice_browser_upload` accepts an opaque element reference and
one through twenty bounded absolute paths inside the slice. Upload paths remain
out of Debug output, relay diagnostics, and tool results. These tools are
advertised to an authenticated home agent only when its Room has a bound
long-running controller route. They have no one-shot helper fallback. This MCP
adapter added no local-daemon or relay serialization, so that checkpoint
remained at protocol v290 and relay peer v26. The encrypted home-to-worker drill invokes every tool
through the authenticated runtime MCP route and verifies stable Tab projection,
physical controller effects, path redaction, cursor resume, and cleanup.

MP-08/MP-10/MP-11, local protocol v426 adds `RoomBrowserArtifact` and the
shared `slice_browser_artifact` tool. Attached clients supply Room, attachment,
Tab and a capture/read/inspect operation; provider calls derive Room from the
authenticated run and use its focused Tab. Image/network capture requires the
observed browser generation; completed downloads additionally require an
observed GUID. Home publishes bounded operational-only artifacts with opaque
IDs, SHA-256, safe names and runtime/browser/Tab/document/viewport/observation
identity. Reads are limited to 128 KiB and verify the stored bytes and current
identity. Inspection is limited to 256 KiB; PDF extraction requires installed
`pdftotext` with child time/output/resource limits. The provider may request
native MCP image bytes from the same CDP Page capture. Unix-socket clients requesting
inline bytes receive them only when the complete encoded response fits the local
WebSocket response 1 MiB inline-image budget. Otherwise capture returns artifact metadata for existing bounded
chunk reads; the native MCP image bound remains 8 MiB. No new serialized shape
is needed for this delivery bound. Protected images are
conservatively masked in full; protected download bytes are withheld. Passive
network attachments retain actual allowlisted CDP metadata, omitting cookie,
auth and bodies. `slice_browser_upload` also accepts Room-owned opaque
`artifact_ids`; home verifies and transfers bytes through the existing upload
admission, staging and recovery path. The new controller peer Artifact variant
and opaque upload variant require relay peer protocol v73. The existing lease
admission/rebind and hosted token installation/confirmation gates reject v70
peers before these operations; image preflight requires v73 and matching runtime
source lineage. Local client protocol is v426. See
`docs/BROWSER_CONTROLLERFILES_ACCEPTANCE.md` for bounds and validation limits.

`slice_screenshot` returns inline PNG data as the standard MCP `image` content
block rather than embedding Base64 in the textual result. The companion text
and `structuredContent` retain only screenshot metadata, so provider context
does not receive a second encoded copy. Inline screenshots must have the PNG
signature and are read through a 16 MiB hard limit. Calls that request only a
path retain the existing text-only response for a provider local to its slice.
For an agent attached to a Room-owned Computer, home derives the authoritative
Room and agent from the provider run, captures through the existing authenticated
Room screenshot peer, and returns opaque artifact metadata instead of honoring
or exposing a worker path. A leased provider forwards the call worker-to-home;
home then captures and reads the bound worker artifact in ordered 128 KiB chunks,
enforces the 16 MiB inline bound before allocation, and verifies the final size,
EOF position, Base64, and SHA-256. Screenshot observation does not create a
mutating Room Action. This routing adds no new serialized peer shape because it
reuses the existing screenshot capture/chunk and runtime-tool forwarding types.
The native MCP image change corrects the implementation to the already-negotiated
MCP `2025-03-26` content model. Neither correction changes a Chariox local-daemon
or relay shape, so neither requires a Chariox protocol version bump.

Protocol v292 and relay peer v28 add the reverse worker-to-home path for Room
browser runtime MCP. A provider running on a leased slice still discovers the
normal `slice_browser_*` tools, but its worker kernel sends those calls through
the encrypted relay to the home kernel. The home kernel validates the relay
sender against the active remote-agent binding, verifies that the same worker
owns the Room's reserved slice, and performs the action under the home Room and
home agent identities. Tool arguments and results cross the encrypted wire but
their Debug representations redact URLs, selectors, fill text, and upload
paths. `slice_paste_secret` stays on its dedicated vault path and is not part of
this forwarding contract.

Relay peer v29 adds `recovery_required` to the physical Room controller
response. When a worker discovers that its controller restarted before an
operation, it returns the new controller process generation instead of only an
error string. The home finishes an admitted mutation as failed, starts
controller recovery, invalidates every old element reference, reconciles the
kernel-owned Tab registry, and restores Browser and Browser Controller health
before returning the retry error. The failed mutation is never replayed. A
caller must rediscover elements before retrying, and repeating the old opaque
reference fails locally as stale. Stable Tabs and existing input ownership are
preserved when reconciliation can prove their physical identities. This is a
home-worker transport addition, so local daemon protocol v292 and existing
client minimum versions do not change.

The previous protocol milestone routes the remaining legacy browser
compatibility tools through the authenticated Room worker. `slice_open_url`
normalizes an HTTP or HTTPS URL, submits one kernel-owned `navigate` Action for
the authenticated agent and focused stable Tab, sends one physical navigation
request, reconciles the resulting document identity, and records the terminal
Action outcome. A lost navigation response is not retried because repeating a
mutation without a durable receipt could duplicate physical work.
`slice_browser_wait_for_selector` and `slice_browser_wait_for_idle` are bounded
read operations against the same worker controller and document identity.
Navigation URLs and selector values cross the encrypted wire but remain out of
request and response Debug output. Worker deserialization and the controller
both enforce URL, selector, and timeout bounds. These old public tool names are
advertised to a home provider only after this physical route exists; slice-local
one-shot behavior remains available during migration. The real encrypted-relay
drill discovers and invokes all three tools, checks the external browser state,
stable Tab reconciliation, agent attribution, completed navigation Action,
caller isolation, redaction, and controller cleanup. Existing clients' minimum
versions remain unchanged because this is a home-worker transport change, not a
new public local-daemon request.

Cancellation during other Browser operations still requires further resiliency
validation; this is not full cancellation acceptance for every Browser and
Computer operation.

Secure viewers still require work before product enablement. Existing clients'
minimum versions remain unchanged because their public request shapes have not
changed.

The home-side public `SpawnAgent`, `SpawnAgents`, `CreateSession`, and `MoveAgentToRemote` paths reject known slices reserved for another Room with `environment_slice_access_denied`. Slice names/IDs and known worker aliases/IDs share the check. Admission also rejects shared worker identities, including collisions discovered after binding, for direct slice references as well as worker lookups. Admission holds a slice operation guard so a competing bind or lifecycle operation cannot race it; a failure releases the guard. An unassigned slice with an unambiguous worker keeps legacy behavior. This adds no serialized request/response fields and does not replace worker-side authorization or viewer-token validation.

`SpawnAgent`, successful `SpawnAgents` batches, and `CreateSession` retain the canonical slice identity from admission through worktree-scope validation and attachment, including when the caller supplies a known worker alias or ID instead of `slice_ref`. Session creation also applies the same slice worker-readiness check to aliases and explicit slice references. Mixed batches preserve local target slots and share one guard across aliases of the same slice. Public deletion releases worker execution before deleting the shared home-agent record once and detaching it from its recorded slices. This checkpoint does not enable multi-Room browser execution.

If a later spawn fails in a worker-backed batch, the home rolls back successfully created agents through the same deletion path before returning the original error. Admission guards remain held during rollback. If cleanup fails, the home retains the agent, records its canonical slice attachment, and returns a cleanup-retry error naming the affected agent. The live regression covers a worker worktree-placement failure after the first successful spawn; transport loss during rollback, persistence-write failure and restoration of prior focus require additional drills.

If worker cleanup cannot be confirmed, public deletion returns an explicit cleanup-retry error and retains the home agent and slice membership. An unreachable worker is not evidence that its agent stopped; deletion must not silently forget a potentially live execution. Reconciliation after a worker loses its lease state, and retries after partial worker cleanup, require separate failure-path validation.

Worker cleanup uses the relay URL and token retained in the remote execution binding, including a slice-private relay distinct from the home's default relay. The local live drill uses separate relay servers and tokens to verify creation and deletion without relying on the worker being visible on the home relay.

The worker remembers its last 256 completed leased-agent deletions and 256 completed execution-lease deletions by ID so repeated `DestroyLeasedAgent` and `DestroyExecutionLease` requests can return the same encrypted acknowledgements after response loss. Both use one retention policy and do not retain deleted prompt history. Unknown IDs, evicted receipts and worker restarts still fail closed; a missing record alone does not prove deletion. The real-relay drills cover response loss at each phase, followed by successful public deletion and slice detachment. Restart reconciliation remains separate validation work.

`DestroyExecutionLease` also cleans up agents still owned by that lease through the existing leased-agent deletion path before removing the lease. Other leases may share the hidden worker Room and must remain usable. The real-relay regression launches three synthetic managed provider processes across two leases in one backing Room, releases the two-agent lease, verifies its processes stop, and sends input to the surviving lease's provider before final cleanup. This is local worker lifecycle evidence, not validation of real provider execution or worker-restart reconciliation. Error handling inside individual agent teardown still requires failure-path validation.

The internal cleanup error retains its source rather than converting every cause into a transport failure. Relay errors preserve the source's existing code and retryability while adding the retained-agent explanation. Admission cardinality failures are internal invariant errors, not retryable transport failures. These internal Rust error types add no serialized request, response or event fields.

A full Environment snapshot carries at least:

- `session_id`
- `environment_id`
- `runtime_generation`
- lifecycle and health state
- current saved-state generation when present
- Browser Controller, browser, desktop, and streamer health
- canonical viewport dimensions, scale, revision, and current owner
- ordered Room-visible tabs and the focused Tab
- present Actors and current input ownership
- pending human takeovers and the active Actions blocking them
- active and recently terminal Actions
- snapshot event cursor

Health details may name a failed managed process and a safe diagnostic code. They must not contain environment variables, command lines with credentials, browser data, page content, clipboard content, or provider payloads.

### Tab and document identity

A Tab projection carries:

- `tab_id`
- optional controller-local target metadata restricted to diagnostics
- URL, title, lifecycle, and focus state
- `document_revision`
- last activity Actor and timestamp
- structured observation availability

An element reference is opaque to clients. Its validation scope includes `environment_id`, `runtime_generation`, `tab_id`, and `document_revision`. An action using a stale reference fails with `stale_element_reference` and returns enough metadata to request a fresh observation. It must not retarget by text, selector, index, or coordinates without a new explicit Action.

### Actor and presence projection

An Actor projection carries:

- `actor_id`
- kind, either `human` or `agent`
- safe display label and stable presentation color
- presence state
- current observed mode when useful
- owned input targets
- active Action IDs

Attachment identity and Actor identity are distinct. A human may reconnect through another Attachment and retain the same Actor identity. An agent may change provider runs without becoming another Actor. Presence never grants permission or input ownership.

Kernel-derived human Actor IDs use `user:<user_id>` and kernel-derived agent Actor IDs use `agent:<agent_id>`. Human labels use the kernel-safe `Local user` or `Room member` fallback until an authenticated profile projection supplies a display name; raw user IDs do not become labels. Multiple live Attachments for one user project as one present human Actor. Active session agents project as present agent Actors; when the final user Attachment leaves or an agent is removed, the Actor remains in the snapshot as `disconnected` so event and Action history keep stable attribution. Agent aliases update only the safe display label, never Actor identity.

### Action envelope

Every Browser and Computer Action uses one kernel-owned envelope:

- `action_id`
- a stable kernel-assigned sequence number
- optional idempotency key
- `session_id`, `environment_id`, and `runtime_generation`
- `actor_id`
- mode, either `browser` or `computer`
- Action kind and redacted arguments
- target kind and target identity
- optional `tab_id`, `document_revision`, or viewport revision precondition
- queued, started, and terminal timestamps
- state, one of `queued`, `running`, `completed`, `failed`, or `cancelled`
- whether controller cancellation has been requested while the Action remains non-terminal
- redacted outcome or structured failure

Action acceptance validates Room membership, Environment generation, capability grant, target existence, preconditions, ownership, and queue capacity before execution. The kernel assigns order. Provider tool completion, a browser event, or a returned screenshot does not by itself prove Action completion; the Action ledger does.

Vault-backed input carries a credential reference and expected-target policy in the Action envelope. The resolved value travels only through the existing scoped secret-delivery path to the approved local input target. Keyboard text, clipboard content, and resolved secret values are never copied into Action history.

### Input targets and concurrency

Input target kinds are:

- `browser_tab`, identified by `tab_id`
- `desktop`, identified by `environment_id`

Observations do not reserve a mutation target. Their results carry the generation and revision observed so callers can detect staleness.

A structured browser mutation reserves its Tab. A Computer mutation reserves the desktop. If that mutation can affect the focused browser Tab, the kernel also reserves that Tab. A browser mutation that opens, closes, or focuses Tabs reserves the desktop and every affected Tab. Other mutations on separate Tabs may proceed concurrently. The kernel rejects or queues an Action when its required target is reserved; clients never implement their own lock queue.

The initial queue outcomes are:

- `accepted`, with the Action already running
- `queued`, with stable queue position or ordering metadata
- `rejected_busy`, when policy does not queue the Action
- `rejected_saturated`, when bounded queue capacity is reached
- `rejected_takeover`, when a human owns the target

Queue and reservation waits have bounded deadlines. Cancellation and process loss must release every target reservation.

### Human takeover

Takeover requests identify the Room and input target. The kernel derives the human Actor from the authenticated session caller; clients cannot claim another Actor identity. When no agent Action reserves the target, the response is `granted` and its authoritative snapshot shows the human owner. When an active agent Action blocks takeover, the response is `cancellation_required`; its snapshot projects the pending human Actor and blocking Action IDs, and each blocking Action projects `cancellation_requested` until the controller reports a terminal state. Takeover cancels queued Actions on the target from agents and other humans, while preserving queued Actions from the new owner. The first accepted cancellation cause wins: an explicit request followed by takeover records `requested`, while takeover followed by an explicit request records `human_takeover`. A later response may report `granted` only after every blocking Action has reached `cancelled`, `failed`, or `completed` and the target belongs to the human Actor. A queued Action from the new human owner starts as soon as the blocking Action is terminal; takeover ownership must not block that same Actor's queued work.

Takeover emits ordered Action and ownership events. Every attached client projects the same transition. A takeover request is idempotent for the same Actor and target. A conflicting human request follows Room permission policy rather than last-writer-wins behavior.

Explicit Action cancellation carries only the Room and Action IDs. The kernel derives the caller's Actor. An Actor may cancel its own work; a human may cancel an agent Action only while owning or awaiting takeover of at least one affected input target. Repeated cancellation is idempotent. Cancelling queued work may promote the next eligible Action, while cancelling running work only requests controller cancellation and retains all reservations until a terminal result arrives.

Authenticated cancellation derives readiness from the recorded Action's mode,
using the same browser-component readiness as action admission and takeover.
It does not require the desktop to finish starting before accepting cancellation
of an admitted browser Action. Actor and target-ownership checks still apply.
The relay drill covers a pending human owner cancelling while a second Action
is queued; physical interruption of running input remains separate validation.

Release is explicit. Disconnect may start a bounded expiry policy, but reconnect during that interval retains ownership. Expiry emits an ownership event and leaves the target unowned. It never assigns an agent automatically.

### Viewport contract

The canonical viewport carries:

- CSS width and height
- device scale factor
- desktop pixel width and height
- revision
- owner Actor when a user input owner controls resize

Clients submit viewport requests with the revision they observed. The kernel accepts one transition or rejects it as stale, unauthorized, unsupported, or unsafe. When the desktop already has an input owner, only that Actor may change the canonical viewport. An accepted response is complete only when browser layout, desktop resolution, streamer dimensions, screenshot coordinates, and input coordinates agree on the new revision.

The managed Linux headed image uses Xorg dummy modes for physical resize. Its pinned H264 path supports even desktop-pixel dimensions from 64 through 4096 on each axis; unsupported physical sizes are refused before the canonical revision changes. CSS dimensions remain independent (for example, CSS width 393 can use an even physical width). The kernel verifies physical and capture/framebuffer geometry before committing the candidate revision; a failed apply restores the previous display without restarting Chrome. A failed rollback marks the Browser and Room degraded.

This behavior requires the updated host kernel, compatible worker kernel, and managed Linux image together. Existing saved images using Xvfb retain their current physical size and allow CSS-only reconciliation through support overlays; physical-size changes are refused. They require the updated image for physical resizing. Generic local/Mac CDP and headless controllers do not require Linux display tooling. The explicit noVNC rollback backend verifies an existing RFB connection receives DesktopSize after resize; it does not rely only on a new viewer's initial geometry.

Viewer-only scaling is local presentation state and does not change the canonical viewport.

Pointer presence uses desktop-pixel coordinates from the canonical viewport. Each pointer carries one kernel-derived Actor ID and the viewport revision that makes its coordinates meaningful. Each Actor has one stable closed-enum presentation color derived from the Actor ID. Clients map that semantic color to their palette. They do not send CSS colors or choose another Actor's identity.

### Planned requests

The smallest request set is:

- `environment.state.get` (serialized in local daemon protocol v269)
- `environment.start` (serialized in local daemon protocol v270)
- `environment.stop` (serialized in local daemon protocol v270)
- `environment.retry` (serialized in local daemon protocol v270)
- `environment.viewport.update` (serialized in local daemon protocol v271)
- `environment.pointer.update` (serialized in local daemon protocol v295)
- `environment.screenshot.capture` and `environment.screenshot.read` (serialized in local daemon protocol v296)
- `environment.input.takeover` (serialized in local daemon protocol v272)
- `environment.input.release` (serialized in local daemon protocol v273)
- `environment.events.get` (serialized in local daemon protocol v275)
- `environment.action.submit` (human pointer clicks serialized in local daemon protocol v294; complete human mouse and keyboard input in v302; clipboard writes in v303)
- `environment.clipboard.read` (serialized in local daemon protocol v303)
- `environment.action.cancel` (serialized in local daemon protocol v277)
- `environment.history.list` (serialized in local daemon protocol v279)

Mutating Browser and Computer tools submit through `environment.action.submit`; they do not add provider-specific action request types. Human clipboard reads use the dedicated observation above. Existing public runtime MCP tool names may remain as adapters over these kernel-owned requests.

Slice save, restore, reset, and backup remain the existing slice lifecycle requests. Their Environment effects appear through Environment lifecycle and generation events instead of a parallel save authority.

### Planned events

The smallest planned pushed-event set is:

- `environment_snapshot`
- `environment_lifecycle_changed`
- `environment_health_changed`
- `environment_tabs_changed`
- `environment_viewport_changed`
- `environment_presence_changed`
- `environment_pointers_changed` (serialized as `PointersChanged` in local daemon protocol v295)
- `environment_input_ownership_changed`
- `environment_action_changed`

Each event carries `session_id`, `environment_id`, `runtime_generation`, and the normal monotonic kernel `event_id`. Structural deltas carry a base revision. A mismatched base revision or replay gap forces a fresh Environment snapshot.

### Recovery and history

Action history is kernel-owned and append-only. History entries use the Action envelope plus safe diagnostic and artifact references. Raw display frames, screenshots, DOM snapshots, network bodies, clipboard values, and secrets are not embedded in the ledger. Their bounded artifacts follow Room permissions and retention policy.

The Milestone 1 implementation retains complete Action history and idempotency records in memory so snapshot compaction cannot make a completed physical mutation repeatable. This is not the production retention implementation. Before the local persistence gate closes, the kernel must append these records to `OperationalHistoryStore`, retain only a bounded hot ledger in the Environment, and prove that paging and idempotent replay cross the hot-store boundary without repeating an Action. A lossy in-memory cap is forbidden because evicting an idempotency record could turn a response-loss retry into a second physical mutation.

After reconnect, a client resumes from its last kernel event cursor. Replay preserves Action order and terminal state. After a replay gap, the client discards optimistic Actions and applies one full snapshot. It must not resubmit an Action unless the kernel reports that the original idempotency key is unknown or retryable.

Process recovery follows these rules:

- completed Actions are never repeated
- queued Actions remain ordered only when their preconditions and target generation still hold
- a running Action without durable completion proof becomes failed or cancelled
- stale element references fail and require rediscovery
- controller or browser recovery must not create duplicate Tabs
- streamer recovery does not change Environment, Tab, Action, or input ownership identity
- worker or kernel recovery reconciles ownership before admitting new mutations

### Compatibility policy

Protocol v268 clients know slice display endpoints and one-shot browser/computer tools but do not know the shared Environment contract. Protocol v269 clients may read the complete Environment snapshot. Protocol v270 clients may also request start, stop, and retry through the kernel-owned lifecycle lane. Protocol v271 clients may update the canonical viewport. Protocol v272 clients may request authenticated human takeover and observe pending takeover state. Protocol v273 clients may explicitly release their input target. Protocol v274 clients understand stable Action sequence numbers and queued Actions. Protocol v275 clients may replay bounded ordered Environment events or recover from a gap with an authoritative snapshot. Protocol v276 clients can distinguish a still-running Action whose controller cancellation has been requested. Protocol v277 clients may request authenticated Action cancellation. Protocol v278 clients can render the Action timeline and redacted terminal outcome without inferring completion from a controller response. Protocol v279 clients may page redacted Action history independently of the bounded hot snapshot. Protocol v294 clients may submit an attributed human pointer click after taking explicit desktop input ownership. The request carries the runtime generation, viewport revision, an opaque idempotency key, coordinates, button, and click count, but never accepts a caller-supplied Actor identity. Protocol v302 clients may submit the complete human mouse and keyboard input set with the validation and redaction rules above. Protocol v303 clients may write and read the human clipboard contract. During migration:

Protocol v295 clients may render Actor colors and pointer presence and may publish or clear their authenticated pointer without gaining input ownership.

- the kernel keeps the old tool names behind a compatibility adapter
- compatibility calls still enter the kernel-owned Action path once it exists
- an old client may observe the display but cannot claim human takeover or canonical viewport ownership
- the kernel rejects unsafe concurrent legacy mutations instead of allowing split authority
- unknown Environment events remain ignorable only when the client's behavior stays safe
- a client that needs takeover, Action history, stable Tabs, or canonical viewport requires the new minimum protocol version

No minimum version changes for clients that do not use these Environment controls. A released client that invokes `environment.start`, `environment.stop`, or `environment.retry` must require protocol v270 or newer; one that updates the canonical viewport must require v271 or newer; one that requests or depends on human takeover state must require v272 or newer; one that releases input must require v273 or newer; one that renders Action ordering or queue state must require v274 or newer; one that replays Environment events must require v275 or newer; one that renders active cancellation state must require v276 or newer; one that cancels Actions must require v277 or newer; one that renders Action timing or terminal outcomes must require v278 or newer; one that lists Action history must require v279 or newer; one that submits human pointer clicks must require v294 or newer; one that renders or publishes pointer presence must require v295 or newer; one that captures a Room screenshot or reads its chunks must require v296 or newer; one that submits human pointer movement, drag, scroll, text, or key input must require v302 or newer; one that writes or reads the human clipboard contract must require v303 or newer.

## 4.1.0 UI Surfaces (protocol 1025)

A person's shell tab offers its UI to agents (Apps v2 view actions, carried to the person's client). The relay peer
protocol is unchanged: a leased agent's UI call runs on its home kernel, which holds the person's links.

```
Subscribe { session_id: "__ui_surface__", attachment_id: "__ui_surface__", subscription_scope: "ui_surface", heartbeat_interval_ms? }
Request  RegisterUiSurface { subscription_request_id, name, kind: "desktop"|"phone"|"tablet",
                             registrations: [UiActionDeclaration], state: Object,
                             resume_surface_id? }                                    -> UiSurfaceRegistered { surface_id }
Request  UpdateUiState { surface_id, revision: u64, state: Object }                  -> UiStateUpdated { revision }
Request  AnswerUiAction { call_id, ok: bool, value?, code?, message? }               -> UiActionAnswered { call_id }
Request  UnregisterUiSurface { surface_id }                                          -> UiSurfaceUnregistered { surface_id }
Event    ui_action_requested { surface_id, call_id, agent: { id, name, colour }, action, input, deadline_ms }
Event    ui_action_cancelled { surface_id, call_id, code }                           // CANCELLED | deadline
```

- Relay only, like `kernel_resources`: a direct socket refuses the scope and the four requests with `ui_surface_relay_only`.
- The surface is bound to the named subscription; a new registration on it replaces the surface. Unsubscribe ends the
  surface at once. A call in flight on a surface that ends fails `UI_CLIENT_GONE` and is never sent again.
- When the link drops, the surface and its open calls stay for 3 seconds (protocol 1078). In that time the same client can
  register on a new subscription with `resume_surface_id`: it gets the same `surface_id` back, the open calls go on, and
  cancellations from the time without a link are sent. The registration raises the state's `revision` by one on both
  sides. An unknown or ended `resume_surface_id` registers a new surface; one of another client is refused
  `ui_surface_not_yours`.
- Registrations are checked against the compiled `apps/kernel/src/runtime/ui_surface/shell-ui-actions.json` with
  `check_registration` (`ui_action_mismatch`). State is at most 64 KiB, an answer at most 256 KiB.
- protocol 1099: `room.job` takes `show_in_machines` and `stop` only. Moving a waiting command to a paid machine is the
  person's click (`machine.acquire`, person-only): the kernel refuses `run_remotely` from an agent as `person_only` and names
  `chariox.machines.acquire`, where the owner's card or no-ask limits decide.
- The subscription belongs to the person client that opened it (its authenticated identity and subscription key);
  Register, UpdateUiState, AnswerUiAction and UnregisterUiSurface from any other client are refused `ui_surface_not_yours`.
- The surface's client is the requester's authenticated identity (`KernelCaller.client_id`). A person relay connection's
  `SubmitPrompt`/`SubmitPrompts` records that identity for the prompt's attachment, which is the origin the turn's UI tools use.
  Only relay clients hold surfaces, so a prompt from the local TUI or CLI records none.
- Runtime tools `chariox.ui_clients`, `ui_state`, `ui_catalog`, `ui_invoke`, `ui_point`, `ui_highlight`. Target: named
  (`client`, `name`, `kind`, each tab matched on both name and kind), else the origin client, else the only open client;
  `UI_CLIENT_NOT_OPEN`, `AMBIGUOUS_CLIENT`. A turn lists, reads and drives only the surfaces of one person (the surface's
  `KernelCaller.user_id`): its origin's person, or with no origin the Room's owner (the enrolled owner and `local` are one).
  One queue per surface, a 20 s deadline counted from the call (queue wait included), the agent's Stop withdraws the
  call (`CANCELLED`), and an answer that arrives with the deadline or the Stop wins. Acting tools need a turn (`no_active_turn`). Focused check:
  `cargo test -p chariox-kernel --lib -- ui_surface ui_agent`.

## 4.1.1 Kernel Resource Subscription

Status: protocol 1015 adds `pane_feed` (section 3.3.2.1). Protocol 1006 serves `vault_status`, `vault_entries`, `provider_accounts`
and `app_installations` (Cloud `docs/CLIENT_DATA_PLANE.md` section 6); the other
resources listed below, `changes`, multi-part snapshots and the conditional
`AttachSessionView` are not implemented yet. The relay peer protocol is unchanged
because the relay forwards `subscription_scope` as an opaque string.

What 1006 implements:

- The subscription is served over both the relay and local sockets (under the caller's
  own authority: terminal token, active access grant, or owner's agent reach). Sending
  `WatchKernelResources` without an active matching `kernel_resources` subscription is
  refused with `kernel_resources_subscription_required`.
- `subscription_request_id` is the relay subscription id. A browser signs each
  subscription with its own key and its requests with another, so the kernel finds
  the subscription by this id; every watch is read as the sender of the watch set.
- Each watch is read with the request it replaces (`GetCredentialVaultStatus`,
  `ListCredentials`, `ListProviderAccountProfiles`, `ListAppInstallations` with every
  page) through the router, as that caller: the same collaborator gate and capability
  checks apply, and a refused read is listed in `refused`. `data` is the fields of
  that request's response, except `last_validated_at_ms` of each provider account:
  every account check (each kernel start runs one) moves it and no client draws it,
  so a client's remembered accounts are answered `unchanged` after a restart.
- Answers to a new watch may arrive before or after `KernelResourcesWatched`.
- A request that changes Vault entries, the Vault lock, provider accounts or App
  installations signals the feed, which reads every watched resource again and sends
  a snapshot only when its revision changed. An unlocked Vault is read again when its
  lease ends. Changes no request makes (a login finishing in the provider's CLI) are
  read within 10 s.
- A re-subscribe starts the feed over: the client sends its watch set again after the
  transport reports `transport_resumed` for `__kernel_resources__`.

One generic contract replaces request/response polling for every value a client
shows: the client says which resources it shows and the revision it holds; the
kernel answers each with `unchanged`, `changes` (since that revision) or
`snapshot`, then pushes the same for every later change until the client stops
watching.

Frames:

```text
Subscribe { request_id, session_id: "__kernel_resources__", attachment_id,
            subscription_scope: "kernel_resources", heartbeat_interval_ms? }

Request  WatchKernelResources {
           subscription_request_id: String,
           watches: [ { resource: String, params: Object, known_revision: String? } ]
         }                                  // replaces the whole watch set
Response KernelResourcesWatched { refused: [ { resource, params, code, message } ] }

Event    KernelResourceChanged {           // wire name kernel_resource_changed
           resource, params, revision: String,
           body: { "unchanged": {} }
               | { "snapshot": { data } }
               | { "changes": { base_revision, changes: [..] } }
         }
```

Rules:

- The scope and sentinel session id follow `room_list`
  (`ROOM_LIST_SUBSCRIPTION_SCOPE`); heartbeat and reconnect are the
  subscription's own.
- Every newly watched key gets one answer right after `KernelResourcesWatched`, then
  one event per change, in order per key. `changes` is sent only when the kernel
  can produce it from the client's revision; otherwise `snapshot`. A client that
  cannot apply `changes` re-watches the key with `known_revision: null`.
- The owner's `incoming_call` and `call_hand_over` interactions (local 1040) carry
  `call: { number, contact_name, machine_id, machine_name }`. All four are strings.
  Local 1066: `call.agent_unavailable: { reason, remedy? }` on a ringing card says why the call agent is not offered
  (`agent_answers` and the typed reply are absent then); `remedy` is the settings page that helps:
  `wifi | call_agent | accounts`. The card changes in place while it rings. `CallAgentState.unavailable` carries the
  same `remedy`, and while a call takes away the phone's internet the agent is `unavailable`, `hand_to_agent` is
  refused with `call_agent_unavailable`, and the person keeps the call.
  Local 1075: an agent gets the words of a call only when the person's own message started its turn or
  came into it. The person is the owner of the phone's kernel: a message that a guest of the Room wrote or
  changed is not theirs, and a turn that a guest began or wrote in has no words, also when the owner wrote in
  it. A message of an agent that a guest owns, or sent from a turn a guest wrote in, counts as the guest's from the
  moment the turn gets or reads it, and so does a message from another machine, which does not say who asked for
  it; only a phone's own fixed sentence that a requested call ended is nobody's message. What an agent sends with a kernel request counts the same way. An agent started in a turn a guest wrote in,
  alone, in a batch, by a workflow or as a fork, stays the guest's for its whole life (`works_for_a_guest` on the agent, only
  when true). A task with such a turn stays the guest's too (`for_a_guest` in `agent_work`, only when true): its later
  turns, after a wait, a question, a usage limit or in a fresh agent, count as written by the guest. What a turn was
  given before stays given. Otherwise
  `read` answers `call_text_not_asked` and `history` leaves the words out. While the phone is locked an agent's
  `read` and `history` answer `call_text_locked`. An agent outside Chariox gets no words at all: `read` answers
  `call_text_only_in_chariox`. The same agent's `person_inbox` says that a call took place, without
  the summary. A forwarded `Call` or Inbox request says that the person asked in the optional
  `on_behalf_of.person_asked`, sent only to a kernel that advertises `person_asked_v1`; absent means not asked.
  The agent that sent a `request_call` may `read` that one call once it ended, without the person asking again and
  under the same lock, but not in a turn that a guest wrote in; for a call on another kernel its own kernel refuses that
  read before it is sent. The kernel goes by who sent the request, not by its `requester`, and forgets it when it restarts.
  The message to `requester` says how the call ended and nothing of what was said.
  Local 1077: `Call` with `command: { op: "delete", call_id }` deletes one ended call: its entry, its text and its
  notices. The answer is `{ event: "deleted", call_id }`, also when the call was deleted before. An open call answers
  `call_still_open`. An agent may send it in a turn that the person's message began; otherwise it gets
  `call_delete_not_asked`, while the phone is locked `call_text_locked`, and outside Chariox
  `call_delete_only_in_chariox`.
  `CallServiceStatus.deleted_calls` counts the deletions (absent while there are none); a client that shows the
  call list reads it again when the number changes.
  Local 1081: once the phone's Vault was open, the words of a call (its text, the summary, the instruction and what
  the person told the agent) are kept locked, and read only while the Vault is open. A call whose words are missing
  for that reason carries `text_locked`: `vault` while the Vault is closed, `other_vault` when they were locked with a
  Vault this kernel no longer has. `CallServiceStatus.texts_locked` is true while the closed Vault hides kept texts;
  a client that shows a call reads it again when it changes. A summary in the Inbox says instead of its words how
  to read them.
  A text message is locked the same way once it was read (`mark_read`), or at once when it was sent. An unread one
  stays readable, also while the Vault is closed. A locked `SmsMessageRecord` has an empty `body` and `text_locked`;
  its `SmsThreadSummary` has an empty `last_message_preview` and `text_locked` when that text is the newest. A client
  never sends an empty body again. `messages` changes when the Vault opens.
  Local 1100: `CallPolicy` drops `outbound_requires_confirmation` and `outbound_allowed_numbers`. An agent dials
  when the person asks without a confirmation card and without checking `blocked_numbers` (which apply to incoming
  calls only; emergency numbers remain refused).
  A withheld number, missing contact name or unavailable machine name is `null`.
  The title gives the caller's name, number or “Unknown caller”. A viewer on
  another machine can add the phone's name once.
- During an active call the owner can send `Call` with
  `command: { op: "send_dtmf", call_id, tones }` (local 1040). The string
  contains 1 to 64 keys from `0–9`, `A–D`, `*` and `#`. The reply is the
  usual call detail. Tones stay out of the call history and feed.
  Unknown call actions return `call_unsupported_operation`.
- On the owner's `calls` watch (local 1040), the initial snapshot includes the
  transcript so far. Subsequent snapshots also deliver each new spoken line
  as `{ "event": "call_transcript", "call_id": "...", "line": { "seq": 1,
  "at_ms": 123, "speaker": "caller", "text": "Hello", "final": true } }`.
  The speaker is `caller` or `agent`. Notes and instructions keep their sequence
  numbers in the snapshot and do not generate speech events.
- Revisions are opaque content hashes of the public projection (the
  `ClientCatalogRevisions` approach), so they survive a kernel restart.
- Each watch is authorised like the request it replaces; a refused key is listed in
  `refused` and never answered with an empty snapshot.
- A frame is at most 1 MiB. A larger resource with a cursor pages with it and
  sends `changes`. A larger resource without one (`provider_catalog`,
  `provider_commands`, `terminal_commands`) is sent as parts of one snapshot,
  `snapshot: { chunk, part: { index, count } }`: the kernel serialises the whole projection once to JSON and cuts the bytes into chunks (on UTF-8 boundaries) sized so that each complete encoded event, envelope (`resource`, `params`, `revision`, `part`) plus the chunk as an escaped JSON string, stays within the 1 MiB frame; the kernel measures the encoded event, not the raw chunk, and the multi-part test includes a quote- and backslash-heavy catalog at the boundary; the client joins the chunks in order and parses the complete projection, so any shape (objects, maps, a provider whose `models` alone exceeds 1 MiB) is reconstructed exactly. Every part carries the same `revision` and comes from one
  materialised snapshot; if the resource changes mid-send the kernel abandons the
  send and restarts with the new revision. A client commits only when it holds
  all `count` parts of one revision.
- Only public projections travel: never secret values, tokens or credentials.

Resources (v1): `vault_status`, `vault_entries`, `provider_accounts`,
`provider_catalog`, `provider_commands`, `terminal_commands`, `app_installations`,
`user_app_views`, `extensions`, `notification_sources`, `session_processes`,
`room_terminals`, `slices`, `user_config`, `dictation_status`,
`project_environment`, `person_inbox`, `person_doc` (section "The person document"), `calls` (the phone's
modem and open calls, `Call` `status`; docs/VOICE.md) `pane_feed`
(`{ session_id, agent_id }`, section 3.3.2.1), `device_areas` and `device_area` (`{ area }`,
protocol 1034, below). `provider_catalog` and `provider_commands` take the
scope params `{ provider?, account_profiles?, execution_location? }` of
`GetProviderCatalog`; the params are part of the watch key and of the revision; later `room_list`, which replaces the
`room_list` scope and its `room_list_changed` /
`room_list_rows_changed` events. The feed also replaces `client_catalog_changed`
with the conditional `GetClientCatalogSnapshot.known`, `provider_catalog_changed`,
`slices_changed` and the `SubscribeUserAppViews` long poll; each replaced event or
request is removed in the change that moves its resource.

`AttachSessionView` gains `known_revision`; a match answers the history as
`unchanged`. The revision identifies the projection the attach returns, not the
Room: the history outline covers one group of six agents chosen by
`preferred_agent_id` (or the focused agent) and the effective
`latest_prompt_count` (`runtime/router/session_view.rs`). The kernel hashes the
public history revision, the state event id, the selected agent group ids and the
turn count for the caller, so a client holding another group or turn count, or no
history (`known_revision: null`), gets the full history. Live Room events stay on
the session subscription with `resume_from_event_id`.

### Owner Web view

The authenticated owner terminal watches the `owner_view` kernel resource to show
the names of agents who are watching. The browser publishes the visible Navigator
and Settings labels over its encrypted kernel connection after drawing the
indicator. The kernel accepts publications for the current viewer generation
from one tab, which the browser can resume after a reload. When the watched tab
closes (its `owner_view` resource feed disconnects, either as the last owner
feed or without reconfirming when another owner tab stays open), the kernel
releases the tab binding and clears stale presentation data while keeping the
watching agents attached so another owner tab can take over sharing without
agents re-watching. Its status projection carries watcher names and the tab
identity. The presentation itself is kept in memory.

An authenticated provider agent uses `chariox.owner_view` with `watch`, `read`,
or `leave`. The kernel checks that the agent and its Room belong to the enrolled
owner. The response contains the presentation and its publication time. The
owner terminal's `end` operation revokes the agent's grant in the kernel's
durable state. The agent's request vocabulary supports observation and detach.
The relay carries encrypted messages as it does for other kernel resources.

Local 1016 (additive): while an agent watches, the owner tab also publishes
`browser`, what its viewer delivers for each Room Browser pane it shows:
frames/s received, painted (video plus region video), dropped and mirrored
still updates, the pane's paint mode, input-to-paint (p50/max) for the owner's
own pointer and key input on that pane, the connection path (`direct`, `relay`,
`blocked`, `down`, `none`), and the viewer (`owner_tab` or `headless`, and its
device pixel ratio). The tab counts the viewer's existing display timing
events; nothing new is measured on the kernel. An agent's `read` with
`snapshot: true` raises `snapshot_wanted` on the status feed; the owner tab
answers the newest request with one JPEG of at most 512 KiB, from the pane's
video canvas (`viewer_canvas`) or the page picture it holds for a mirrored page
(`document_picture`), with the region videos it presents drawn at their places
(`region_video`). The read returns the latest picture as an image. The
vocabulary stays `watch`, `read` and `leave`; any other field or operation is
refused and logged.

## 4.2 Planned Command-Dispatch Surface

The current local API baseline does not yet expose slash-command discovery/invocation, but the protocol should reserve room for it.

Planned request types:

- `command.list`
- `command.invoke`
- `agent.command.list`
- `agent.command.invoke`
- `provider.auth.status.get`
- `provider.event.subscribe`
- `extension.install`
- `extension.list`
- `extension.bind`
- `extension.unbind`
- `mcp.runtime.list`

Planned command metadata fields:

- `command_path`
- `description`
- `source` (`builtin` | `custom` | `best_effort_catalog`)
- `provider`
- `provider_version`
- `catalog_version`
- optional `warning`

OpenCode adapter metadata additions:

- optional `provider_session_id`
- optional `provider_event_capabilities`
- optional `provider_command_source` (`catalog` | `provider_api` | `custom_files` | `merged`)

Planned provider auth status fields:

- `provider`
- `account_profile`
- `auth_state` (`authenticated` | `not_logged_in` | `expired` | `unknown` | `provider_not_installed`)
- optional `login_hint`
- optional `detected_version`

Current kernel-client metadata fields:

- `member_role` (`client`)
- `connection_mode` (`local_direct` | `relayed`)
- `protocol_version`
- optional `resume_from_event_id`

Deferred agent-endpoint note:

- OpenCode remains adapter-owned and continues to use native local HTTP control plus SSE events
- managed vs external OpenCode endpoint binding is the current agent-endpoint abstraction boundary in code
- a generic WebSocket transport for agent endpoints is explicitly deferred until after Chariox has integrated more than one agent family and can derive a better common denominator from real integrations

Planned extension metadata fields:

- `extension_id`
- `type` (`skill` | `mcp_server` | `command_pack` | `instruction_pack` | `hook`)
- `source`
- `version`
- `provider_support`
- `visibility_policy`
- `install_state`

## 5. Control Operations

## 4.3 Workflow Message and Endpoint Direction

The workflow model should use a minimal, general message envelope rather than predefined domain-specific fields.

Logical workflow message fields:

- `message`
- `recipients`
- `artifacts`

Rules:

- the workflow graph defines which recipients are valid from a given sender
- artifacts are intentionally open-ended
- the kernel validates message structure and routing before delivery
- each sender may emit at most one message per recipient in a single turn

Workflow endpoint direction:

- a workspace may contain multiple workflow definitions
- each workflow definition may expose multiple logical endpoints
- each workflow endpoint maps to one entry node in that workflow
- an endpoint may be invoked by a terminal user or by an external published API
- once accepted by the kernel, the workflow should treat the resulting input message the same way regardless of source
- disconnected subgraphs are allowed; a subgraph is reachable only if some endpoint points into it

Workflow trigger and deployment direction:

- HTTP, schedule, and event-notification triggers created on the current kernel
  (an event-notification trigger is an `event_based` publication that App
  automations target; protocol 365) remain attached to the editable source workflow and its source session
- accepting a trigger invocation MUST enqueue it through the workflow endpoint's
  normal queue path; it MUST NOT create a hidden session, cloned agents, or a
  separate queue namespace
- workflows in one session run independently. Prompts and handoffs are scheduled
  per agent, so unrelated agents may execute concurrently while work targeting a
  busy shared agent queues durably with its workflow, run, node, edge, and
  occurrence identity preserved
- an endpoint may maintain a bounded pool of runtime instances. It reuses an idle
  instance before cloning another, and every clone preserves the source agents'
  execution configuration and extension grants without copying active runs,
  transcripts, or credentials
- a local HTTP gateway is an ingress process for a source workflow trigger. It
  resolves the current publication definition from the kernel for each request
  and invokes the existing source session; starting the gateway does not export
  or materialize a workflow package
- multiple triggers MAY feed one workflow and therefore share its agents and
  configured queue namespace
- exporting or deploying a workflow is the boundary that captures an immutable
  package. A publication package contains `publication.json`,
  `workflow.snapshot.json`, `requirements.json`, `apps.json` for a workflow
  that uses Apps (protocol 366), optional generated app assets, and packaged
  scripts
- a packaged/self-hosted or Chariox-hosted deployment materializes its own
  kernel-owned session in the destination kernel. That deployed session is
  independent from the source session because it is a separate execution
  environment, not because a trigger was created
- protocol 282 adds optional `runtime_key` to `MaterializeWorkflowPublication`.
  A destination-owned key binds one immutable publication/snapshot to one
  runtime session and agent map. Repeating it, including after kernel restart,
  returns that runtime without reinstalling its initial queues or schedules.
  A conflicting snapshot, disabled publication, ended session, or changed agent
  ownership fails closed. Omitting the key still creates an independent runtime.
  The gateway appends `:replica-N` to `CHARIOX_PUBLICATION_RUNTIME_KEY` for each
  configured replica. Keys do not authorize access or transfer credentials.
- materialization acknowledges only after atomically persisting the initial
  session and agents. Subsequent queues, schedules, and runs use the ordinary
  kernel durable-state path. Recovery requires the same kernel identity, durable
  state and workspace mapping; a key alone is not a persistence mechanism.
- `CHARIOX_PUBLICATION_CONTROL_STATE_DIR` separates a publication kernel's
  retained state from its disposable private configuration. It selects the
  durable database, workflow definitions/code/artifacts, session and operational
  history, and monotonic event counters. Provider-account registry/home paths,
  managed-context transfer stores, relay credentials, and runtime capability
  files remain outside that root and are reconstructed from current authorized
  bindings. This is process configuration, not an additional protocol field.
  Ordinary kernels retain their existing storage layout when it is unset.
  The publication image accepts only `/var/lib/chariox/publication-control`,
  owned by the kernel identity with mode 0700, and requires explicit stable
  kernel, machine, materialization-key and workspace identities. Neither app
  actions nor the HTTP gateway can access this directory. The runner must
  mount and lifecycle-manage the matching deployment-owned volume; this
  environment setting does not create a persistent volume by itself.
- a kernel holds an exclusive process-lifetime lease on its durable store.
  Deployment replacement must stop the previous state owner before starting its
  successor. The lease is released only after the last owned store reference
  and durable writer are gone; database observers do not become schedulers.
- protocol 283 adds `ActivateWorkflowPublicationRuntime` with `publication_id`
  and the complete distinct `runtime_keys` set. A kernel using retained publication
  control storage starts with autonomous work held. Restoring state or attaching
  a client does not activate it. The gateway validates this boot's
  provider/credential/extension bindings, prepares every replica and
  attaches, then requests activation. The kernel requires every enabled retained
  runtime to match a successful materialization by its owner in this process.
  `WorkflowPublicationRuntimeActivated` acknowledges that exact set. Invalid or
  incomplete preparation leaves schedules and restart recovery held without
  advancing occurrence state. Activation is process-local, never restored, and
  replaces the speculative startup grace period only in these prepared kernels.
  Ordinary kernels retain automatic startup recovery. Stopping the listener
  cancels pending recovery even if publication activation never occurs.
- protocol 284 adds `ImportNativeProviderAccountProfile`. The authority owner
  can explicitly register the kernel host's provider-native scope without a
  client-supplied path, changing an existing profile, or copying credentials.
- protocol 319 adds `PrepareManagedEnvironmentGitCredentialEnrollment`. This
  explicitly requests a Cloud-authorized managed-context ticket for enrolling
  selected Git credentials into an existing managed environment; creating an
  environment with Git credentials set to `none` remains an opt-out.
  - initial `gitCredentials: { kind: "none" }` performs no Git export or helper
    setup
  - create/copy with `kind: "selected"` remains part of the immutable launch
    plan and the ordinary managed-context transfer
  - post-creation enrollment uses a separate, Git-only plan authorized by Cloud
    with the target Machine credential; the target kernel validates the exact
    source/key/realm binding, imports through the encrypted context package,
    and does not replace or publish a development workspace
- protocol 339 requires `RequestManagedEnvironmentReimage` to carry a fresh
  `contextPlan` using the same input contract as managed-environment creation.
  The kernel forwards the exact selected or explicit-empty plan to Cloud and
  preflights every selected provider account for managed-context export before
  making the destructive reimage request. Cloud binds the normalized selection
  into idempotency, creates a new context identity with no inherited manifest,
  and authorizes the live source realm or an explicit-empty realm. Reimage does
  not introduce another context-transfer authority or credential path.
- protocol 340 coordinates the managed-activity HTTP contract; it does not add
  a `LocalDaemonRequest` or `LocalDaemonResponse`. Reports to both
  `/v1/managed-kernels/activity` and `/v1/disposable-workers/activity` MUST
  include `activityChangedAt` in the canonical JSON covered by the machine
  credential HMAC. The value is the true kernel-owned aggregate activity
  transition time, encoded as canonical RFC 3339 UTC with exactly millisecond
  precision and `Z` (for example, `2026-09-22T12:30:00.000Z`). It is not the
  HTTP send, retry, or receipt time and MUST remain stable across delayed
  delivery, retries, reporter restart, and kernel restart. A later transition,
  including a rapid busy-to-idle cycle, receives its own later timestamp.
  Managed-environment signatures cover `accountId`, `activityChangedAt`,
  `environmentId`, `kernelId`, `machineId`, `workingAgentCount`, and `sequence`;
  disposable-worker signatures replace `environmentId` with `allocationId`.
  Cloud receivers for both routes MUST accept, validate, and persist this signed
  field before protocol-340 kernels are rolled out; producer and receiver must
  not be deployed independently. Existing web/native minimum protocol versions
  do not change because clients do not consume this kernel-to-Cloud field.
- protocol 341 adds the authenticated, read-only
  `GetManagedEnvironmentReimagePreflight` request and
  `ManagedEnvironmentReimagePreflight` response. The response pins the retained
  provider server, generation, runtime identity, and the desired immutable
  image/profile/release/source evidence before a client observes the old kernel
  or asks for destructive confirmation. This read neither authorizes nor starts
  reimage, but clients depend on its new response shape, so it requires the
  normal local-daemon protocol bump; the protocol-339 mutation remains the sole
  reimage admission request.
- protocol 342 adds optional `managedRepositoryRoot` to managed-environment
  creation and returns Cloud's validated, persisted value in every managed
  environment summary. Omission keeps the ordinary `/home/chariox` default.
  The value is create-only: selecting an existing environment displays its
  summary value, and reimage, session, browser, and worker requests do not
  accept overrides. Clients that send a custom root require kernel protocol
  342; older callers that omit it retain the previous create request shape.
  Cloud validates and persists the selected root before the kernel projects it
  back to the Room list. The v342 protocol snapshot covers omitted and
  custom create values plus default and custom summary projections; the focused
  managed API drill covers request serialization and authoritative projection.
- protocol 343 and relay peer protocol 56 add the worker's originating home
  prompt ID to forwarded runtime tool context. The home kernel accepts a
  forwarded `chariox.send_agent_message` only while that prompt is active for
  the bound home agent, leased agent, and worker provider run. Calls carrying a
  settled home prompt ID cannot message another agent. The local
  client shape is unchanged, so web and native minimum versions do not change.
- protocol 344 adds the Claude `setup_token` value for `StartProviderLogin.method`.
  The kernel runs the official `claude setup-token` command as a managed
  terminal login whose `ProviderLoginStart.login_kind` is
  `terminal_setup_token`. Its 40x1000 PTY output is rendered by a terminal
  emulator. For this login kind, `terminal_output_base64` carries only the
  rendered screen text plus kernel notes, never raw PTY bytes. Every `sk-ant-`
  run is replaced with a marker. The kernel captures the token from the
  rendered screen only when three conditions hold: it is a complete
  `sk-ant-oat01-` token, more output follows it or the CLI has exited, and it
  is the only distinct token on screen. It then verifies the token with a
  no-model `claude -p /usage` call and stores it through the same vault path
  as `provider setup-token`. Draining, input, cancel, and completion for one
  login are serialized, and completion takes effect only from `running`. If
  the encrypted Chariox Vault is locked, the workflow stays `running` and its
  `interaction` becomes a secret vault-passphrase prompt. A new vault's
  passphrase must be entered twice. The next `SendProviderLoginInput` is
  consumed as that passphrase, not written to the exited provider CLI. A wrong
  passphrase keeps the prompt open. The normal 10-minute workflow timeout and
  cancellation drop the rendered screen and the captured token. A Claude
  profile that is signed out natively but has a stored setup token keeps the
  observation recorded at verification. The message shapes are unchanged. A
  client that offers the method requires kernel 344. Older kernels reject it
  through the normal enrollment-method validation.
- relay peer protocol 57 requires a worker capable of supplying the originating
  turn for `chariox.send_agent_message`. A new home kernel rejects a v56 worker
  at peer binding before provider dispatch rather than failing on a missing
  tool field mid-turn. The local daemon shape and client minimums do not change.
- relay peer protocol 69 (with local protocol 365) drops the workflow event
  capability flags: `RemoteWorkflowTurnContext.event_context_enabled` /
  `event_actions_enabled` and the leased provider run's
  `workflow_event_actions_enabled`. A v69 peer reads the extra fields of an
  older peer (v68 or below) and ignores them; an older peer cannot decode a
  v69 provider run, so home and worker must both run v69.
- protocol 288 adds `ListAppInstallations`, `GetAppInstallation` and
  `GetAppInstallationJournal` on the same local/relay terminal path. The kernel
  derives ownership from the authenticated caller; requests cannot name an owner
  or host path. Local IPC uses the existing linked-user identity bridge, with the
  local identity used for an unlinked kernel. Unverified relay callers cannot
  inherit that local identity. Lists use an exclusive `after` installation ID
  and a `limit` of 1–100 (default 50); journals retain at most 64 completed updates
  plus the pending update. Generations are opaque decimal strings in client
  projections. Approval handles, authority references and host paths remain
  private. `AppRequestFailed` returns stable bounded error codes. These inspection
  requests do not stage, approve, activate or execute an App; installed metadata
  does not assert worker health or sandbox verification.
- protocol 289 adds `BeginAppPackageUpload`, `PutAppPackageUploadChunk`,
  `GetAppPackageUpload` and `AbortAppPackageUpload`. Every terminal uses the same
  authenticated kernel path and opaque owner-bound upload handle; clients cannot
  provide an owner, host path or expiry. Begin binds a client retry ID to an exact
  size and SHA-256. Chunks are at most 512 KiB decoded and acknowledge only durable
  offsets. Repeated begin/status/chunk requests consult the upload ledger rather
  than the transport result cache. Abort retains its receipt until the original
  30-minute expiry and cannot resurrect through a delayed begin retry. Package
  bytes are omitted from command/audit payloads and Debug output. The
  `AppPackageUploadStatus` response exposes bounded progress and phase, with
  stable `AppRequestFailed` codes. Uploaded bytes are untrusted; this transport
  does not enroll a publisher, approve capabilities, activate or run App code.
- protocol 290 adds `app` to the existing agent extension grant/revoke and
  serialized binding contracts. Its name is an installation ID; environment,
  credential and max-safety overrides are invalid. A binding selects App tools
  and does not cache permission or assert that a worker is running. Explicit
  user grants and permitted agent self-grants use the same binding mutation;
  agent requests use the existing Ask/YOLO policy and RuntimeInteraction path.
  SDK 0.2 event declarations include a signed positive `schemaVersion` and
  require a kernel protocol floor of 290. Occurrences include `occurredAtMs`
  and, for scheduled bindings, `scheduleRevision`, preserved on retries. The
  worker frame remains v1; the SDK payload and binding snapshots are versioned
  together. These contracts do not yet assert App workflow delivery readiness.
- protocol 294 pairs SDK 0.6 with the worker's bounded HTTP stream contract:
  `http.open`, `http.write`, `http.headers`, `http.read` and `http.cancel`.
  The worker frame remains v1. Stream IDs are opaque and scoped to one worker;
  each operation rechecks the installation's current signed network authority
  on the kernel writer. DNS resolution, peer-address checks and TLS happen in
  the kernel. This slice supports anonymous HTTPS to declared origins/methods;
  credentials and critical-operation receipts are not yet connected, so routes
  requiring them return explicit errors. Neither redirects nor retries occur
  implicitly. Buffered SDK requests compose the stream operations under one
  original deadline and size bound. Cancellation and failed response publication
  dispose of the exact stream; a lost body chunk cannot be silently retried.
- protocol 297 adds `BeginAppPublisherEnrollment`, `GetAppPublisherEnrollment`
  and `CancelAppPublisherEnrollment` with `AppPublisherEnrollmentStatus`.
  Begin carries a public Ed25519 key, publisher/key identities, an exact decimal
  expected revision and the session for human review. The transport derives the
  owner; it cannot supply a trust decision or approval authority. Only the
  kernel's private RuntimeInteraction challenge can enroll the key. Status
  reports a historical approved revision, which later revocation may supersede.
  Stable request IDs use the owner's durable ledger across local/relay/browser
  requests; responses bypass the older caller-independent transport cache.
- protocol 296 pairs SDK 0.7 with worker-global `fetch` and `chariox.http.fetch`.
  Native Web value objects and body streams use the existing five kernel HTTP
  operations; each redirect opens a newly authorized destination under the
  original lifetime. The shared Fetch fixture pins response behavior and limits.
  Raw HTTP and event wire fixtures retain their unchanged protocol-294 floor.
- protocol 295 adds `BeginAppInstall`, `GetAppInstallOperation` and
  `CancelAppInstallOperation` on the existing authenticated terminal path.
  Begin durably binds a retry ID, session, opaque upload and package digest
  before slow verification, returning operation status promptly. Retained kernel
  work verifies the package against already enrolled trust and presents its
  signed metadata/capabilities through the existing human interaction. The App
  and terminal request cannot supply an owner, key enrollment, approval or host
  path. Restart issues a fresh pending decision; it does not restore consent
  from an unanswered interaction. Status preserves historical operation identity,
  and cancellation fences preparation/activation on the same durable writer.
  Generations remain opaque strings. (Information-set declarations were later
  removed from the package contract.)
- protocol 344 merges the Chariox Apps line (protocols 288-297 above, developed
  on the Apps branch in parallel with main's 298-343) onto main. It adds no shape
  beyond those two lines; clients depending on App requests require 344.
- protocol 345 adds owner-scoped App worker control and automations on the
  same local/relay terminal path. `GetAppWorker` and `ControlAppWorker`
  (`start`/`stop`/`restart`) return `AppWorker` with a phase of `not_started`,
  `starting`, `running`, `dormant` (idle-stopped; the next tool call, wake or
  event starts it), `stopped` or `failed`, plus `enabled` (false after a user
  stop, which on-demand use never overrides). `restart` is a user stop followed
  by an explicit start; if that start fails the App stays stopped (`enabled`
  false) until the next explicit `start`. `ListAppAutomations`,
  `ConfigureAppAutomation` (expected revision zero creates) and
  `DisableAppAutomation` return `AppAutomations`/`AppAutomation`; one automation
  routes one App event to one workflow endpoint and queue, resolved under
  workflow ownership. The kernel derives the owner; requests name only the
  installation and cannot supply an owner, generation or host path. Automation
  requests use the active release's verified catalog and need no running worker.
- protocol 346 adds `OpenAppView {session_id, installation_id}`, which returns
  `AppViewOpened {installation_id, target_id, origin}`. The view is a managed
  Tab in the session's Room browser, so people and agents share one DOM and
  profile. The kernel re-verifies the active release and serves only its signed
  `ui/` files on a per-owner, per-installation `https://app.<label>.invalid`
  origin through browser request interception. Each installation has a distinct
  registrable domain beneath the reserved `.invalid` suffix: parent-domain
  cookies and `document.domain` cannot cross installation boundaries. Upgrading
  from the former shared parent origin closes legacy App Tabs; browser-local
  storage from those origins is not migrated (kernel-owned App data is retained).
  All other requests from the Tab
  are blocked, a strict CSP applies, and popups are closed. The room-controller
  relay command `app_view` (`open`, `calls`, `respond`) carries this between
  the home and worker kernels. `window.chariox.call(tool, input)` runs the App's
  own tool as the human owner through the same catalog validation and durable
  path as agent tool calls; the kernel binds each call to the Tab's
  installation, never to page-supplied identity. A view call runs as the view
  owner whoever drives the Tab (a person or an agent in the shared Room): the
  view is the owner's surface and there is no separate view privilege
  (V-SDK-04); critical effects still require kernel human validation, which a
  view click cannot supply. The App document's CSP includes
  `sandbox allow-scripts allow-same-origin allow-forms` (no popups, top
  navigation, downloads or modals), responses send `X-DNS-Prefetch-Control:
  off`, and WebRTC constructors are removed before App code runs (an in-page
  defense per document; a browser-level WebRTC policy is future work). Every new
  controller CDP connection (whatever command caused it) drops the previous
  connection's App Tabs and closes App-origin Tabs it does not own, before that
  command lists any Tab (a slice restart's restored App windows are closed
  before the Room start's reconcile, and one still closing drops out of it
  instead of failing it). Each poll
  reports the controller's open App targets; the kernel drops bindings for
  closed Tabs registered before that poll and stops polling when none remain.
  Each call also names the Tab's document (its top-level CDP loader) and each
  poll reports every open Tab's current document: a call whose Tab closed,
  reloaded or navigated is cancelled (the worker gets `cancel` and the call's
  slot is freed), and the controller answers a call only in the document that
  made it. These fields are optional; an older controller's calls end only with
  their Tab. UI files are limited to 2 MiB per view.
- protocol 347 adds `UninstallApp {installation_id, expected_generation}`,
  returning `AppInstallation` with no active release. A stale
  `expected_generation` returns `conflict` before any side effect. Otherwise the
  kernel records a user stop, withdraws the dormant catalog, then deactivates the
  installation at that generation, fencing all prior generations; an update
  committed in between returns `conflict` and leaves the App user-stopped. Open
  App views stay on screen but are unbound, so their calls fail. App data, user
  workflows and agents are retained; wakes and events of the inactive
  installation are refused by the normal start gate. The installation keeps
  the release its data belongs to; its automations are disabled and its inbox
  routes and connection grants removed. `BeginAppUpdate` on such an
  installation, at its current generation, is a reinstall into the kept data:
  the same publisher only, no data-schema downgrade, and always a new approval
  ("Reinstall App"), even for unchanged capabilities. Nothing removed at
  uninstall comes back; the owner adds automations, routes and grants again.
- protocol 348 adds `GetAppLogs {installation_id, after_sequence?, limit?}`,
  returning `AppLogs {installation_id, entries}` oldest first (at most 200 per
  page). Entries come from the SDK's `log.write` (level `debug|info|warn|error`,
  message up to 4 KiB of UTF-8, object fields up to 8 KiB), stored per owner and
  installation with the last 1000 kept and 50 writes per second per worker.
  They are App-authored data: never written to the kernel log, and clients
  display control characters escaped.
- protocol 349 adds `BeginAppUpdate {session_id, request_id, installation_id,
  expected_generation, upload_handle, expected_package_digest}`, a local
  replacement of the caller's installation with a newly uploaded release of the
  same App and publisher. It returns `AppInstallOperationStatus` and then uses
  the install operation requests. A release that declares exactly the active
  release's capabilities is approved by kernel policy; any capability change
  asks the owner ("Update App"), and declining keeps the old release.
  A stale generation or another unfinished install/update of the installation
  is refused. The current implementation supports structured-state schema
  migrations: after approval it fences admission and snapshots the installation's
  structured state, drains the old worker (not a user stop), and runs the staged
  worker's migration steps before its health check. Commit requires the target
  schema and a successful health check. A failure before commit restores the
  structured-state snapshot and leaves the old generation active; interrupted
  migration retries rewind to that snapshot before running the steps again.
  The old generation restarts on use. App data is kept. The new
  generation must run to pass its health check, so an App the user had
  stopped is running after a committed update. Views opened
  on the old generation answer `APP_VIEW_STALE` until reopened. A tool call
  that meets the update fails with `APP_UPDATING`: one in flight when the old
  worker is drained (the App may have acted), or one that finds no worker
  while the approved update is under way. A call whose worker was stopped at
  its memory limit fails with `APP_MEMORY_LIMIT`.
- protocol 350: opening an App view foregrounds the App in its session and
  binds it to the session's focus agent with the same `ExtensionGrant::App` an
  explicit grant or an agent's self-grant creates (a direct user action, so no
  separate approval, under YOLO or Ask). `AppViewOpened` gains
  `bound_agent_id` (null with no focus agent or when the opener does not own
  the App). A later focus change binds the new focus agent too; bindings are
  additive grants. Uninstall revokes the App's grants from every agent, which
  refreshes their runtime tool catalogs.
- protocol 351: App view Tabs carry `app` in the Room snapshot
  (`{installation_id, panel?}`; absent on every other Tab). An App view opens
  in its own fullscreen browser window. Every App view has the private
  conversation panel: `app.panel` is a strip at the right of the desktop
  (380 CSS px, at most a third of the canonical width, full height) in desktop
  pixels, plus the session's focus `agent_id`. The App page lays out in the
  rest (the controller narrows its viewport) and has no panel API; the trusted
  terminal draws the focus agent's conversation in the strip, outside the
  App's page. A focus change updates every App Tab's `agent_id` at once, and a
  viewport change moves the panel; each change emits `TabsChanged`. While the
  slice's Room browser controller does not lay App pages out beside the strip
  (a controller that predates the automatic panel, or a viewport too narrow
  for it), App Tabs keep `installation_id` and have no `panel`. (Before this,
  the page reserved the area with `window.chariox.panel.reserve`.)
- protocol 352: `CreateAgentWorkflow {session_id, agent_id, reason:
  trigger|deploy, surface: web|tui|cli, alias?}` creates a visible workflow
  for one of the caller's own agents when it gets a trigger or deployment:
  one node for that agent and one entry endpoint (`AgentWorkflowCreated
  {workflow, endpoint, session}`); the client then completes the trigger or
  deployment setup on that endpoint. `WorkflowDefinition.origin
  {source_agent_id, reason, surface, created_at_ms}` records why it exists;
  the alias (default `<agent>-<reason>`) is ordinary and editable. Binding Apps
  or Extensions to an agent never creates a workflow. Metaagents cannot use it.
- protocol 353: the installation inbox. `CreateAppInboxRoute {installation_id,
  route_id, event_name, source_event_type, source_event_version}` routes one
  external event type to an App's signed `incoming` (or `both`) event;
  `RemoveAppInboxRoute {installation_id, route_id}` and `ListAppInboxRoutes
  {installation_id}` answer `AppInboxRoutes {installation_id, routes}`, each
  with `pending`, `delivered`, `failed` and `expired` occurrence counts. A
  route grants the App nothing else. Removing a route stops new acceptance;
  already accepted occurrences retain their original event and installation
  for delivery, and their receipts retain the normal dedupe window even if
  the route name is reused. The dedupe scope is `(owner_id, installation_id,
  route_id, occurrence_id)`, regardless of changes to the generator,
  connection or source event type/version. Within the retention window,
  reusing that scope with the same payload is a duplicate; a different
  payload is a conflict, refused and acknowledged by generator delivery.
  Use a new `route_id` for a different source whose occurrence ids may overlap.
  `ListAppInboxRoutes` lists only existing routes, so removal hides the retained
  occurrences' counts. Reusing the name includes that name's retained pending,
  delivered, failed and expired counts, even if its source changed. Uninstall
  still clears the installation inbox. An occurrence is validated against the
  active release's signed schema and recorded (deduplicated by route and
  source occurrence) before the source is acknowledged; the kernel then sends
  `events.deliver {name, occurrence_id, payload}` at least once, starting a
  stopped worker on demand. A handler error retries with backoff and fails
  (poison) after 8 attempts; an update or start waits without spending one;
  unsettled occurrences expire after 7 days; payloads are dropped when
  settled. The dedupe window is 14 days from acceptance: a replay within it is
  answered as a duplicate, and settled occurrences older than it are pruned
  (by the kernel's delivery pass, also for an idle or uninstalled App), so the
  `delivered`, `failed` and `expired` counts cover about the last 14 days.
  `TestAppInboxRoute {installation_id, route_id, occurrence_id,
  payload}` accepts one occurrence as a source would (`AppInboxOccurrenceAccepted
  {installation_id, route_id, occurrence_id, duplicate}`). Event
  generator subscriptions for routes follow with the packaged Slack App.
- protocol 354: user-selected external file grants. An App whose signed
  manifest declares `capabilities.externalFiles: ["user_selected"]` calls
  `host.pick_file`, which returns a pending reference. The kernel shows the
  App's owner a trusted kernel-operation prompt (id `app_file_pick_<operation>`,
  subject `file_pick:<operation>`) in their most recent session. Its only
  choice is Decline. The owner answers from a terminal with `GrantAppFile
  {session_id, operation_id, files: [{name, contents_base64}]}` (at most 8
  files, 512 KiB together so an answer fits one relayed request; final name
  components only,
  matching the App's accepted suffixes), which answers `AppFileGranted {operation_id, files}` and
  closes the prompt. Only the owner can answer; App code, views and agents
  cannot. Grants are private copies that the App imports once with
  `files.import`. They expire after 30 minutes, or when the App updates.
- protocol 355: `SaveAppFileExport {session_id, operation_id}` takes a copy of
  a file an App offered with `files.export`. The offer is shown to the owner
  as a kernel prompt with subject `file_export:<operation>` and a Decline
  choice. The reply is `AppFileExport {operation_id, name, contents_base64}`,
  released to the owner only. The prompt closes after the first save, but the
  owner may take the offer again until it ends, so a failed or cancelled local
  save can be retried: a client keeps `operation_id` and tells the owner how
  (both terminals show `/app file save OPERATION`). An offer ends when it
  expires or when the App that made it is updated or uninstalled. The name is
  a final name component with no control or invisible format characters. The
  terminal chooses where to save it (a browser download, or
  `/app file save OPERATION "PATH"`, which never overwrites a file).
- protocol 356: App view reconnection. A call from an open App view built for
  an older generation, or from a view the kernel lost track of (for example
  after a kernel restart; only the session host's own active installation),
  is answered `APP_VIEW_RELOADING`. The kernel then binds the Tab to the
  current generation and sends the room controller's `app_view` command
  `{op: "reload", target_id, entry, assets}`. That command serves the Tab the
  current generation's signed view assets and reloads it in place (same Tab,
  window and panel). An App can keep drafts across the reload in its own web
  storage. After a restart, the kernel polls every Room bound to a slice once,
  so leftover views reconnect instead of hanging.
- protocol 357: Tab accessibility outline. `GetRoomEnvironmentTabAccessibility
  {session_id, tab_id}` returns `RoomEnvironmentTabAccessibility
  {session_id, tab_id, document_revision, nodes, truncated}` for any Room
  member. `nodes` is the Tab's accessibility tree in document order
  (`element_ref`, `parent_ref`, `role`, `name`, and when set `value`,
  `description`, `disabled`, `focused`, and `states`: what a reader announces
  about the control, among `checked`, `not checked`, `mixed`, `pressed`,
  `not pressed`, `expanded`, `collapsed`, `selected`, `required`, `invalid`),
  bounded to 2000 (`truncated` is also set when the controller cut its
  snapshot at its own 5000-node bound, which cuts the deepest nodes first).
  The Room browser controller's snapshot nodes gain the same `states`, and
  the snapshot gains `accessibility_truncated` for that cut (both absent from
  older controllers, whose full 5000-node snapshot counts as cut). It holds
  what a reader announces: ignored nodes, inline text boxes, unnamed layout
  wrappers and text its parent's name already says (an aria-labelled button's
  text) are left out, and their children hang from the nearest kept ancestor.
  Nodes are in document order (depth first over the Tab's accessibility
  tree), so each follows its parent and hoisted text keeps its place.
  Terminals present it so App views and other pages can be read with a screen
  reader or keyboard; it grants no input.
- One App Tab (no shape change, with this release's kernel and controller):
  a Room holds one Tab per installation. `OpenAppView` again (from another
  terminal, or after a kernel restart) returns the same `target_id`, shows
  that Tab and navigates it again with the current assets. A view's first
  call after it loads re-projects the Room, so the Tab shows the App's title
  and URL. Bridge call ids are unique per document, so an answer meant for
  the previous document never resolves a call in the new one.
- protocol 358: App inbox routes fed by event generator connections.
  `CreateAppInboxRoute` takes an optional `connection {generator_id,
  connection_id, connection_scope, filter?}`: the owner's connection at an
  event generator (AEGS). The kernel checks the connection with that
  generator before it stores the route, then subscribes to
  `source_event_type` at the generator and
  claims the route at the event delivery service (AEDS) under an opaque
  `app-route-...` binding id that names no owner or App. A delivery for it is
  validated against the App's signed incoming schema and recorded in the
  inbox before AEDS is acknowledged; one that can never land (the route was
  removed, a different event type, a payload the schema refuses, or other
  content under an accepted occurrence id) is logged and acknowledged. The App
  receives `{source: {generator_id, connection_id, event_type,
  event_type_version}, occurred_at, text, metadata, artifacts, reply_context}`
  as the event payload, deduplicated by the source occurrence id.
  `AppInboxRouteSummary` shows the `connection`. The route grants the App no
  use of the connection beyond receiving these occurrences.
- relay peer 449: an agent that runs on a slice generates, copies, captures and removes Vault entries in the home Vault, as the home's agent. `chariox.vault.generate`, `copy_for_use` and `remove_capture` go through `InvokeHomeCredentialTool`; `capture_command` and `capture_file` run on the slice and store through `CaptureForHomeVault {context, capture}`, whose `Prepare {request_id, host, use_binding}` is answered `HomeVaultCapturePrepared {committed}` (the entry the home already stored under that request, so a retry does not run again) and whose `Store {request_id, host, label, use_binding, secret}` is answered `HomeCredentialToolHandled`. The local protocol is unchanged.
- relay peer 449: `ResolveHomeCredentialSecret.injection` accepts `{kind: "workspace", target}` (a Vault use target) so an agent that runs on a slice fills `chariox.vault.use_env` and `chariox.vault.write_file` from the home Vault; the local protocol is unchanged.
- protocol 1011 / relay peer 448: event routing. `SetAppInboxRoutePaused
  {installation_id, route_id, paused}` and `PauseAppAutomation {installation_id, automation_id,
  expected_revision}` give the owner a pause that outlives a deployment handover
  (`AppInboxRouteSummary.paused`; an automation resumes with `ConfigureAppAutomation`). A manifest
  with `capabilities.eventRouting {generator, incoming, maxRoutes}` (feature `event-routing`, world
  1.1.0) lets the App create, pause and remove its own inbox routes and its agent and workflow
  targets inside the one connection the owner granted with `GrantAppConnection`
  (`AppConnectionSummary.event_routing {max_routes, routes, paused}`); revoking the grant removes
  the App's routes. See `APPS_V2_CONTRACTS.md` §11.
- protocol 1011 / relay peer 448: App accounts. `GrantAppAccount {installation_id, account,
  credential, vault_credential_id, allow: read|write|destructive}`, `RevokeAppAccount
  {installation_id, account}` and `ListAppAccounts {installation_id}` answer `AppAccounts
  {installation_id, credentials: [{credential, origin, routes, safety}], accounts: [{account,
  credential, vault_credential_id, allow, bound_at_ms}]}`. Only the owner can bind; the Vault
  entry must be made for HTTP use at the destination's origin, and the value is never part of
  any reply. `capabilities.network[].credential` and `routes` plus the required feature
  `credentialed-http` declare the destination (`APPS_V2_CONTRACTS.md` §10).
- protocol 1012: an agent's `active_turn.phase` is `thinking` while the model reasons and streams nothing a
  person can read (Claude reports only a thinking-token count then); `awaiting_first_output` is the provider still
  reading the context. Clients show "Thinking" or "Reading context" with the time since `started_at_ms`, not a bare spinner.
- protocol 1012: machine list membership and renewal. `RemoteMachineRecord` and
  `OfflineMachineRecord` carry `directory`, the Cloud directory (API, account, realm) whose live list
  first recorded the machine; absent for a machine of a private relay, a pairing or an approval. A
  kernel forgets a remembered machine of a directory once two consecutive reads of that directory
  omit it (Remove unlinks it in Cloud), and never a machine of another directory or of a private relay.
  A client applies the account's membership only to machines with a `directory`. `ListRemoteMachines`
  on a stale list renews it first; when the renewal outlasts the answer budget the answer is the last
  list with `renewing: true` (omitted when false), the renewal goes on, and its list follows as
  `remote_machines_changed`. Relay registrations carry each kernel's local protocol at peer 449.
- local 1014: a provider's context compaction is the history and terminal-output kind `context_compacted`
  (`SessionHistoryEntry.kind` and `TerminalOutputRecord.kind`): its text is the summary the provider wrote, empty when the
  provider marked the compaction without one. The kernel classifies by the provider's own markers (Claude: the
  `compact_boundary` event and the transcript entry flagged `isCompactSummary`), never by the summary's wording; it is
  not a user prompt, so prompt lists, search by role and replay never count it. A client draws one collapsed row
  ("Context compacted" with the time; "Summary unavailable" for empty text).
- protocol 1012 / relay peer 449: `OwnerVault {action: "update", id, kind, use_binding}` changes an owner-made entry's Kind
- protocol 1041 / relay peer 464: one ordinary Vault entry can list multiple bound uses via optional `VaultUseBinding.extra_targets` (up to 16 total targets, omitted when empty) and the typed `VaultUseTarget::HttpHeader {origin, name?, value?}` (defaults `Authorization` / `Bearer ${secret}`). `OwnerVault` adds `add_use {id, target}` and `remove_use {id, target}`; agents call the on-demand `vault uses <add|remove> '<json>'` room command via `chariox.room.run_command` (found through `chariox.commands.docs`, forwarded to the home Vault on leased workers). Payment cards, TOTP seeds, backup codes and WebAuthn entries stay single-use. Each declared use authorizes only its own channel and exact destination, and rotating the secret once via `OwnerVault::Replace` updates every use.
  and Use in place: the id and the saved value stay, the new Use takes effect at once and the entry's Activity records who
  changed it from what to what. A Payment card and a 2FA setup key keep their Kind, and no other entry can become one: the
  kernel answers why. A Machine login password (local 1040 / peer 463) also keeps its Kind (only its `kernel_id` can be updated
  in place), and no other entry can become one. An API key entry sends `Authorization: Bearer <value>` to exactly its site origin.
  A refusal of a credential used for the wrong purpose names the Kind that serves it ("change Kind to API key in the Vault").
- protocol 1012 / relay peer 449: `AppConfirmationFrame.input`, the exact input
  the kernel runs when the person confirms (sorted pretty JSON, cut with a "N more bytes" note
  past 4096 bytes), written by the kernel and required in every `app_confirmation`.
- protocol 1063 / relay peer 477: what agents may do in an App, one switch per group of its actions.
  `ListAppAgentRules {installation_id}` and `SetAppAgentRule {installation_id, change: {switch: {group, value:
  allow|ask|off}} | {end_exception: {exception_id}}}` answer `AppAgentRules {installation_id, groups: [{id, name, does:
  read|change, labels?, start, value}], exceptions: [{exception_id, group, agent_id, agent_name, scope?, created_at_ms,
  uses, last_used_ms?}]}`. Only the owner reads them; an agent's own request may make a switch stricter and nothing else
  (`person_only`). `AppInstallationSummary.agent_groups` carries the same groups (absent when the App says nothing).
  `app_confirmation` gains the required `group_name` and the optional `labels`
  (`private|reaches_people|spends|permanent|security`), and its card has three answers: `confirm`, `always` and
  `cancel`. An action the person turned off answers `TURNED_OFF`. `GrantAppStanding`, `RevokeAppStanding`,
  `ListAppStanding`, `standing_permissions`, `AppViewAction.effect` and the camera's `policy` with `set_policy` are gone:
  the camera's commands follow the switches of the Camera App.
  The reserved `installation_id` `chariox:texts` carries one group, `send`: whether agents may send texts from this
  machine (`docs/KERNEL_ACCESS.md`). Same requests and answers, no new shape.
- protocol 1086: `ListAppInstallations` answers the owner with `builtin_apps_missing`, one sentence that names the built-in
  Apps this start could not add, why, and what to do (for example no usable Node.js). An App whose first start failed after
  it was accepted joins the sentence then. Clients and agents show it as it is; it is absent when none is missing, and a
  later start replaces it. The new failure code `app_install_node_configured_unusable` says that `CHARIOX_NODE_BIN` names
  a Node.js the App runtime refuses.
- protocol 1011 / relay peer 448: `app_confirmation.preview` (`[{label, value}]`, 1 to 12 rows of plain text) carries the
  rows a backend-served App answered.
- protocol 1012: sign in to a provider from a Vault entry. `SendProviderLoginVaultEntry {login_id, credential_id}`
  answers `ProviderLoginVaultEntrySent {login_id}`. The login must be a running terminal API-key login
  (`opencode_go_api_key`, `opencode_zen_api_key`); the kernel waits for the provider's "Enter your API key" prompt,
  types the entry's value into the login PTY itself and the provider finishes the login. The answer and the login
  status never carry the value, and the login record masks it if the provider echoes it. The entry must be a
  secret bound to the provider's own site (`provider_enrollment_vault_origin`, today `https://opencode.ai`), allowed
  for browser or HTTP use; an entry made by `chariox.vault.copy_for_use` for that site counts. Any other entry is
  refused with `credential_policy` and the site to bind it to. A locked Vault answers `credential_vault_locked` for a
  client without a session and shows the usual unlock card to an agent. One entry per login: a second is refused.
  Person and owner-agent callers only. Web requires 1012 for "Use a Vault entry".
- protocol 359: App connection grants. `GrantAppConnection {installation_id,
  generator_id, connection_id}`, `RevokeAppConnection {installation_id,
  connection_id}` and `ListAppConnections {installation_id}` answer
  `AppConnections {installation_id, connections: [{generator_id,
  connection_id, granted_at_ms, actions}]}`. Only the owner can grant; the
  kernel checks the connection with its generator, and the App's signed
  manifest must declare that generator under `capabilities.connections
  [{generator, actions}]` (shown in the install approval). The App then calls
  `connections.list` and `connections.action` (see the App SDK wire contract):
  the kernel runs a declared action through the generator's reviewed action
  endpoint as the owner's pseudonymous event owner, with an idempotency key
  scoped to the installation. The App never holds the provider credential;
  anything else is refused (`CONNECTION_NOT_GRANTED`, `CAPABILITY_REQUIRED`).
  An action whose request may have reached the generator without a definite
  answer (no reply, or a 5xx from the generator or a gateway in front of it)
  fails with `APP_CONNECTION_OUTCOME_UNCERTAIN`. The kernel never replays it,
  and it is retryable only when the App supplied its own `idempotencyKey`.
- protocol 360 (retired in 365): an event binding moves to an App. `MoveEventBindingToApp
  {session_id, binding_id, installation_id, route_id, event_name,
  automation?: {automation_id, event_name}}` turns a workflow event binding in
  the kernel's event environment into an App inbox route on the same
  connection, scope, filter and event type (checked with the generator as
  `CreateAppInboxRoute` is). Under the event interest lock the binding is
  paused first, so the event service never routes its events twice; then the
  optional App automation sends the App's outgoing event to the binding's
  publication and queue, the route is created, and a binding with actions
  becomes a connection grant when the App's manifest declares that generator.
  Any refusal undoes the earlier steps, reactivates the binding and answers
  `AppRequestFailed`; success answers `EventBindingMovedToApp {binding_id,
  installation_id, route, connection?, automation?}`. The paused binding is
  kept for the owner to remove once the App serves its events.
- protocol 361: App sets. `GetAppSet {}` answers `AppSet {schema:
  "chariox.app-set.v1", installations: [{installation_id, app_id, release,
  capabilities, automations, inbox_routes, connections}]}`: the caller's
  active installations with the release, the signed capabilities they approved
  and their configuration, read through the same owner-scoped requests. It is
  the versioned description a kernel copy installs from (Phase 2); App data is
  never part of it. It fails closed: an installation that cannot be read
  completely, or whose release changes while the set is read, fails the whole
  request with its App error code, so a copy never pairs a release with
  another release's capabilities. Configuration (automations, inbox routes,
  connections) is read as it stands at that moment; an owner edit made during
  the read may or may not be included.
- protocol 362: resource filters. An event generator resource may carry
  `filter`, the event filter that narrows an App inbox route to it when other
  resources share its `connection_scope` (Slack channels share their
  workspace's scope and carry `{"event.channel": id}`). Clients merge it into
  the route's filter; no client special-cases a generator.
- protocol 363: App data deletion. `UninstallApp` gains `delete_data` (omitted
  when false): the kernel also deletes the App's structured state, wakes,
  logs and file handoffs and the release it kept, so the installation can no
  longer be reinstalled into. Where a platform gives Apps private storage, the
  supervisor deletes it first (the macOS worker's storage: #496 and its kernel
  wiring; Linux: the storage helper, #497). `UninstallApp` on an already uninstalled
  installation, at its current generation, deletes its kept data the same way,
  which also finishes a deletion interrupted after the uninstall. App
  installation summaries gain `data_kept`: uninstalled, with data an update
  can reinstall into. Linux App storage is root-owned: the storage helper's
  `delete` request (a new helper operation) removes it; an installation still
  leased is busy.
- protocol 364: the workflow event reply surface is removed; replies go
  through an App's granted connection (protocol 359). `CreateWorkflowEventBinding`,
  workflow event bindings and publication `event-bindings` templates drop
  `reply_mode`; `RemoteWorkflowTurnContext` drops `event_reply_enabled`; the
  `reply_to_event` runtime tool is gone. Workflows cannot post
  `notification.reply`: creating a binding that enables it is refused, and
  `event_action` refuses it for bindings persisted before 364. Older peers,
  persisted bindings and publication `event-bindings` documents that still
  carry the removed fields are read with them ignored.
- protocol 365: direct workflow event bindings are retired. Initially events reached
  workflows only through Apps (protocol 452 adds private workflow sources): an App inbox route (protocol 358) receives the
  generator's events, and an App automation sends the App's outgoing event to
  an `event_based` publication. `CreateWorkflowEventBinding`,
  `ListWorkflowEventBindings`, `SetWorkflowEventBindingStatus`,
  `TransferWorkflowEventBinding`, `TestWorkflowEventBinding` and
  `MoveEventBindingToApp` are removed with their responses, as are the
  `event_context` and `event_action` runtime tools (they served direct-binding
  runs only) and `RemoteWorkflowTurnContext.event_context_enabled` /
  `event_actions_enabled`. `ListEventConnectionDependencies` answers
  `EventConnectionDependency {installation_id, route_id?, active}`: the App
  inbox routes (`route_id`) and App connection grants (no `route_id`) that use
  the connection; `EventConnection.attached_trigger_count` counts the active
  ones, and `RemoveEventConnection` (with `confirm`) is refused while any
  remains. `EventConnectionRemoved` loses `deactivated_bindings`.
  `EventDeliveryStatus.active_route_count` counts active App routes. The kernel
  claims only App routes at the event service and resumes only its default
  environment; a delivery for any other binding id is logged and acknowledged,
  never retried. Exported publication packages no longer carry
  `event_bindings_path` or `event-bindings.example.json`; a server reading an
  older package ignores both. Sessions and durable workflow state written by an
  older kernel load with their bindings ignored; peers that still send the
  removed turn-context fields are read with them ignored (relay peer
  protocol 69).
- protocol 366: a workflow publication carries its App plan. The first
  successful `ExportWorkflowPublicationPackage` by the publication's owner (the
  deployment preparation) pins `WorkflowPublicationDefinition.apps`
  (`chariox.publication-apps.v1`): each App granted to an agent of the
  publication snapshot or feeding the publication through an active App
  automation, with its source installation, app id, release version, publisher
  id, key id and key fingerprint, package digest, data schema version and
  approved capabilities digest, its grants by agent (`agent_id`, `node_ids`),
  the automations targeting this publication, its active inbox routes (route,
  event, source event type/version, generator connection) and its connection
  grants. It names generator connections but carries no App data and no
  secret. A pinned plan never changes, so later exports — including the
  deployment bind's digest check — do not follow App updates. The package of
  an App-bound workflow adds `apps.json` (the plan) and the deployment contract
  `capabilities.apps` (its `apps`); an App granted to an agent but not
  installed fails the preparation, and an App-bound publication (an App granted
  or an App automation feeding it) without a plan (never prepared by its
  owner) fails the export; a failed export pins nothing. `requirements.json`
  follows the publication snapshot's agents instead of the source agents'
  current grants, and App grants are no longer refused there.
- protocol 367: `PrepareDeploymentApps {session_id, request_id,
  publication_ref, deployment_id, release_id, package_digest}` asks the
  publication's owner once, in one kernel-operation interaction of the
  publication's session, to deploy the workflow together with the Apps of its
  pinned App plan: it lists each App release (app, version, publisher, key
  fingerprint, signed capabilities) and each generator connection the copy
  will use. Each pinned release is re-read from the local release store and
  re-verified against the owner's current publisher trust first; a changed
  signer or capabilities digest fails with `Conflict`. It answers
  `DeploymentAppsConsent {consent: {request_id, interaction_id, deployment_id,
  release_id, package_digest, status, expires_at_ms}}` with `status`
  `awaiting_approval`, `approved`, `declined` or `expired` (the owner has five
  minutes to answer, and an approval approves installs for five minutes after
  it, then reports `expired`); the same `request_id` replays the record and
  reports the answer, other facts under it are a `Conflict`, and a new
  `request_id` asks again.
  The answer is recorded durably by the kernel; no request can supply an
  approval. A deployment copy's install (from the local release store, tagged
  with its deployment) is approved by the `kernel_deployment_consent:<interaction>`
  policy only for a release in an approved consent — same app, publisher, key
  fingerprint, package and capabilities digests — whose capabilities digest
  the owner approved interactively before (`kernel_operation_human`); anything
  else asks the owner as for any install. Copy installations are absent from
  `ListAppInstallations` (its page query excludes them) and carry
  `AppSetInstallation.deployment_id` in the App set. `PreviewDeploymentApps {session_id, publication_ref}` is read-only
  and needs no export: it answers `DeploymentAppsPreview {publication_id,
  pinned, plan}` with the pinned plan (`pinned: true`) or else the plan the
  owner's current App set gives, each App with its signed `capabilities`
  (the pinned releases' are re-read from the release store and re-verified);
  `plan` is `null` when the workflow uses no App. Only the publication's owner
  may preview.
- protocol 394: owner-side revoke of App file grants. `RevokeAppFileGrants
  {installation_id, operation_id?}` ends the caller's open file requests
  (`host.pick_file`, protocol 354) of that installation, or only the one named.
  An unanswered request's prompt closes; granted files the App has not
  imported are dropped, including one an import holds at that moment (an
  import that is already publishing still lands). The App reads the request as
  `expired`, and `files.import` of its grants fails `NOT_FOUND`; files it
  already imported stay in its private data. It answers `AppFileGrantsRevoked
  {installation_id, requests, files}`: the requests it ended and the unimported
  files it dropped. An `operation_id` that is not this installation's is
  `NotFound`; one that already ended ends nothing. Terminals: `/app file
  revoke INSTALLATION [OPERATION]`.
- protocol 397: agent substitutes are per-turn only. When a provider fails a
  turn — an error result, a structured error code (Codex `codexErrorInfo`,
  Claude `StopFailure`, OpenCode session errors), the provider process exiting
  mid-turn, or a provider timeout the kernel detects — the kernel reruns that
  same turn, as the same active prompt, on the agent's next configured
  substitute in order, and on the one after it if that also fails. A user
  cancel is not a provider failure, and a turn that completes is never rerun
  whatever its text says. Each rerun records a notice naming the cause, for
  example `This turn runs on claude-opus-5-5 because gpt-6.1-sol failed: model
  at capacity (server_overloaded).`; when no substitute is left the turn fails
  with its provider error. The substitute's provider run serves only that turn:
  the next turn starts on the agent's configured profile, and the agent's
  profile never changes. `AgentSubstituteAction` loses `Activate` and
  `Primary`; `AgentInstance` loses `primary_provider`, `primary_model`,
  `primary_effort`, `primary_account_profile`, `active_substitute_index` and
  `last_substitution`. An agent persisted on a substitute by an older kernel
  loads on its primary profile. Remote (leased) agents are not rerun on a
  substitute.
- protocol 407 adds `quarantined` to `AppWorker.phase` on the same local/relay
  path. A failed worker exhausting the supervisor restart limit (four consecutive
  failures) reports `quarantined`; failures one through three remain `failed`
  during restart backoff. The original `failure` diagnostic is retained, and
  `enabled` still means the user has not stopped the worker. Recovery requires
  the existing `ControlAppWorker` action `start`, which clears the failure count.
  Clients display "quarantined · explicit start required" and offer this action.
  The focused quarantine relay test covers the status boundary, durable
  explicit-start admission reset, and an unaffected neighbouring App; it does
  not dispatch the client-facing start request. Clients requiring this distinction
  depend on protocol 407; other web/native minimums need not change.
- App-bound local deployments (P1.20, no request or response shape change): a
  bound `local_runtime` deployment of a publication with a pinned App plan
  runs as a pinned independent copy on the owner's kernel, not in the source
  session. Starting it (`BindWorkflowPublicationDeployment`, recovery, a
  runtime restart) first verifies the package digest, then requires the
  owner's approved `PrepareDeploymentApps` consent for exactly that deployment,
  release and package digest (otherwise the bind fails), and then, idempotently:
  materializes a hidden session with runtime key
  `deployment:<deployment_id>:<release_id>` that keeps the publication's kind
  (an `event_based` trigger stays event-based); installs each pinned release as
  the deployment's own copy through the consent policy above (one install
  request per deployment, release and App; a copy of another release of the
  same data schema version is updated in place, a different schema version
  fails closed; an install that needs the owner's answer, fails or does not
  finish in two minutes fails the bind with the reason); moves the copy
  agents' App grants from the source installations to the copies;
  configures the plan's automations on the copies targeting the copy's
  publication, endpoint and queue; grants the copies the plan's generator
  connections (same owner and kernel: no new sign-in, no generator change);
  and recreates the plan's inbox routes on the same connections with the
  filters of the owner's routes. Handover: while a copy's route is active the
  owner's own route on the same event interest is paused (it accepts no
  occurrence, and its subscription claim is sent `active: false`); it resumes
  when no copy route claims that interest. Copies, routes, automations and
  grants the release no longer names are removed; the hidden sessions of the
  deployment's other releases are deleted, so binding a previous release
  (rollback) re-applies that release's plan; this is fail-closed, so a rollback
  that cannot apply leaves no copy running for either release. When applying
  the copy fails, the copy's routes are removed so the owner's routes resume.
  Every install request retries from the latest one it made: a spent request
  (failed, cancelled, or whose copy a `Stop` removed) moves on to the next, so
  a deployment can be stopped and started any number of times. Each App's
  install is awaited in turn inside the bind, so a bind of many new Apps can
  outlast a client's timeout; recovery completes it. `chariox serve source` then runs
  against the copy session; the source publication keeps the binding and
  records `deployment.app_copy_session_id`, and the copy's publication carries
  the same binding so its endpoint registration uses the deployment's stable
  tunnel. Recovery skips copy publications and re-applies the copy from the
  source. `ControlWorkflowPublicationRuntime` `Stop` of such a deployment
  uninstalls its copies with their data (and so their routes, automations and
  connection grants), resumes the owner's routes and deletes the copy
  sessions. The kernel also removes, on its runtime reconcile, the copies whose
  source publication was deleted (with its session), disabled, marked stopped
  or bound to another deployment; the owner's routes resume. Events an
  automation accepted but could not deliver are recorded in the App's log.
  App data is never copied from the owner's installations.
- protocol 377: App plans are per release, not pinned per publication. Every
  successful `ExportWorkflowPublicationPackage` by the owner (a new deployment
  release) reads the owner's current App set and packages that plan; the
  kernel records it by the export's package digest in
  `WorkflowPublicationDefinition.release_app_plans` (`{package_digest, plan}`,
  newest last, the last 16 kept) and `apps` is the latest plan. A granted App
  that is no longer installed fails the export. The deployment bind, recovery
  and a rollback (binding an earlier release) re-export with that release's
  recorded plan, so the package digest still verifies and each release runs
  with the App versions it was exported with; an App-bound release whose plan
  is not recorded fails the bind (a publication prepared before 377 keeps its
  single plan for all releases). A copy is updated in place to the release's
  App release; a newer data schema migrates the copy's data as any App update
  does, and a release with an older schema than the copy fails closed.
  `PrepareDeploymentApps` consents to the plan of exactly the requested
  package digest (unknown: `InvalidRequest`); when the owner already approved
  this deployment with exactly the same App releases (app, publisher, key
  fingerprint, package and capabilities digests) the consent is recorded
  approved without a prompt, and its install window starts then.
  `PreviewDeploymentApps` answers the plan the next release would package (the
  owner's current App set; `pinned` now means a release was prepared) and,
  with the new optional `package_digest`, that release's recorded plan as
  `release_plan`, each App with its stored release's capabilities.
  The deployment contract's `compatibility.minimum_local_daemon_protocol_version`
  is now the package format's protocol (367), not the exporting kernel's: the
  bind and recovery re-export a bound release and compare digests, so a kernel
  protocol bump must not change existing packages. It is raised only when a
  package needs a newer kernel to run. A release exported before 377 keeps the
  publication's single pre-377 plan after later releases record their own; a
  377 release whose plan was pruned (more than 16 releases ago) has none, so
  its bind fails with "no App plan recorded" and `PrepareDeploymentApps` and
  `PreviewDeploymentApps` refuse it. A publication that had Apps and uses none
  now (its last grant or feeding automation removed) packages and records an
  explicit empty plan (`apps: []`) for its next release, never the previous
  release's; a release whose plan names no App binds and runs from the source,
  with no copy and no Apps consent: `PrepareDeploymentApps` answers it `approved` at once, without a prompt or a stored consent. A release exported before the publication used any App (no plan recorded while later releases record theirs) is treated the same way.
- protocol 378: every successful owner `ExportWorkflowPublicationPackage`
  also records the release's inputs digest in
  `WorkflowPublicationDefinition.release_inputs` (`{package_digest,
  inputs_digest}`, newest last, the last 64 and the bound release's kept):
  the package digest of its files without the kernel's templates (`.env.example`,
  `run.sh`, `README.md`, `public/index.html`, `public/app.js`,
  `public/styles.css`), with `deployment-contract.json` counted without the
  fields a kernel upgrade changes (`package_id`, `artifact.content_digest`,
  `compatibility.minimum_kernel_version` and the template entries of
  `presentation.assets`). A kernel change to how the rest of the contract is
  derived (routes, credential slots, capabilities) still fails the bind of an
  existing release, which must then be rebound. The deployment bind and
  recovery verify a release with a recorded inputs digest by re-exporting it and
  comparing inputs digests, so a kernel upgrade that changes those templates
  (for example the contract's `minimum_kernel_version`) keeps its deployments
  bound; any change to the workflow's own files still fails the bind. A release
  without a record (exported before 378, or pruned) is verified by its whole
  package digest, as before.
- protocol 381: `AppInstallOperationStatus` phase `queued`. An install or
  update the owner (or kernel policy) approved stays `queued` until the kernel
  claims its start, usually while it waits for a free App worker slot (at most
  four Apps run at once); it is `starting` from the claim until it commits.
  Earlier kernels reported this wait as `awaiting_approval`, then as
  `starting`. Clients treat `queued` like any unfinished phase.
- protocol 392: critical approvals need the Chariox passkey (the encrypted
  vault's passphrase). A `RuntimeInteractionChoice` may carry
  `requires_passkey: true` (absent means false); only kernel-operation
  decisions set it (today the approve choice of an App's critical-action
  validation), and an agent's interaction that sets it is refused.
  `RespondToInteraction` gains optional `passkey` (a string, redacted in
  command projections, never logged or stored) and `passkey_remember_minutes`
  (1 to 15). Answering such a choice needs a passkey the kernel verifies
  against a pinned commitment to the vault key (the KDF parameters and a hash
  of the derived key, kept durably and taken from the vault the boot
  configuration names when the kernel first unlocks it or first sees a
  passkey that opens it; a later vault path or file change never moves it,
  only a passphrase change does, see below; the vault's unlock state is
  unchanged), or an open remember window: a verified passkey with `passkey_remember_minutes` accepts
  the owner's critical approvals without it for that long, in kernel memory
  only, independent of the vault's own unlock window. Otherwise the answer is
  refused with `PASSKEY_REQUIRED`; a wrong passkey with `PASSKEY_REJECTED`;
  after five consecutive wrong passkeys the owner's attempts are refused with
  `PASSKEY_RATE_LIMITED` for 30 seconds, doubling per further failure up to
  15 minutes. Without the encrypted Chariox vault the approval fails closed
  (`PASSKEY_UNAVAILABLE`). Denying needs no passkey, and a passkey sent for any
  other choice is ignored. Each check appends a durable
  `critical_approval.passkey` event (outcome only). `/credential vault
  manage` offers Change passphrase (`ManageCredentialVault` answers with
  action `passphrase_changed`; no request or response shape changes): three
  secret prompts take the current passphrase and the new one twice. For the
  boot vault this rotates the passkey: the current passphrase must verify
  against the pin, under the same limit; the pin moves with the re-keyed
  vault file through a durable `critical_approval.passkey_verifier_move`
  record that a restart settles from the file, so the two never disagree;
  every remember window ends; and a `critical_approval.passkey_rotation`
  event records the outcome only. Clients prompt for the
  passkey with hidden input only for a `requires_passkey` choice; to a remote
  kernel it travels inside the end-to-end encrypted relay request.
- protocol 344 and relay peer protocol 58 add `room_browser_available` to the
  home-authored remote extension manifest. The field defaults to false and is
  omitted when false. It advertises the Room's shared browser independently of
  the leased agent's execution placement. It does not grant authority: home
  validates current Room membership, worker/run binding, and Environment
  binding on every forwarded browser call. Client minimums remain unchanged.
  Successful Environment binding and deletion enqueue manifest refreshes for
  agents already leased in the Room, without waiting for another prompt.
  Refreshes share the leased-agent operation lane with grant updates and
  retries, and recompute the manifest after acquiring that lane. The binding
  operation does not wait for relay I/O. Until delivery succeeds, tools may
  remain hidden after binding or advertised after deletion; forwarded calls
  still validate the current binding at home. Stop and input release do not
  remove the Environment binding. Live validation must cover updates to an
  already-running agent, not only an Environment bound before agent launch.
- protocol 345 adds owner-authenticated, read-only
  `GetManagedEnvironmentReimageReceipt` and `ManagedEnvironmentReimageReceipt`.
  The home kernel reads Cloud's existing receipt route using its authenticated
  Cloud session and rejects a response for a different environment. This request
  does not admit a rebuild, authorize context transfer, or introduce another
  runtime authority. Clients using this request require protocol 345; existing
  web/native minimum versions remain unchanged. The request/response snapshot
  and managed-control drill cover owner/session admission, URL escaping,
  environment binding, and incomplete versus finalized receipt projection.
  `apps/cli/scripts/path1-cloud-reimage-capture.mjs` uses this shared request
  against the reviewed local home kernel. It checks the selected operation,
  generation and release binding and retains only allowlisted receipt fields
  in a new external mode-0600 file. It is not the full fresh-equivalent rebuild
  gate and does not independently verify Cloud's receipt digest.
- relay peer protocol 60 adds durable queued-steer receipts and the
  `ReconcileLeasedPromptSteerReceipt` operation. It carries the exact queued
  home prompt, target active home prompt, worker provider run, and execution
  lease. The existing `GetLeasedPromptReceipt` remains read-only. A receipt names the exact queued
  home prompt, target active home prompt, worker provider run, and execution
  lease, and reports `steer_dispatching`, `steer_accepted`, or
  `steer_rejected`. The worker persists `dispatching` before provider enqueue,
  changes it to accepted only after local dispatch accepts the input, and
  records rejection only when non-admission is known. After a lost steer reply,
  the home keeps the exact queue item durably held and queries only the current
  matching worker binding. It removes that item after an exact accepted receipt
  or releases it after an exact rejected receipt. Under the worker run lane,
  reconciliation records a durable rejected tombstone when no receipt exists;
  a delayed original steer then encounters that tombstone and cannot enqueue.
  Dispatching, stale, or conflicting receipts never replay or promote the uncertain item. The
  focused fake-relay regression covers lost-reply acceptance, restart hold,
  receipt reconciliation, and at-most-once worker input. The local daemon
  request and response shapes are unchanged, so client minimum versions do not
  change; home and worker kernels must both support relay peer protocol 60.
  Lease operations also bind the authenticated home daemon and sender key to
  the worker's execution lease. Leases created before that binding was stored
  cannot pass the new authorization check after an upgrade; the home must
  rebind them with a current peer protocol instead of reusing the old lease.
- relay peer protocol 61 adds `ResolveLeasedProjectEnvironmentSetupTarget` and
  `LeasedProjectEnvironmentSetupTargetResolved`. Before starting Project setup,
  the home kernel derives the selected worker from the agent binding and asks
  that authenticated lease worker for its actual platform. An explicitly
  supplied worker or platform remains an assertion and must match the resolved
  values; empty fields request resolution. The worker verifies the leased
  agent and home session/agent binding before replying. The local-daemon shape
  and client minimum versions do not change; remote Project setup requires
  both home and worker kernels to support relay peer protocol 61.
- relay peer protocol 62 gives original leased prompts a durable worker admission
  receipt using the existing `GetLeasedPromptReceipt` response. A receipt with
  no `target_home_prompt_id` and an exact `execution_lease_id` reports
  `steer_dispatching` before the worker starts provider admission, then
  `active` or `completed` after admission, or `steer_rejected` only when
  non-admission is known. A lost reply must be reconciled against the current
  leased agent and execution lease; an absent or dispatching receipt is not
  proof that resubmission is safe. Worker restart retains the receipt, so a
  delayed duplicate cannot launch a second provider prompt. The wire shape
  is unchanged, but the receipt's original-prompt semantics require both home
  and worker kernels to support relay peer protocol 62. Local-daemon client
  minimum versions do not change.
- relay peer protocol 63 adds
  `AcknowledgeLeasedProjectEnvironmentSetupDefinition` and
  `LeasedProjectEnvironmentSetupDefinitionAcknowledged`. When a leased worker
  generates a utility-origin Project definition whose persistence belongs to
  the home kernel, it keeps the setup attempt in `Preparing` and returns the
  definition in the existing setup status. The home persists the definition
  before acknowledging it. The request binds the leased-agent ID, operation ID,
  attempt, project ID, home session and agent IDs, and the definition digest;
  the response must echo the operation, attempt, project, and digest. The home
  checks the owner-scoped setup target and active binding. The worker accepts
  the acknowledgment only for its active attempt and lease, matching home
  session/agent and project, and a digest equal to both the staged definition's
  recomputed digest and its status digest. An identical acknowledgment is
  idempotent; a mismatch or conflicting repeat is rejected. Worker validation
  starts only after the matching acknowledgment; if it does not arrive within
  the existing 30-second wait, setup fails before validation. Both home and
  worker kernels must support relay peer protocol 63 or newer; a missing or
  older worker version is incompatible and requires rebinding. Local-daemon
  request/response shapes and client minimum versions do not change.
- protocol 350 adds optional `disk_layer_mb` and `disk_home_mb` to the Linux
  slice settings in the existing user-config response and coordinates the
  signed managed auto-stop quiescence HTTP contract. Quiescence adds no
  LocalDaemon request/response variant. Kernel-to-Cloud REST v1 uses
  `/v1/managed-kernels/auto-stop/quiescence/poll`,
  `/v1/managed-kernels/auto-stop/quiescence/ack`, and
  `/v1/managed-kernels/auto-stop/quiescence/release-ack`. Cloud must deploy and
  verify all three routes and their validators before protocol-350 kernels roll
  out. The legacy timer/direct auto-stop path must be disabled before either
  side is enabled; the producer and receiver must not be deployed independently.
  Missing routes, timeouts, malformed or unsupported v1 responses, and missing,
  invalid, or stale acknowledgements leave the stop pending and retain the
  admission fence. There is no legacy auto-stop fallback. The quiescence
  contract does not change web, native, or CLI minimums because clients do not
  consume it. The optional disk-cap fields do not change minimums for clients
  that do not use them; a client that reads or writes those fields must gate
  that capability at protocol 350.
- protocol 351 adds `CreateDisposableWorker`, `GetDisposableWorker`,
  `ReleaseDisposableWorker`, `KeepDisposableWorkerRunning`,
  `PrepareDisposableWorkerContextTransfer`, and `KeepManagedEnvironmentRunning`.
  Disposable selections bind `allocationId`, `homeKernelId`, and
  `homeRelayRealmId`. The authenticated home kernel derives Cloud account and
  session authority; clients must not supply credentials or account authority.
  Before mutating an existing allocation, the home reads it and verifies its
  allocation, home, and realm binding. Context-transfer tickets also bind the
  returned worker machine and kernel. Create preserves `clientRequestId` for
  Cloud idempotency; transport failure must not trigger an automatic mutation
  retry or a fallback to a different home or Cloud authority.
  Protocol numbers 344–365 were independently allocated on the Apps branch;
  a numeric minimum alone does not prove these controls exist. Protocol 366
  adds `RelayStatus.capabilities`, defaulting to an empty list when absent.
  Clients consuming these controls require protocol 367 and must query the
  selected home through its authenticated kernel connection before mutation.
  Require `disposable_worker_control_v1` for disposable controls and
  `managed_environment_keep_running_v1` for managed keep-running. Verify the
  response's daemon and machine binding; reject missing capabilities even on
  a numerically newer kernel. Relay discovery advertises the same markers but
  is not sufficient proof of the connected kernel's support. These are kernel
  implementation capabilities, identical on ordinary and managed kernels,
  not permission grants or an alternative to operation authorization.
  Other client minimums remain unchanged. Deploy the matching Cloud allocation,
  context-transfer, and keep-running routes before enabling these controls on
  a signed capability-bearing home, then connect the updated client. A 366
  release does not incorporate the divergent Apps branch or automatically
  authorize upgrades from its releases; signed compatibility must name proven
  predecessor contracts. The focused source checks
  are `ipc-disposable-worker-requests.test.ts`,
  `local/api/tests/protocol_shapes/disposable_worker.rs`, and
  `runtime/disposable_worker_control/tests.rs`. Live acceptance must create
  through the selected home, observe the returned allocation and worker
  identities, reject foreign-home selection, exercise keep-running and context
  transfer, and release with authoritative provider-resource deletion evidence.
  Source tests alone do not prove that live drill passed.
- protocol 367 adds guarded Unix control sessions. Legacy Unix IPC remains one
  length-prefixed request, one response, then EOF. For disposable-worker controls
  and managed-environment keep-running, the client sends
  `{"GuardedControlSession":{"version":1}}` on one socket. The kernel dispatches
  ordinary `RelayStatus` and replies with
  `{"session":{"version":1},"response":{"RelayStatus":{"status":{...}}},"error":null}`
  without closing. After validating capabilities and kernel identity, the client
  sends exactly one guarded control request on that same connection. The kernel
  uses the ordinary local caller/router and closes after its response. Frames
  retain the 1 MiB limit and 30-second I/O deadlines; the TypeScript client also
  bounds the whole exchange by its request timeout. Unsupported negotiation, EOF,
  timeout, or capability mismatch fails closed, with no fallback connection or
  automatic mutation replay. Numeric versions never replace capability checks.
  This describes the pre-KA framed Unix transport. KA protocol 404 replaces
  that listener with the shared kernel websocket at `ws+unix://`, admitted by
  OS process identity and access grants. Protocol 451 grants ordinary authority
  throughout the local kernel, including its managed execution environments.
  First-party terminal control uses the authenticated TCP or relay websocket
  path; external Unix grants cannot attach to another kernel.
- protocol 402: every connection has a class from a fixed vocabulary:
  `terminal` (the kernel's local token on TCP loopback, or a relay client with
  a user id), `external_agent` (reserved for access grants, not assigned yet),
  `kernel_agent` (an agent the kernel launched, by its per-run runtime MCP
  bearer), `host` (`CHARIOX_KERNEL_LOCAL_AUTH_TOKEN(_FILE)`), `relay_peer`
  (another kernel or a hosted service, by its relay identity) and
  `unauthenticated` (neither: a laptop connection without its token in log
  mode, a relay client without a user id). The kernel assigns it at admission,
  records it on the caller and in command traces, and each
  `critical_approval.passkey` event names it as `connection_class` (null for
  the kernel's own callers). A `RespondToInteraction` `passkey` from a
  `kernel_agent`, `host`, `relay_peer` or `external_agent` connection is
  refused with `PASSKEY_NOT_ACCEPTED` before verification (an `external_agent`
  on the Unix socket gets `kernel_access_human_only`, EXT-UX-05): it is not
  audited and does not count toward the owner's limit. Nothing else changes; which
  connections answer as terminals is unchanged until enforcement.
- MP-08 / MP-10 / MP-11, protocol 538 (peer 146): every
  `passkey_prompts_changed` projection also includes `kernel_now_ms` and
  `closed`. Each closure identifies a previously projected `session_id`,
  `interaction_id`, `kind`, and `expires_at_ms`, with the kernel's explicit
  `reason`: `expired`, `answered`, or `revoked`. Closures are scoped to the
  subscription's authenticated owner and never replayed. Clients anchor
  countdowns to kernel time plus monotonic elapsed time, and show expiry
  notices from the authoritative closure rather than inferring why a request
  disappeared. Reconnect starts with the current set and no historical toasts.
  Sudo interactions and their passkey prompts carry optional `sudo_request`:
  `requester_name`, `agent_name`, `session_name`, `task_summary`, full `task`,
  optional `grant_id`, and `terminal_id`. These are presentation facts, never
  authority. The default view shows names and the short quoted task; full task
  text and identifiers stay inside bounded, scrollable Details. External sudo
  also projects the OS-established `requester`. Authority and answers remain
  on the existing pending interaction and fresh-passkey path.
- protocol 403: passkey popups (kernel access plan D1). Every passkey prompt
  is a kernel-owned pending interaction; today each critical approval is one.
  It is projected as a popup to every terminal connected as its owner,
  attached to its session or not: every subscription, session or waiting
  room, local or relayed, of a connection that may submit a passkey
  (`terminal`, and `unauthenticated` until enforcement) carries the new event
  `passkey_prompts_changed { prompts: [PasskeyPrompt] }` with the prompts
  pending for that connection's user. It is sent when the subscription starts
  (possibly empty) and whenever the set changes, and is never replayed. A
  `PasskeyPrompt` holds only what the kernel registered: `kind`
  (`critical_approval`), `session_id`, optional `session_alias`,
  `interaction_id`, `title`, `message`, `approve_choice_id`,
  `refuse_choice_id`, `requested_at_ms` and `expires_at_ms`. In a shared
  session only the decision's owner gets it. It is answered with
  `RespondToInteraction` on its session and interaction: the approve choice
  with `passkey` (and optionally `passkey_remember_minutes`), or the refuse
  choice without one, from any of the owner's terminals. The first verified
  passkey or refusal resolves it and the prompt leaves every terminal's set;
  a later answer is refused with `PASSKEY_ALREADY_ANSWERED` without
  verifying, auditing or counting its passkey. Passkey answers are verified
  one at a time and each holds its turn until its answer is applied, so of
  two simultaneous right passkeys only the first is checked. A wrong passkey
  answers nothing: the prompt stays open, and the failure is audited and
  counts toward the lockout as in protocol 392. A kernel decision that
  requires the passkey must have exactly one approve choice (marked
  `requires_passkey`) and one refuse choice. At its deadline the prompt
  leaves the set, a passkey sent for it is no longer checked, and the
  decision times out to whoever raised it. Clients no longer ask for the
  passkey inside their approval panels; it is typed only into the popup.
- protocol 404: process-bound external agent access over the existing
  `local_socket_path`. The kernel serves the same websocket envelopes on a
  Unix socket with mode 0600 in an owned 0700 directory. Its default address is
  `/tmp/chariox-<effective uid>/<sha256>.sock`: the full SHA-256 covers the
  domain `chariox-unix-socket-v1\0`, lexically normalized absolute config home,
  a NUL separator, and the retained endpoint kernel ID from the registry (even
  when the runtime announces a canonical slice reference). This keeps maximal
  slice identities and deep
  homes below the OS address limit and separates kernels in different homes.
  CLI discovery uses the same derivation; TCP refusals name the actual socket.
  `CHARIOX_DAEMON_SOCKET` remains an explicit override; startup rejects addresses
  exceeding the platform byte limit before touching the filesystem. It rejects other
  UIDs, `Origin`, and bearer authorization headers. macOS identifies the
  peer with `getpeereid` and `LOCAL_PEERTOKEN`, including the audit token's
  process version. Linux uses `SO_PEERCRED` and the process start time.
  Every use checks the process identity again to prevent PID reuse.

  An unapproved Unix peer can only send `RequestKernelAccess` with
  optional `holder_pid`, `term`, `no_wait` and `reason`. The reason is display text.
  A dedicated Room agent's card names the agent and its Room from the provider record.
  Pending status reports when the owner request expires. Denial and expiry have distinct outcomes.
  The holder
  must be the peer or an OS-verified ancestor. The kernel raises an owner-only
  passkey popup. Its copy is one short kernel-written question (grant: "<name> (an external agent) wants access to this machine and your other machines. Allow?"; extension: "<name>'s access ends in N minutes. Extend?"); `<name>` is only a harness recognised by exact configured path, otherwise "An external agent". The popup shows no pid, path, process start, version or scope; those stay in `requester` and the audit stream. No session must exist. Access popups use the kernel-wide interaction routing id `kernel-access`; this is not a session or grant scope.
  `RespondToInteraction` on this routing id returns `KernelAccessDecisionResponded { interaction_id }`, with no session projection.
  Grant and extension prompts have kind `access_grant` or `access_extension`,
  `term` (protocol 568), and `max_lifetime_minutes`. Protocol 470 adds an optional
  `requester` object to both `RuntimeInteraction` and `PasskeyPrompt` for grant
  and extension decisions, established from the same OS-verified holder:
  `executable` (full path), `pid`, `process_start_id` (opaque decimal string,
  Linux start ticks or macOS unique process ID), `process_exec_version` (macOS
  exec version, zero on Linux), and optional `provider_harness` (a registered
  provider id from the kernel provider table). Harness recognition matches the configured native
  executable (including Codex's official npm native package); unknown paths
  omit it. This field is attribution, not vendor/signature attestation or new
  authority. Text remains display-only, with quoted/escaped executable paths;
  clients must never parse requester identity from it. Clients do not render it
  in the popup. New access
  requests and kernel-wide approval replies require protocol 470; refusals
  remain supported on protocol 451 and legacy session-scoped replies retain
  their existing route. Other client/relay/native minimums are unchanged.
  MP-08 / MP-10 / MP-11 focused drill:
  `python3 apps/cli/scripts/live-kernel-access-requester-drill.py --kernel <built-kernel> --cli <compiled-cli> --codex-profile <approved-product-linked-profile> --source <commit> --output <external-evidence-dir>`.
  This real outside-Codex drill refuses the grant through TUI keyboard input,
  never approving access or changing a shared provider login. `--local-cli`
  is supplementary regression evidence only, not provider acceptance.
  Approve needs a fresh
  terminal passkey; the critical-approval remember window never applies.
  The owner may choose a lifetime through the approve answer's numeric
  `custom_reply`. Refuse needs no passkey.

  `KernelAccessGranted` returns public `KernelAccessGrant` metadata, never
  a credential. Protocol 451 removes `session_id` from this metadata. A grant
  authorizes the live holder and its OS descendants across the whole LOCAL
  kernel: every ordinary session/global request a terminal can make, including
  session creation/attachment, agent prompts/spawns, workflows, App installs and
  bindings, routine approvals and Vault use through kernel-owned flows.
  A kernel-launched agent receives authority only from a grant the owner approved
  for its own dedicated provider process. It does not inherit an outside grant
  held above the kernel. Normal ownership and membership checks still apply.
  The holder cannot answer critical/passkey-required approvals or payments,
  mint/extend grants, change the passkey/access configuration, read/export
  secrets, or issue kernel-peer requests. Protocol 568 lets the holder reach the
  user's other machines through this kernel's gateway (below); it never receives a
  relay token, key or Cloud credential. Internal leased-worker execution remains
  the local kernel’s responsibility.
  A holder may request `/sudo` for a local agent in any local session; each
  request requires a fresh terminal popup confirmation. No remember window
  applies and the holder never submits the passkey or becomes a sudoagent.

  `ListKernelAccessGrants` and `RevokeKernelAccessGrant { grant_id }` are
  available to terminals and local grant holders and scoped to the caller's owned grants; a null grant id
  revokes all of them. Expiry, explicit revoke, holder exit,
  passkey rotation, and kernel shutdown revoke authority. Idle subscriptions,
  queued commands, cached replies, and event replay check live authority.
  Workflow controls also recheck after provider-lane and cancellation-settlement
  waits; remote workflow cancellation carries the same command authority.
  Direct router paths retain the canonical grant/request too. Setup cancellation
  rechecks after ordering gates, Meta cancellation retains authority, and local
  PTY input and remote terminal sends recheck before enqueue.
  Capability closures recheck before blocking shell/file/artifact effects. Room
  controller commands recheck after relay discovery/enqueue and local blocking
  waits; browser mutations recheck execution-gate and action-admission waits
  before execution and home-state completion. Invalidated queued actions are
  retired without execution. Stale remote binding recovery retains authority
  through the app lock and worker discovery, before lease/account/agent creation
  or home binding persistence. Local controller jobs recheck under the supervisor
  ownership lock; computer helpers recheck inside their blocking process queue.
  A Unix connection binds to its first approved or admitted grant and never
  switches authority. Fresh connections prefer the holder’s own eligible
  process grant over an ancestor’s. There is no session-based selection or
  response filtering. Session end does not revoke a local-kernel grant.
  Grants stay in memory. Only a grant that lasts until its holder exits
  survives a restart, under the same id and event inbox, while the same
  process (pid, start time, uid, executable) still lives; a timed grant ends.
  Durable grant events record metadata and outcomes (a granted event also
  records the holder's process identity, which a restart checks again); terminal-answer and passkey verification
  events correlate by interaction id. They contain no passkey or bearer.

  TCP and relay access requests return a pointer to the Unix socket; neither
  transport can use a grant. Existing TCP token and tokenless log-mode
  behavior remains until enforcement. `LocalIpcClient` supports
  `ws+unix:///absolute/socket`. `chariox access request
  [--holder-pid <pid>] [--until-exit | --minutes <minutes>] [--socket <path>]` waits for
  the popup and prints public grant metadata. MP-08 / MP-10 / MP-11: the default
  holder is the nearest installed official provider in the CLI launcher's
  OS-verified ancestry, including native Codex behind its npm launcher. Unknown
  programs retain the grandparent fallback and the External program label.
  Selection preserves exact PID/start/exec identity and grant admission fences.
  Terminal controls are `chariox access list`,
  `chariox access revoke <id|--all>`, `/kernel access list`, and
  `/kernel access revoke <id|all>`.

  EXT-UX-05: a Unix peer's refused request names its reason, in the error `code`
  with one plain sentence as `message` (no PID, path or grant id; the
  serialized error shape is unchanged): `kernel_access_human_only` (critical
  approval, passkey, secret, authority or remote-kernel action: owner-only),
  `kernel_access_not_covered` (the peer is not the approved holder or one of its
  sub-processes, including a sibling that names the holder's PID),
  `kernel_access_ended` (the grant expired, was revoked, lost its holder or ended
  with the passkey; the message says which, and the holder, or its sub-process,
  asks again), `kernel_access_unconfirmed` (retryable: the kernel could not read
  the caller's process just now; nothing ended, and only a confirmed exit of the
  holder ends an until-exit grant) and `kernel_access_already_granted` (a second
  access request while covered).

  Protocol 641 (peer protocol unchanged) adds `CoverKernelAccessProcess { pid, start? }`,
  over the Unix socket only. A caller the grant covers names a background process it
  started; the kernel reads the process's identity itself (pid, start time, executable)
  and the grant then covers that process, and the programs it starts, until the process
  exits or the grant ends, even after its parent is gone. There is no token to copy.
  The reply is `KernelAccessCovered { grant_id, process: { pid, start, executable } }`.
  The target must be a running process of the kernel's user that the grant reaches now:
  the holder, a covered process or a descendant of either. `start`, when given, must be
  the target's start time. A cover adds no authority and cannot be used from a sudo
  window. A grant covers at most 16 named processes. Each refusal has its own code:
  `kernel_access_not_covered` (the caller is not covered), `kernel_access_ended`,
  `kernel_access_cover_gone` (no such running process), `kernel_access_cover_identity_changed`
  (`start` differs), `kernel_access_cover_kernel_process` (the kernel or a process it
  started), `kernel_access_cover_outside` (not reached by the grant, another user, pid 1)
  and `kernel_access_cover_limit`. `KernelAccessGrant.covered` lists the running covered
  processes (`pid`, `start`, `executable`) in `ListKernelAccessGrants` for every client.
  The audit log records each `covered` and `cover_ended` (`process_exit`) with the grant
  id and the process. A grant that lasts until its holder exits keeps its covered
  processes across a kernel restart, each re-checked by identity. A process that forks
  twice gets a new pid and can't be named. CLI: `chariox access cover --pid PID`.

  Protocol 1040 (peer 463, row 819) adds `CoverKernelAccessJob { name }`, over the Unix
  socket only. An OS-covered external grant holder or owner's agent covers a scheduled job
  it set up under a service manager (`launchd`, `cron`, `systemd` timer) whose runs start
  outside the agent's process tree. `name` is 1–128 visible characters (`kernel_access_cover_invalid_job`
  otherwise; up to 16 per grant/run, `kernel_access_cover_limit`). The kernel writes a random
  mode-0600 file under `<private_runtime_state_root>/access-jobs/<job_id>.access`, keeps only
  its SHA-256 digest in memory and audit (`job_covered` / `job_cover_ended`), and replies
  `KernelAccessJobCovered { grant_id, job: { job_id, name, file } }`. A scheduled job passes
  `CHARIOX_ACCESS_JOB_FILE=<file>`, which the CLI sends in the `x-chariox-access-job` header
  over `ws+unix://` only (same-UID `SO_PEERCRED` required; rejected on TCP and for
  kernel-launched processes). Covered jobs enforce the parent grant's exact boundaries
  (`HumanOnly` refused; recursive `CoverKernelAccessJob`, `CoverKernelAccessProcess`, and
  `RequestKernelAccess` refused), appear in `KernelAccessGrant.covered_jobs` (`{ job_id, name }`,
  no secret or file path), survive kernel restarts for `--until-exit` grants while the holder
  lives, and are unlinked and invalidated (`kernel_access_ended`) when the grant or run ends.
  CLI: `chariox access cover --job NAME`.

  Protocol 1012: a grant holder answers the person's cards for them. `RespondToInteraction`
  from a local grant holder, from the same agent forwarded through the person's gateway, or
  from an agent driving a Room through reach settles any open card of the person, in any of
  their Rooms and from any agent depth, except the cards the person keeps for every choice:
  secret entry (credential prompts, secret inputs, hand-offs), Vault unlock, passkey choices
  (access grants, sudo, critical approvals), Vault card payments, App confirmations (an App's
  person-confirmed action and a remote assistant's App action, rows 1177 and 1182) and any card
  marked critical. Those are refused with
  `kernel_access_human_only` and stay open; outside events carry them as pointers and every
  other card as a question. `ListOwnerInteractions {}` (terminals and local grant holders)
  answers `OwnerInteractionsListed { interactions }`, oldest first: each `OwnerInteraction` has
  `session_id` (absent for a card outside any Room, such as an App's host offer while a user view
  is open, which the holder answers with `AnswerUserDomainInteraction`), `interaction_id`,
  `title`, `message`, `choices` (`id`, `label`),
  `reply_choice_id` for a text reply and `person_only` (the reason) on a card only the person
  answers. An answer for the person adds a Room notice `<agent> answered "<title>" on the
  owner's behalf: <choice>.` (a card outside any Room has no Room to tell), and
  `interaction.answered` records `answered_for_owner_by`.
  CLI: `chariox interaction list`, `chariox interaction answer ID CHOICE [--reply TEXT]`
  (both take `--kernel NAME`).
  A stalled turn's decision (**Agent stalled**: Resume, Cancel, Start fresh; id
  `provider-stall-…`) shows in its agent's pane instead of as a card and is marked critical for
  its severity only. A command that stands still raises the same kind of decision (**Command
  stands still**: End command, Keep waiting) once none of its processes has run for ten minutes
  while a tool call waits for it; End command ends that command alone and the turn goes on.
  Either one is listed and answered like a card: it is in `OwnerInteractionsListed`
  with no `person_only`, and outside events carry it as a question, so an agent acting for the
  owner recovers a stalled turn with `chariox interaction answer` (row 931).

  Kernel user config settings are live runtime policy. Set/unset is supported;
  unset restores the default. An extension popup is raised at the notice
  time and a verified answer starts a new term. These terms apply to
  external-agent grants only (default 8 h, at most 24 h); an older config
  outside that range is clamped at load with a warning, never refused.

  ```toml
  [kernel_access]
  grant_default_minutes = 480
  grant_max_minutes = 1440
  grant_extend_notice_minutes = 5
  request_timeout_minutes = 10
  ```
- protocol 412: local access enforcement.

  TCP websocket admission now requires the generated local token. Missing, wrong,
  malformed and stale credentials receive HTTP 401 before command dispatch. Its
  body names `<state>/kernel-local-auth/<port>.token` and the configured
  `ws+unix:///absolute/socket` endpoint. `LocalIpcClient` reports that diagnostic
  as a non-retryable `authentication_failed` error. It continues reading the
  private token file for each reconnect; managed host-token kernels retain their
  existing admission behavior and owner-decision reply routing. Hosts remain
  unable to submit passkeys or answer credential prompts. Remember-window
  approvals are restricted to the terminal class; host controllers cannot use them.
  If the generated token file cannot be written or the listener address is
  unavailable, startup fails before publishing local presence. First-party
  clients send the local token only to loopback endpoints; direct LAN access,
  including a non-loopback `CHARIOX_KERNEL_HOST`, is unsupported. Physical
  devices use the Cloud/relay path.

  Terminal authority follows the admitted `terminal` connection class, rather
  than the command transport source. Only that class may submit a passkey or
  receive owner passkey popups. Unauthenticated Unix peers can only request
  access; approved external peers keep the process-bound, whole-local-kernel grant
  path from protocol 404 and cannot answer approvals. Relay identities,
  per-run runtime MCP admission and the publication gateway keep their existing
  credential paths. No first-party minimum version rises: token-aware clients
  also work with older log-mode kernels, and this change adds no request or event
  shape that a client requires.

  Focused validation: `runtime_transport::tests::laptop_kernel_websocket_enforces_local_tokens`,
  `runtime::command::tests::terminal_status_requires_the_admitted_terminal_class`,
  `runtime_transport::tests::kernel_access_grants`, and
  `apps/cli/scripts/lib/private-kernel-local-auth.kernel-test.mjs` (set
  `CHARIOX_LOCAL_AUTH_KERNEL_BINARY` to the candidate binary). The private-kernel
  drill checks both state-root conventions, control/event lanes and token rotation
  without provisioning any provider account. Grant/passkey drills use temporary
  test vaults. The owner's real passkey sitting remains separate.
- protocol 413: terminal `/sudo <prompt>` raises a fresh-passkey popup of kind
  `sudo`. The resulting authorization is kernel-memory state, attached to one
  exact provider turn; yield and interruption consume its ephemeral binding.
  Queued sudo never enters the durable prompt queue. `KernelAccessGrantsListed`
  gains `sudo_turns`, public entry/terminal/agent/run/prompt attribution without a
  credential or time expiry. `RevokeKernelAccessGrant` also revokes sudo entry
  handles; a null id and passkey rotation revoke queued entries and interrupt
  running sudo turns. The existing runtime MCP exposes `chariox_kernel_request`
  to a live sudo turn. Critical replies use the shared interaction authority and
  append `kernel_access.sudo_approval` receipts naming the turn and human entry.
  No spawned/forked agent inherits elevation.
- protocol 415: a live external grant holder may send
  `RequestKernelSudo { agent_id, prompt }` over the Unix socket. The kernel
  resolves the exact local target agent and its session and raises the same `sudo`
  popup, naming the OS-established executable/PID, target/session and full
  requester-supplied prompt. Only host terminals answer it. The outcome is
  `KernelSudoRequested { agent_id }`; no passkey is accepted from the requester.
  `KernelSudoTurn.requester` optionally carries public grant metadata; its
  `terminal_id` names the winning host terminal once authorized. Pending external
  entries require a live grant through final dispatch and expire if unanswered.
  Rotation, revoke all and session end revoke these entries as well. `/meta`
  retains delegation-only behavior for one release and emits a notice pointing
  to `/sudo`. See `KERNEL_SUDO.md` and `scripts/kernel-access-sudo-drill.sh`.
- protocol 484 (MP-08/MP-10/MP-11 A04) replaces the one-turn authorization with
  a finite window. The `sudo` popup carries `lifetime_minutes = 60` and
  `max_lifetime_minutes = 480`; the approve answer's `custom_reply` selects 60,
  120, 240 or 480 minutes (absent means 60), anything else is refused. The
  window starts at the fresh verification and is bound to one owner-authorized
  task: with room agent tools it covers that task's kernel-correlated
  continuations across waits and wakes; without them, its first turn only.
  `KernelSudoTurn` gains `task_id`, `duration_minutes`, `expires_at_ms`
  (display only; authority uses the kernel's monotonic deadline, never
  serialized), `revision` and `warning_sent`. `RuntimeSession.sudo_windows`
  projects live windows only to each window's owner; other members see none. `ExtendKernelSudo { session_id,
  attachment_id, entry_id, revision }` (host terminal only) raises one
  fresh-passkey popup (`kernel_operation_id` `<entry>:extend:<revision>`); on
  approval the expiry becomes now plus the chosen duration and `revision`
  increments; the response is `KernelSudoExtended { turn }`. Stale revisions,
  expired, revoked or restarted windows are refused. Agents can no longer answer
  any interaction: `chariox_kernel_request` and every `KernelAgent` caller are
  refused `RespondToInteraction`, `chariox.meta.resolve_runtime_interaction`
  and its aliases are removed, and `kernel_access.sudo_approval` is retired.
- serving either a live source trigger or a deployed package MUST validate
  provider/model bindings, extension requirements, and credential requirements
  before it accepts traffic
- if a packaged provider/model is unavailable, a deployment binding may
  substitute another available provider/model without mutating the package
- Cloud publication deployment is a control-plane record plus a runtime backend.
  It is not a new workflow authority and does not replace the kernel-owned
  publication runtime session.
- v1 Cloud deployment supports two backend modes:
  - `local_runtime`: a public publication ingress routes to a user's local
    `chariox serve` process over an outbound connector
  - `hosted_container`: a public publication ingress routes to one Docker
    container per deployment on the publication runner
- OpenShip-managed Chariox Cloud APIs own deployment records and control commands
  only. Runtime publication traffic should terminate at the dedicated
  publication ingress and route from there to the active backend.

Workflow run history queries:

- `ListWorkflowRuns` is a bounded keyset-paginated query. Clients MAY provide
  `limit` and the opaque `cursor` returned by an earlier page.
- `WorkflowRunsListed` returns the selected `workflow_runs` plus an optional
  `next_cursor`. The absence of `next_cursor` means the history is exhausted.
- the kernel merges bounded hot, durable-history, and in-progress legacy
  migration pages. It MUST NOT replay or scan the complete lifetime run history
  to serve one request.
- legacy terminal runs remain readable until their normalized durable migration
  transaction commits; a failed or interrupted migration MUST NOT hide them.

Publication deployment record:

- `deployment_id`
- `account_id`
- `mode` (`local_runtime` | `hosted_container`)
- `slug`
- `public_base_url`
- `status`
- `publication_id`
- `publication_alias`
- `workflow_id`
- `endpoint_id`
- `hook_id`
- `transport`
- `package_digest`
- `runner_id`
- `backend_target`
- `runtime_session_id`
- `credential_profile` or credential state
- `last_health_at`
- `last_error`

Deployment records are operational metadata. They must not contain provider
auth secrets, Chariox Cloud user session credentials, workflow prompt payloads,
artifacts, outputs, or traces.

Public deployment URL contract:

- HTTP triggers are rooted at `public_base_url`
- `GET /` opens the human/browser-compatible viewer or form
- `GET /<prompt>` invokes the workflow with an address-bar prompt path
- `POST /invoke` invokes the workflow from a form or API request
- `GET /.well-known/chariox/publication/status` returns publication status

Workflow trigger V1 exposes HTTP GET/POST only. SSE remains an internal HTTP
progress mechanism and is not a selectable trigger type. Agent tool servers and
kernel/relay transport channels are independent of the workflow trigger model.

The external contract is the same for `local_runtime` and `hosted_container`.
The caller should not infer execution location from the URL.

Publication invocation envelope:

- `publication_id`
- `hook_id`
- `invocation_id`
- `transport`
- `endpoint_id`
- `queue_ref`
- `input`
- `artifacts`
- `mode`

The invocation envelope is created after hook transport parsing. It should be a
kernel-native structured value, not only a JSON string submitted through the
ordinary prompt compatibility path.

Publication event direction:

- every accepted publication invocation should have a stable `invocation_id`
- events should cover at least `queued`, `started`, `partial`, `final`, and
  `error`
- events MAY also include `trace` when the publication explicitly exposes
  workflow traces for the node and trace level that produced the record
- trace fanout is governed by a per-node publication policy, not by transport
  defaults; if no policy is present, trace events are not exposed
- trace levels are `output_summary`, `assistant_messages`, `thinking`, and
  `tool_use`
- `thinking` trace events are sourced from provider reasoning chunks persisted
  on the active `WorkflowNodeRun.thinking_traces` list while the workflow node
  prompt is running
- each `trace` event must include `invocation_id`, `workflow_run_id`,
  `node_id`, `node_label`, `agent_id`, `agent_alias`, `level`, `sequence`,
  `timestamp_ms`, and a structured `payload`
- trace filtering is part of the publication runtime contract: clients and
  publication gateways must not infer or expose hidden workflow internals
  beyond the policy
- HTTP triggers share one viewer HTML app. The viewer renders output/status on
  the left and exposed traces on the right.
- HTTP can invoke from an address-bar GET path or from the shared viewer form;
  result pages receive publication progress through the internal SSE stream.

Publication trace exposure policy:

```json
{
  "trace_exposure": {
    "nodes": {
      "node-a": ["output_summary", "assistant_messages", "thinking"],
      "node-b": ["output_summary", "tool_use"]
    }
  }
}
```

Trace exposure policy is evaluated per workflow node. Nodes without an explicit
entry expose no traces. Unknown node ids or trace levels fail publication or
serve-time validation before a server accepts traffic. Trace policy is fixed by
the publication artifact; changing exposure requires republishing or creating a
new publication.

Human HTTP renderable output:

- a final workflow output whose message parses as `{ "kind": "html", "html":
  "..." }` is renderable HTML for `human_http`
- the split viewer must render that HTML in a sandboxed `iframe srcdoc` in the
  left pane, replacing the textual output/status region
- generated HTML must not be injected directly into the publication viewer DOM
- the right trace pane remains visible and continues to show exposed traces
  after the generated HTML is rendered
- Agent Apps generalize this renderable-output model. A future generalized
  response output can represent serving an app route, returning JSON, redirecting,
  applying overlays, invoking app actions, or emitting persistent patches while
  still remaining a workflow output interpreted by the publication server. See
  `docs/AGENT_APPS_CONCEPT.md`.

Remote terminal and Cloud invocation:

- remote Chariox terminals invoke an HTTP trigger through its configured ingress,
  not by bypassing that trigger and directly calling the workflow endpoint
- when a local-only HTTP trigger is invoked remotely, the kernel/relay may tunnel
  the HTTP request and response between the remote terminal and the local server
- the relay remains transport-only and must not inspect workflow prompts,
  artifacts, outputs, or published transport payloads
- Cloud publication ingress forwards HTTP and its internal SSE progress stream
  to the active backend target and must preserve streaming semantics.
- Chariox Cloud should not proxy runtime publication streams. It may create,
  list, start, stop, and observe deployment metadata, and the web terminal may
  embed `public_base_url` in the central panel.
- If the active backend is unavailable, HTTP returns an unavailable page or a
  structured invocation error as appropriate to the request.
- Hosted containers receive scoped deployment/runtime identity only. They must
  not receive a general Chariox Cloud user account token.
- Publication images and packages must not include provider credentials. Real
  provider hosted-container validation may use a staging credential profile
  mounted by the runner; arbitrary-user provider login and credential onboarding
  are a separate product phase.

Workflow output direction:

- a workflow run may emit zero or more outputs
- outputs are a run-level concept first; strict graph-level exit points are deferred
- entry and output may be handled by the same node when the workflow design requires it

Workflow/agent binding direction:

- creating a new agent MUST NOT implicitly add it to existing workflows
- deleting an agent MUST NOT implicitly remove workflow nodes or edges
- workflows should preserve nodes whose agents are missing and mark them unavailable until repaired

Queue and turn direction:

- each workflow agent should have an inbound queue
- turn start should use a kernel-owned `consume_input_messages` tool
- output validation should use a kernel-owned `validate_output_messages` tool
- workflow turn delivery acknowledgment should use a runtime-owned `ack_workflow_turn` operation
- a running turn should not re-open its input set mid-turn; newly arrived messages remain queued for a later turn


## 5.0 Capability, Session, Workflow, Security, and Versioning Details

Detailed capability API baseline, Workspace Live Sync coordination, provider control operations, session/attachment semantics, workflow contracts, security semantics, compatibility rules, versioning strategy, and cross-platform terminal conformance now live in [PROTOCOL_CAPABILITY_SESSION_WORKFLOW.md](PROTOCOL_CAPABILITY_SESSION_WORKFLOW.md). Keep this main protocol document focused on scope, lanes, native provider behavior, envelope shape, current transport baseline, and command/workflow message direction.

MP-08: Local daemon protocol v371 adds the kernel-owned, value-free Project environment manifest query and environment input contract. Candidate B v370 shutdown observation remains a v370 client dependency. Project values resolve only inside the exporting kernel and never enter manifest projections.


MP-08 / MP-10 / MP-11: The Project environment feature stays at local protocol 371 and moves relay peer 64 to 65 for authenticated leased Project environment installation. Interactive slice/M28 start requests opt into the shared kernel-owned Ready-to-move RuntimeInteraction; API requests default to unattended decisions. Review projections contain names, use sites, sources and decisions only. Missing values use the existing secret reply path to Vault or remain named as skipped inputs. Exported Project values are sealed to the authenticated target/context; the target resolves launch bindings locally. Provider-neutral user rules travel in the kernel context, while provider home transfer carries credentials only.

MP-08 / MP-10 / MP-11: Local protocol v373 and relay peer v66 add lease-bound worker Environment query/Adjust, explicit selected private-file retrieval, and source-worker export/reuse. GetProjectEnvironmentManifest.agentId selects the execution kernel. Pending interactions are projected in Room list activity, including unattached utility sessions. CreateSlice.source_slice_ref selects a running home-owned Docker slice of the same Project/repository selection; its actual worker refreshes the manifest and seals values directly to the next worker, while the existing development exporter captures its owned mounted repository snapshot. The home routes the opaque sealed layer and does not decrypt worker values. The target binds subsequent leases to its existing Project state without source contact. Reaching the source is required only for explicit retrieval of a previously omitted private file. Imported manifests and source receipts are independent private target state; values remain absent from public projections. Metadata-only Codex utilities use ephemeral native threads and settle through native item/completion events, without durable turn-list reads.

MP-08 / MP-10 / MP-11: Ordinary local prompt admission and leased-worker reuse resolve the exporting kernel's current Project bindings before reusing an idle provider process. Changed bindings retire the idle process before native conversation resume, releasing Codex's thread writer; active turns are never replaced for environment changes. Native TUI refresh reports that the TUI must restart when its selected inputs change. Account activation merges native credentials without dropping Project bindings. Secret-file length changes do not trigger metadata discovery; incremental discovery preserves kernel-owned unchanged selections, while unsupported names/locators remain rejected. Automatic queued-turn promotion and native-TUI refresh require further validation before acceptance.

### MP-08 / MP-10 primitive MCP results (protocol 375)

Runtime script results may be any JSON value. The shared MCP response producer
wraps non-object values as `{ "result": <value> }` before serializing both
`structuredContent` and its text representation. Object results retain their
existing fields; image extraction is unchanged. This follows the
[MCP structured content contract](https://modelcontextprotocol.io/specification/2025-06-18/server/tools#structured-content).
The correction is shared by ordinary and worker provider runs. Local protocol
375 records the serialized result correction; relay peer protocol remains 67.
Web/native minimum versions remain unchanged because they do not depend on this
MCP-only behavior. Provider-free transport/script tests are focused source
proof, not MP-08 or MP-10 acceptance on a signed fresh Path-1 release.

### MP-08 / MP-10 terminal workflow event authority (protocol 376)

Terminal `workflow_run_updated` events come from the kernel's archival update
stream exactly once per recipient. Hot-session snapshot diffs publish only
nonterminal workflow runs; they cannot duplicate the archival terminal event.
The focused WebSocket terminal-transition drill verifies Running, Completed,
durable lookup after archival, and absence of duplicate terminal updates.
Serialized fields and the relay peer contract are unchanged by this correction. Existing web/native
minimum supported versions stay unchanged because this restores the existing
terminal-event contract without adding a required client field or operation.

### Protocol 405: native approval origin

Native approval producers capture `NativeInteractionOrigin` before an asynchronous handoff.
`RequestNativeProviderTurnInteraction.origin` is required; runtime interactions forwarded over
relay carry the same `native_origin`. The origin identifies a kernel prompt or native turn
and its provider run. Workspace trust uses the explicit `provider_startup` scope.
`RemoteNativeInteractionContext.home_prompt_id` freezes the matching home prompt while the
worker prompt still matches. The home kernel never substitutes its current prompt.
Stale requests resolve as `timed_out` with no choice or reply, without applying timeout
defaults or publishing an answerable approval. Pending approvals are withdrawn on turn,
provider, agent, or session termination; all terminal projections receive the removal and
withdrawal notice. The Claude native approval client requires protocol 405; display-only
clients require no new minimum.

Managed Codex/OpenCode approvals retain the actor's original kernel prompt identity.
Codex approval `turnId` must match its active provider turn; OpenCode permission
`tool.messageID` must belong to its active user message. Native turns use the recorded
provider turn identity. Events without a usable turn/message identity are denied rather
than borrowing the currently running turn (including legacy Codex approvals without a turn ID).

`RequestNativeProviderTurnInteraction` and relay `forward_native_turn_interaction`
replace the previous unbound request variants. Older kernels reject these unknown variants
instead of silently ignoring origin fields; the native client reports a protocol-405 minimum.
### Protocol 409: App clipboard copy-out and link opening

`host.clipboard_write {text}` and `host.open_link {url}` on the App worker SDK
channel create a pending, owner/installation/generation-bound offer:
`{operationId, state:"pending", expiresAtMs}`. Room App views expose
`window.chariox.host.writeClipboard(text)` and `openLink(url)` through the same
host methods, after the kernel validates the view binding and generation.
Neither backend nor view code performs the host action itself. There is no
clipboard-read method. Clipboard offers require the signed `capabilities.clipboard: ["write"]` declaration;
link offers need no separate capability. Neither requires external-file access.

Clipboard text and each of its JSON/visible escaped representations are limited
to 256 KiB, so the complete trusted prompt fits one terminal projection. URLs are limited to 8 KiB, must
be absolute HTTP(S) URLs with a host, and cannot contain whitespace, control
characters, backslashes, invisible Unicode formatting or nonempty userinfo
(username/password). The exact submitted URL is shown and returned without
normalization; the prompt also shows its parsed ASCII destination host (punycode
for IDNs). Each installation may have
four unanswered host offers; they expire after five minutes, or when its
active generation changes or it is uninstalled. Settled payloads are dropped.

The file-export prompt pump projects one `RuntimeInteraction` to the owner's
terminals (local TUI, remote TUI and web), with id `app_host_<operationId>` and
kernel subject `host_action:<operationId>`. It shows the exact URL or an escaped,
complete representation of the offered text, plus a Decline choice and no
approval on timeout. App views and agents cannot settle this prompt.

An explicit human gesture in a trusted terminal sends
`AcceptAppHostAction {session_id, operation_id}`. The kernel validates a human
client, owner, showing session, pending interaction, generation and deadline,
and arbitrates this take against decline/expiry under the existing interaction
lock. It returns `AppHostActionAccepted {operation_id, action}` once:
`action` is either `{kind:"clipboard_write", text}` or `{kind:"open_link", url}`.
A generic `RespondToInteraction` can decline but cannot take the offer; clients
must use this dedicated acceptance path. Stale, declined, expired, foreign or
already accepted offers fail without returning a payload. No owner, URL or
text can be supplied by the accepting client. Acceptance consumes the offer;
a failed host action or lost reply requires a new App request.

The offer's card carries **Accept** (`accept_host_action`) next to **Decline**: a client's Accept sends `AcceptAppHostAction`
(the same request `/app host accept` sends) and does the action it returns; answering the card with that choice id through
`RespondToInteraction` is refused. These cards say who asks, for what and on which machine, in the sentences of
`docs/runtime-card-types.json`; a text terminal adds its own command line. The file-share card likewise carries **Choose files** (`choose_files`, answered by
`GrantAppFile`) and the file-save card **Save file** (`save_file`, answered by `SaveAppFileExport`); neither is a reply.

The accepting terminal performs the action on its own machine. TUI users type
`/app host accept` after closing the approval panel selects the sole pending
host offer in the attached session only when it matches the last offer displayed
in that terminal's approval panel. Unviewed/replaced offers require re-opening
the panel or an explicit ID. An offer from an owner's user-domain App Tab is a
detached owner decision with session `""` (listed by `/app view approvals`);
the TUI takes it only by explicit ID, sending `session_id: ""`. Multiple offers require
`/app host accept OPERATION`. Copying uses the renderer-backed OSC 52/native
clipboard helper and always shows the escaped text as a visible fallback
because OSC 52 has no acknowledgement; link opening
uses the existing default-browser shim and always prints the exact URL. Web
clients must copy with `navigator.clipboard.writeText` from a trusted click,
open a new tab with `noopener`, and show a visible fallback on failure. They
must preserve browser user activation across kernel settlement (for example,
show a fresh Copy/Open button after successful settlement). App iframe/Room gestures only create offers and never
count as the human's acceptance. Clients exposing acceptance require protocol
409; unrelated clients keep their existing minimum version.


### Protocol 416: expired App receipt refusal

Protocol 416 adds `AppRequestFailed {code: "receipt_expired"}` for an
  evicted owner-scoped App control command identity. Controls keep durable
  at-most-once response receipts for the newest 512 identities. On admission
  pressure the least-recently-used eligible identity can be evicted only when
  all its receipts are older than the existing 24-hour command retention
  window; pending effects and unknown-age receipts are protected. Replays
  update access order without extending that window. A synced SHA-256 identity
  marker is committed before removing a response, and survives restart and
  compaction: an evicted replay is refused and never re-executed, including
  stop and uninstall. Marker storage is bounded to 50 MiB; reaching the bound
  refuses new receipt-bearing work rather than deleting replay fences; fresh
  Stop/Uninstall controls retain their capacity exception. In-memory markers
  use fixed-size 32-byte digests under this separate storage bound. CLI, TUI and shared web
  shell display an explicit receipt-expired message and do not retry it.
  Once an identity is evicted, a protocol416 fence in the response journal is
  preserved through compaction. Legacy kernels fail closed on that journal
  rather than redispatch an expired identity after rollback; their App control
  requests report storage unavailable until a supporting kernel is restored.

MP-08 / MP-10 / MP-11: a human's direct endpoint invocation records the authenticated
invoking user atomically with queued admission in kernel-private durable metadata.
Private run reads, snapshots and updates recognize that immutable creator proof;
room ownership alone does not expose another user's or agent's private runs.
The proof survives kernel restart and endpoint edits without adding a client or
relay field. Legacy runs without creator proof remain fail-closed.

### Workflow completion notifications (MP-08 / MP-10 / MP-11)

Private same-user workflows are a second notification source kind beside Apps.
The kernel emits successful final output or failure bare status once per run, with
recorded subject/trigger provenance and optional declared output fields. Subscription
filters use the shared AEGS equality/any-of semantics at source and target. Bindings
and receipts generalize `app_automations` / `app_outbox` with source kinds `app_event`
and `workflow_completion`; both use the existing App pump and ordinary durable queue
handoff. App-specific signature/capability admission remains in the App adapter.

These owner-bound messages use the shared current relay peer protocol version:
`ListWorkflowNotificationSources`,
`SubscribeWorkflowNotifications`, `UnsubscribeWorkflowNotifications` and
`DeliverWorkflowNotification` over the existing E2EE channel. The original
452/82 contract is included in the integrated 513/121 union; those introduction
versions are not the current admission floor. Picker discovery reuses
Room list kernel inventory; Cloud stores no workflow directory or event data.
ACK means durable target acceptance, not run completion. Seven-day default / 1–30-day
TTL and kernel-derived ancestry apply. Repeated target workflow identities drop
with a diagnostic. Deletion/transfer leaves pending records to expire. See
`EVENT_TRIGGER_PROTOCOL.md` for shared commands, bounded payloads, migration,
source availability and the deferred workflow-owned run-scoped subscription design.

MP-08 / MP-10: triggering metadata and optional subject pass through as opaque
generator values; the kernel does not construct domain-specific subjects. Every
App automation and workflow binding has `delivery_mode:queue|inject` (default queue).
Injection retains the original durable admission until steering acceptance, joins
ancestry to the selected run, and falls back to ordinary queue on idle/ended turns
or multiple active workflow runs. Subscribers always belong to workflows.

### Waiting entry (MP-08 / MP-09 / MP-10 / MP-11)

A workflow entry, gated or not, whose entry node dispatch is refused for a
provider account the user can fix, and for which no configured substitute can
run, stays `Ready` and is retried, so it resumes once an account is fixed or its
usage resets. `WorkflowNodeRun.waiting_account` names the account and
`waiting_until_ms` is the earliest reset any of the agent's profiles names; both
are absent while nothing waits or no time is known. The Room gets one notice
when the wait starts or changes, not one per retry. Its `WorkflowNodeRun.waiting_reason` names why, as a fixed kernel class:
`provider_profile_unavailable`, `provider_profile_unverified`,
`provider_profile_unauthenticated` or `provider_profile_usage_exhausted`. It is
never error or provider text; clients show their own phrase for each class. The
field is absent while nothing waits and is cleared on dispatch. The wait ends at
the gate entry's own `deadline_ms`, if it has one: the run then fails with the
same refusal an ungated invoke returns. The shared Landing 7 protocol pair carries the field.

### MP-08 / MP-09 / MP-10 / MP-11 — transitional durable agent lifecycle (A02)

Local 1006 / relay peer 445 removes the idle-wake counters from task snapshots.
Repeated timer acknowledgements and continuations keep the task live.

Local daemon protocol **452** adds `RuntimeSession.agent_tasks`; relay82 is inherited
from #885. The room agent tools surface publishes
`chariox.events.subscribe/subscriptions/inbox/ack/yield/blocked`. Tools require the
current task and prompt IDs; hidden turn context supplies both. Independent
user prompts retain separate task records. Work can be working, waiting on
admitted named sources (a goal adds a future deadline), blocked on an explicit owner
action, done, or owner-cancelled. Cancellation is never successful completion.

Obligation/registration, wait intent, event admission and delivery intent commit
through the shared SQLite writer. Native provider settlement commits the wait;
a result racing it remains in the inbox. In the same running turn after yield,
`inbox` and `ack` still work. A second yield or a new timer is refused with the
accepted wait's reason. If the agent handles the last outcome before the turn
ends, settlement can finish the wait immediately. Done requires public output and no
unresolved obligation, except open watched processes, jobs, terminal watches and
delegates: the turn ends done and their end wakes the agent as an `after_turn`
event. For any other unresolved obligation one persisted correction is permitted;
another invalid end blocks on one kernel-owned interaction. A successful outcome that comes too late
for those turns to read wakes the agent as an `after_turn` event; the last one also ends the work.
Provider failures also block.
The kernel sweeps every 30 seconds; 15 minutes without progress notifies
attached/reconnecting clients; uncertain submission escalates after 2 minutes
without replay.

`send_agent_message` adds `urgent=false` and `reply_requested=false`. Default
messages wait behind busy turns in the event inbox. Urgent delivery targets the
exact running turn and rechecks after acquiring its provider lane. Rejected or
unsupported steering defers to a later wake; uncertain attempts remain pinned
and preserve recipient FIFO. Explicitly stopped receivers retain pending items.
Structured delivery is accepted only by the existing exact finished-submit
receipt; enqueue and inbox ACK never substitute for provider acceptance.
Reply opt-in registers one correlated result obligation; ordinary messages
request no courtesy response. Legacy PR1 dispatch intents migrate idempotently
as blocked obligations requiring exact reconciliation, without guessing success.

Leased recipients (MP-08 / MP-09 / MP-10 / MP-11 A10, local protocol
485, relay peer 83): the home kernel orders and delivers their events through the existing leased prompt
dispatch. The worker's exact acceptance is the delivery receipt; a lost reply
is reconciled from `ReconcileLeasedPromptReceipt`, never a second turn; only a proven
worker rejection returns the event to pending, and the retry uses a new home
prompt id because the worker fences a rejected one.
`ReconcileLeasedPromptReceipt {leased_agent_id, home_prompt_id, execution_lease_id}` (relay peer 460,
row 787) is the mutating reconciliation: the worker answers with its receipt for the exact home prompt
under the home binding's execution lease, and when it has none it records `AdmissionRejected(not_received)`
under the admission lock, so a submit that arrives later is refused and the home settles the turn once
with that reason (no automatic replay, except once right after a broken direct link, below). A worker that no longer holds the leased agent (a restart, a
dropped lease) and kept no receipt of the prompt answers `not_received` for that lease too, once the
caller's retained binding authorizes it. Its admission of a prompt the restart interrupted, left
`Dispatching` or waiting for memory, it settles durably too: `not_received` before the prompt's provider
run was bound, `interrupted` after, when the turn may have started. The home settles only on this encrypted answer after its usual
receipt checks; a relay error, which the relay reports before the worker's key is checked, keeps the
prompt in reconciliation.
When the direct link broke before the answer to a submit and the relay did not repeat it, the home first asks
the worker, for up to 30 s, with `GetLeasedPromptReceipt`. It sends the prompt once more, under the same
prompt id, only on the worker's own word that it never arrived: the worker holds the leased agent and has no
receipt, or, when that agent is gone, it answers `not_received` to `ReconcileLeasedPromptReceipt`; the home
then renews the agent first. No answer, any other answer or a second broken link sends nothing and leaves
the prompt in reconciliation.
`GetLeasedPromptReceipt` stays read-only; the lease probe relies on it changing nothing. A leased turn's completion
settles the home task as a local turn does, so delegators wake, and a leased
run's `chariox.events.*` calls are forwarded home over `ForwardMetaRuntimeTool`
with its current lease, worker run and running home prompt. Watched processes
remain local-only. `UpdateLeasedSudo {leased_agent_id, home_prompt_id, grant:
{entry_id, revision, remaining_ms, initial}}` installs, renews or ends
(`remaining_ms` 0) the worker fence of a home sudo window for one exact leased
home prompt; the worker lists and forwards `chariox_kernel_request` only under
it and the home rechecks its own window on every call. A worker that lost the
window refuses a non-initial renewal and the home ends the window. PR3
supplies process/timer watcher sources. The real-provider/hosted validation
matrix remains the acceptance gate.
### Protocol 418: user-domain App views

`OpenUserAppView`, `ListUserAppViews`, `CloseUserAppView`,
`GetUserAppViewFrontend`, `CallUserAppView` and `SubscribeUserAppViews` address
ephemeral owner-scoped App view instances with no session, Room or slice.
Bundles contain only verified signed frontend assets; page calls retain the
existing durable App tool/host-action path and omit the optional SDK
`room_id`. The owner snapshot subscription includes detached kernel
`RuntimeInteraction` decisions. `AnswerUserDomainInteraction` uses the
existing terminal/passkey gate and shared pending-interaction authority;
a detached passkey popup has an empty session routing field. Room App views
retain their existing protocol. See [App views without a session](MULTIDOMAIN_APP_VIEWS.md)
for host isolation, lifecycle and migration. No relay-peer shape changes.

### Kernel Cloud ownership, protocol 491 (MP-08 / MP-10 / MP-11)

Ordinary Cloud enrollment is kernel-scoped. `CloudRelayProfile` exposes `kernel_id` and `kernel_enrolled`, and omits credentials and human-session fields. `CloudRelayConnected` exposes status/profile, without the kernel relay token. `ResolveKernelClientConnectionRequest.public_key_thumbprint` binds an owner's exact-target terminal grant to the receiving CLI identity. Remote requests must prove the claimed encrypted sender key. Kernel owner checks apply below every client; shared-session membership does not confer directory or enrollment authority. See [kernel ownership auth](KERNEL_OWNERSHIP_AUTH.md) for persistence, migration and acknowledged unlink semantics. The embedded local response union is fenced by coordinator-allocated relay peer protocol 101.


### Cloud-free terminal pairing, protocol 491 (MP-08 / MP-10 / MP-11)

`TerminalPairingLinkJoined.kernel_pairing=true` confirms that this exact kernel admitted the terminal's encryption key. A self-hosted join returns no Cloud relay JWT; the operator token continues to admit relay transport. The encrypted request sender must match the requested SHA-256 key pin. The kernel redeems only a hash of a pairing link it issued, bound to its kernel ID, relay URL, terminal ID and expiry. The same key may retry; a different key cannot consume an already redeemed link. Grants live in kernel-private `terminal-grants.json` (0600), and have no fixed lifetime. The terminal's existing private encryption key is its proof; no Cloud session or refresh credential is involved.

Every self-hosted terminal request, subscription, event emission and replay checks the current kernel grant. Revocation immediately denies new requests and stops forwarding events, including on existing subscriptions. The relay remains transport only; relay peer protocol 101 carries the numbered local response union. Unpaired transport clients may redeem a kernel-issued terminal link, but may not obtain runtime inventory or subscribe. Cloud terminals retain their existing scoped relay admission path. CLI profiles reuse their private key on restart.


Scoped self-hosted relays require separate operator-issued KERNEL and CLIENT transport tokens. A terminal pairing link replaces a scoped kernel transport token with the noncredential marker `operator-client-token-required`. The terminal supplies its CLIENT token with `--relay-token-env`; explicit transport credentials take precedence in either flag order. The kernel-issued key grant provides runtime admission, without giving the terminal a scoped kernel credential or issuer secret.

A local-dev browser terminal (`CHARIOX_RELAY_URL`/`CHARIOX_RELAY_TOKEN`, no Cloud profile) is paired by the trusted loopback local browser service (the `chariox-cloud` local-browser terminal server on `:44120`). On bootstrap it pairs the browser's persistent, non-extractable encryption key through the owner-authenticated loopback kernel socket (`CloudRelayStatus` → `ListPairedClients` → `CreateTerminalPairingLink` → `JoinTerminalPairingLink`), reusing an existing grant for the same key; pairing is serialized per kernel. A browser that cannot store its key pairs it as `Local browser session`, and the service revokes earlier `Local browser session` grants, so only the newest unstored key stays admitted. It skips pairing for non-loopback targets, Cloud-enrolled kernels, and kernels below protocol 491, which do not require grants. A revoked key is refused, not re-paired; revoke a browser with the normal paired-client revoke command (`client revoke <client-id>`).

### Provider account portability preflight, protocol 491 (MP-08 / MP-10 / MP-11)

`PreflightProviderAccountPortability` accepts only `providerAccounts` selection
metadata and, since local 1013, the launch's `kernelContext`. The ordinary kernel owner gate applies to local and relay callers;
shared-session membership, another realm, and kernel peers cannot use it. The
kernel checks the selected accounts through the existing provider-native managed
context exporter and discards the exported bytes. Success is
`ProviderAccountPortabilityPreflightPassed: {}`. Neither request nor response
contains credential values or human Cloud authority.

The signed-in terminal runs this preflight on its source kernel before selected
provider-account creation or reimage spends human Cloud authority, including
before the reimage STOP. Cloud HTTP still uses the terminal's private, renewable
client session. Export, transfer, import and launch remain kernel-owned and
revalidate the actual selected credentials; an acknowledgement is not a durable
transfer capability. Unsupported kernels fail with the protocol-491 diagnostic
before Cloud mutation. This addition uses the coordinator-allocated protocol
491 with relay peer 101 for the embedded local response union.

The focused boundary drill is the Rust test
`provider_account_portability_websocket_drill`: it sends actual terminal
WebSocket frames through the ordinary router and provider-native export paths
with disposable synthetic Codex, Claude and OpenCode profiles. It establishes
local protocol/portability behavior, not live provider login, provisioning or
fresh-machine MP-10 acceptance.
### Own machine enrollment (local 971 / relay peer 420)

`IssueOwnMachineEnrollment {}` (the machine names itself; there is no label) replaces `AddSshMachine` and
`RemoveSshMachine`; Chariox no longer installs a kernel over SSH. Only the
kernel's owner (and an agent or external client acting under the owner's sudo
window or access grant) may send it. A request that names another user, such as a
guest's agent, is refused before Cloud is contacted.

The kernel asks Cloud for a user-bound, single-use `owner_managed_machine`
ticket with its per-kernel credential and a ten-minute life. Cloud returns the
public address of the Setup script with the ticket. The response is
`OwnMachineEnrollment { enrollment: { command, expires_at } }`, where `command`
is one line for the new machine's own shell: it downloads the Setup script and
pipes the ticket to `--enroll` on stdin, so no process argument carries it. The
command is the only place the ticket appears; the kernel logs nothing and
keeps this response out of its command-result files. A Cloud without a
configured installer address makes the kernel revoke the ticket it just issued
and refuse with that reason.

Setup installs the kernel, redeems the ticket once through the ordinary
`/auth/kernel/enroll` exchange and the machine enrolls under the owner's
account; a second use or an expired ticket is refused. The new variants need a
local-971 kernel and client; relay peer 420 carries the changed embedded unions.
The managed-upgrade list is [629, 636, 971].

MP-07 / MP-08 / MP-11 self-setup reuses the owner-managed install core and
existing device enrollment; local 479/relay 73 are retained. Generic Setup
creates a separate user service/root/ports and invokes a pre-daemon stdin
bootstrap. Kernel device flow uses the existing `KERNEL` start/poll exchange,
public verification URL/code and #888 key/machine/owner profile admission.
Browser codes use the same ticket poll variant on a fresh independent identity;
no ticket travels in CLI argv/environment/files or terminal requests. The
ambiguous browser-code case on an existing enrolled root fails closed. Human
terminal login and kernel enrollment retain separate credentials. Cloud remains
approval/ticket/directory control plane; authenticated local readiness and the
ordinary encrypted relay/runtime paths remain kernel-owned. See
[Setup implementation](../apps/setup/README.md) for lifecycle and evidence limits.

### Encrypted subscription rebinding (local protocol 491; MP-08 / MP-11)

A relay subscription ID identifies one encrypted event binding, not the logical
session or attachment. Each fresh binding gets a distinct ID, even when the
client retains its relay identity. Session reconnect retains the acknowledged
event cursor and session/attachment IDs. Inventory reconnect requests a current
baseline because its events are not replayable. Concurrent UI/recovery callers
join one binding attempt; a live binding on the same socket is reused. Clients
remove the previous ID from event lookup before publishing the new key. Late
old-ID ciphertext cannot decrypt with, reject, or advance the replacement stream.
The relay envelope and peer frames are unchanged.

Focused regression drills: `node --test
packages/kernel-client/dist/ipc-relay-sender-pinning.test.js` after building the
kernel client, and Cloud's `browser-kernel-subscription-rebind.test.js` after
compilation. The latter uses real WebCrypto to deliver old ciphertext during a
replacement ACK and races two resume callers. Real acceptance additionally
requires hosted WSS drop/blip/reconnect at DPR 1/2 and the built TUI, retained
lists, cache reconciliation, unique bindings and zero decrypt failures.

### Retired kernel human Cloud controls, protocol 491 (MP-08 / MP-11)

Kernel enrollment stores a kernel credential and cannot authorize human account
operations. The old pairing, session invite/member/collaborator, managed-machine
control and disposable-worker Cloud control requests are retired at the allocated
490-to-491 ownership boundary. Their wire variants remain recognizable for an
existing `Error` response with `code=client_cloud_authority_required`, rather than
a raw deserialization failure. No request/response shape or protocol number is
added by this correction. Context transfer execution, portability preflight,
enrollment, terminal key grants and runtime operations remain kernel-owned.

Web uses its authenticated browser account for these Cloud controls. The shared
shell accepts `ShellExecutorDeps.cloudAccountClient`; embedding clients supply
their private authenticated Cloud adapter. The real TUI wires its terminal's
`CloudClient` into that seam. With no client login, shared `cloud` commands report
that login is required before creating any local invite. `/relay cloud pair` and
`pair-machine` are retired; use `/client invite` for a terminal and independent
`/cloud link` enrollment on the receiving kernel. Neither caller credentials nor
human session tokens are sent to or persisted by the kernel.

## MP-08 / MP-10 / MP-11 combined App Tab DOM mirror contract (517 / peer 125)

Coordinator-allocated local protocol 517 combines the App Tab call, grant and
input-attribution contract with DOM mirror v2 author CSS, text, live controls,
compact deltas, per-document protection, native density, long-poll credits and
resend. Mirror reads retain the shared per-viewer input ordering. Clients enable
App echo pipelining only at the allocated ordering floor 516 or later; the
v2 renderer requires 517 to admit inert layout-attribute deltas on opaque tiles. Old clients keep their existing
minimum-version checks. App authority remains in the kernel App host; Cloud
projects the kernel's Tab and surface geometry.

The combined request snapshot is browser-mirror-517.json with a canonical SHA-256
shape guard. Run the installed signed Todo App through the real /app open client
flow, Notes and presented-glyph DPR1/2 drills from MULTIDOMAIN_DOM_MIRRORING.md.
These tests supplement exact-head review and real hosted acceptance.
### MP-08 / MP-10 / MP-11: Room Computer access (local 461, peer 92)

Room membership grants Computer control by default, and the owner has no per-agent switch for it (local 1015 removed `revoke_grants`, `grant_room_computer`, `list_grants` and `subscribe_grants`). The kernel checks only that the agent is not archived at input admission; queued dispatch and active cancellation still end with the agent's run, and workers retain the existing authenticated Room peer binding.

Slice Computer accessibility uses the existing controller and native AT-SPI backend through bounded `chariox.slice_accessibility` snapshots and `chariox.slice_target_action` actions. Handles belong to an observer and tree revision; stale or foreign handles fail closed. The controller joins the desktop session's private D-Bus address, scopes visible processes to the desktop user, applies the current observation policy and routes target actions through the normal Room Action ledger and cancellation path. The relay remains encrypted transport only.

### MP-08 / MP-10 / MP-11: protected desktop display (local 474, peer 96)

A human terminal subscribes with `KernelBrowser` Computer `display_subscribe`,
its current native `surface_id` and generation, video codecs, bounded bitrate,
and DPR 1 or 2. The kernel returns the native source identity and physical
geometry alongside the existing numeric controller generation and viewer lease.
Only this new desktop viewer requires protocol 474. Agent MCP retains bounded,
on-demand protected observations and cannot subscribe to continuous video.

The owned user-domain desktop uses the shared XDamage/XShm source, video encoder,
credit window and encrypted CXD1 relay transport. It has no separate streaming
service. Kernels built with `native-display` read the owned desktop root with the
kernel's own native worker (`--display-native-worker`, desktop mode: XShm, x264,
private raster slots and packet files, as for the browser display); others use
the Python XShm helper. Before any encode, export or client sees a readback it is
masked against native accessibility snapshots: the helper takes one before and
one after its read; the native path binds a readback between the last snapshot
that ended before it began and one requested after it arrived, all agreeing,
with at most 200 ms unobserved (otherwise it is masked whole or read again).
Unknown ownership, uncovered or unproved windows, incomplete trees, changed
trees and registered private state fail closed. Protection changes retire
capture and encoder state before acknowledgement. This does not assert that the
live protection matrix has passed.

A human actor's Desktop ownership (takeover or human Computer input) lasts while
one of its desktop video leases is live. Relay clients have no gone event: a
lease lapses 60 s after the last display request on it, or ends on unsubscribe,
and the kernel then retires that actor's Desktop ownership before admitting
other input. Viewers release ownership before closing; a reopen awaits that
acknowledged release.

Multiple admitted viewers share one protected capture source. Each lease remains
bound to its authenticated terminal, native generation and controller generation;
disconnect, expiry and last-viewer close release its resources. Per-credit
cancellation does not own the encoder lifetime. The existing display attach,
next and unsubscribe operations address these leases. This section adds no
relay frame of its own; its events use the display encoding below. Peer 97
remains unused.

Display event encoding (local 466, peer 96). This encoding applies to
`kernel_browser_frame`; terminal output has its separate CXT1 encoding above.
Other events stay JSON. On the local WebSocket display events are
binary messages; over the relay they are the encrypted plaintext. The format is
`CXD1`, a big-endian u32 header length, the JSON event header naming its
segments, then the raw segment bytes in order. JSON plaintexts never start with
`CXD1`. These events are sent only on a display delivery: a local
`display_subscribe` or a relay subscribe with scope `kernel_browser_display`. Clients
that never register display delivery never receive `CXD1`. Peer 96 adds an
optional `CXR1` WebSocket binary relay envelope, negotiated with the
`chariox-relay-binary-v98` subprotocol: `CXR1`, a big-endian u32 header length,
a JSON routing header of at most 4 KiB, then 16 B to 1 MiB of ciphertext. The
relay reads only the routing header. Kernels fall back to JSON/base64 for older
relays or receivers and for events over 1 MiB. Rollout: deploy a web bundle
that decodes `CXD1` before kernels at 466 or later serve it Browser display;
an older bundle cannot parse these frames.

Protocol 722 / relay capability 98 keeps a negotiated CXR1 event binary above
16 KiB. Bounded `CXB1` frames contain four magic bytes, then big-endian u32
transfer ID, byte offset and total logical binary byte length, then raw event bytes. The
whole frame is at most 16 KiB; every non-final payload is exactly 16,368 bytes.
Text and binary transfers share the existing four-transfer / 128 MiB assembly
budget and monotonic transfer IDs. Receipts remain text `transport_ack` frames
with the accepted next byte offset. A complete CXR1 event of at most 16 KiB
retains its following zero-byte text checkpoint. No fragment enters event
admission or decryption. The relay stays opaque to ciphertext, and negotiated
binary events never become JSON/base64 envelopes merely to cross the chunk
boundary. Non-binary connections retain their encrypted JSON transport.

Protocol 722 / capability 98 also carries successful encrypted RPC replies as
`CXR2`: four magic bytes, a big-endian u32 JSON header length, a strict header
of at most 4 KiB, then raw ciphertext (at least the 16-byte authentication tag).
The whole logical message is bounded by the existing 64 MiB limit and uses the
same CXB1 credits and acknowledgements. The daemon header names `relay_request_id`;
the client header names `request_id`. Both include `kind`, `sender_public_key`
and the 16-character base64 nonce. Identifiers are nonempty and at most 1,024
bytes, keys at most 256 bytes. Errors remain JSON. The relay normalizes the
daemon reply through the existing pending-request owner check before replacing
the relay request ID with the client request ID. It never decrypts ciphertext.
No encrypted peer protocol shape changes; peer version stays 239.


The shared presenter accepts desktop pixels only at the exact admitted physical
geometry, with CSS dimensions divided by the selected DPR. It converts viewer
coordinates to native coordinates and routes input, takeover and release through
the existing kernel Computer admission and actor ledger. Browser viewports retain
their existing path. A Cloud client must expose the native source and use this
shared presenter before the desktop feature is user-visible.


### MP-08 / MP-10 / MP-11: shared display resumption (local525 / peer133)

`KernelBrowser` commands `display_suspend` and `display_resume` carry only
`subscription_id` and numeric `generation`. They address the existing shared
Browser/Desktop display producer, including region producers using that stream.
They are human terminal operations; provider MCP cannot invoke them. A prior ID
is a resume hint, never an admission credential. Resume repeats current terminal
admission, caller ownership, controller generation, protected source/document
binding and protection policy checks. Revocation, source replacement or a changed
policy refuses resumption and retires the retained producer.

Suspension keeps the encoder and a bounded independently decodable protected
frame in the shared motion queue for at most five seconds. Repeated suspension
cannot extend that grace. An unannounced transport loss can resume only within
five seconds of the last admitted display request. Resume replaces the delivery
ID, resets its sequence and fences old outstanding credits; encrypted relay
delivery uses fresh packet nonces and a new delivery registration. Old packets,
opening grants and input gestures are never replayed. Explicit unsubscribe,
terminal retirement and expiry retain their permanent cleanup behavior.

The shared presenter keeps the painted canvas on transient teardown and exposes
a bounded resume hint to its application adapter. A replacement passes that hint
through `display_resume` before registering the fresh delivery. Only adapters
using this behavior require local525. Older adapters retain their existing
minimum versions. Desktop ownership moves atomically from the old viewer lease
to the new one after admission; suspension bounds that lease to the same grace.
It does not take control anew or change session membership, attachments or history.

Snapshot/hash: `mp08_mp10_mp11_display_resumption_525_133_snapshot_hash`.
Shared producer/presenter lifetime tests supplement the required hosted live
network-change drill; they do not establish its one-second repaint gate.

### MP-08 / MP-10 / MP-11: combined delivery registration (local 535 / peer 143)

A client that feature-detects local 535 may send one ordinary `ClientSubscribe`
with scope `kernel_browser_display_resume`, the 525 hint as `session_id`, numeric
old generation as `attachment_id`, a fresh relay subscription ID and its admitted
viewer key. `resume_from_event_id` must be null: this is never event replay.
The existing authenticated relay caller and pairing checks still apply. The
relay treats both display scopes as opaque CXR1 delivery; it has no resume policy.

The kernel repeats current display admission. For Room leases the home sends
`RoomSharedDisplay.command={op:"resume_attach"}` to the exact bound worker,
which invokes existing 525 `DisplaySessions.resume` and ordinary `display_attach`
under the same protection/capture barriers. This neither opens a replacement
producer nor creates another input authority. Home and worker rotate the lease
only on the validated new binding. The encrypted registration reply contains
`{ok:true,display_attached:true,binding:<resumed binding>}`. The home queues this
reply before starting the sender-bound pump with independent-frame credit;
subsequent acknowledgements retain the existing push contract.

Clients retain at most eight early encrypted events and 8 MiB while establishing
the new binding, then recheck current socket, target, key and binding before
delivery to the installed presenter. Presenter registration also retains a
bounded initial frame batch so its listener transition cannot discard the key.
Failures and close clear these batches. Kernels without 535 support refuse the
new scope; 525 adapters continue their separate resume/attach path. There is no
replacement-open retry or cursor-based shortcut. The new snapshot/hash is
`mp08_mp10_mp11_display_registration_535_143_snapshot_hash`; the 525 snapshots
remain unchanged. Source tests do not establish the ≤ 1 s live repaint gate.

MP-08 / MP-10 / MP-11: allocation 553/161 composes
client admission and one initial resume registration. The client offers
WebSocket subprotocol `chariox-room-display-resume-v722` alongside the existing
binary-v98 protocol. Selection of the new subprotocol positively advertises
both initial registration and binary-v98 events; a legacy selection retains
the existing connect-then-subscribe exchange. Kernel version alone does not
advertise relay support.

On a fresh negotiated socket, `ClientConnectDisplayResume` contains the ordinary
`auth_token` and `target`, the previously admitted `expected_daemon_public_key`,
and a strict `registration` record with `request_id`, `subscription_id`,
`session_id` (the prior delivery lease), `attachment_id` (its generation) and
`client_public_key`. The nested record cannot select another target, scope or
cursor. Normal client admission verifies token, realm, live target, retained
authority and the expected home key pin. It sends normal `ClientConnected`,
rechecks expiry/revocation, then passes a normal `ClientSubscribe` with fixed
`kernel_browser_display_resume` scope and null cursor to the existing route
handler. Packet-route permission, identifiers, capacity, caller projection,
response ownership and subscription cleanup remain there. The expected home
key is rechecked in the transaction that selects the subscription sender, so
a registration replaced after `ClientConnected` cannot receive the initial
registration. Repeated combined
connects and unnegotiated combined envelopes refuse. Normal `ClientConnect`
continues to renew authorization without triggering a resume.

This changes the relay wire (new envelope, hence 553/161) but not resume authority: the existing 535 registration invokes
the same525 home/worker resume authority. Clients reserve encrypted response
correlation before writing, keep fresh frames held until presenter activation,
and retain auth-generation, target, peer, generation, retirement and hint checks.
The 535 snapshot stays unchanged; `mp08_mp10_mp11_display_connect_553_161_snapshot_hash` pins the combined form. A client sends the combined message only to a kernel that reported local protocol ≥ 553 and a relay that selected the 553 subprotocol; older kernels or relays keep the legacy connect-then-subscribe exchange. The live Room network drill accepts
`CHARIOX_ROOM_DISPLAY_EXPECT_INITIAL_RESUME=1` to require the combined write after
each fault, recording only its envelope kind. Run the same real clients against
a legacy relay to validate fallback; neither source checks nor negotiation alone
establish repaint or stability acceptance.

### MP-08 / MP-11: explicit leased desktop Computer grant (local500 / peer109)

The authenticated HOME owner sends `KernelBrowser.command={op:"grant_leased_computer",
agent_id,target:{surface_id,generation}}` for the agent's bound ordinary Linux
desktop worker. `revoke_leased_computer` names the same agent; ordinary Access
revoke is gone (local 1015). The TUI exposes `/access grant-computer <agent-id>
<surface-id> <generation>` and `/access revoke-computer <agent-id>`, requiring
local500 and worker peer109 before sending the new contract.

`SetLeasedComputerGrant` uses the existing authenticated home lease caller gate.
It binds HOME kernel/session/agent, leased agent, desktop kernel, surface,
generation and epoch. The desktop validates the current observed generation
and grants only the Computer resource; it does not change focus or grant
Browser, Vault, video, shell, Room access or authority over another kernel.
Before every provider Computer invocation, `CheckLeasedComputerGrant` returns
to HOME through the authenticated forwarded-worker/run gate. HOME requires
the current explicit grant epoch, owner membership and live session/lease/run.
The desktop then uses its ordinary protected Computer service, mutation ledger
and human takeover. Queued admissions retain the epoch and provider run.

HOME commits revocation before sending it to the worker; failed delivery cannot
authorize a subsequent call. Delivered revocation cancels in-flight admission.
Delayed revocations name their epoch and cannot retire a newer grant. Idle
expiry, ended runs/sessions, changed leases and worker restarts fail closed.
Ordinary focus cannot revive an expired or revoked explicit grant. No grant
is restored from disk or inferred from Room membership. Agent `start` reads the
already granted desktop and cannot create a replacement generation.

### MP-08 / MP-11: installed graphical application launch (local494)

`KernelBrowser.command={op:"computer",command:...}` and the official provider
`chariox.kernel_computer` tool share two bounded commands:

- `installed_applications`: current `target={surface_id,generation}`; returns
  eligible installed desktop application IDs and names (at most256).
- `launch_application`: the same current target plus one `application_id` from
  that inventory. No command string, caller arguments, files, URLs or environment
  are accepted. The kernel resolves the installed entry in its desktop user's
  normal application inventory, starts its fixed Exec without a shell on the
  existing owned display/bus, and retains process cleanup ownership. Unsupported
  shell/env launchers and invalid desktop field codes refuse.

Launch is a normal Computer mutation: provider capability/resource admission,
current desktop generation, human takeover, cancellation and native observation
protection all apply. Its reply identifies the application and includes a
protected native observation; it never grants process control. Cancellation or
failed launch observation settles the newly started process. Successful apps
live until ordinary owned-desktop cleanup. No peer frame changes; peer103 is
unused. Supplementary descriptor, command-shape and takeover tests cannot close
MP-10 Drill D; that requires an official agent, real TUI/web/hostedWSS and public
native document work at DPR1/2.

### MP-08 / MP-10 / MP-11 bounded host-browser keys (517 / peer125)

`KernelBrowserInput` keys accept an optional `modifiers` integer in 0..15,
using Chromium's Alt=1, Control=2, Meta=4 and Shift=8 bits. Omitted/zero
modifiers preserve the legacy key wire shape. Modified keys dispatch paired
CDP key events under the existing document, cancellation, mirror and live
sensitive-focus fences. Control/Meta/Alt chords emit no inserted text and
cannot read or modify protected fields. Native input remains available for
unmodified and Shift keys on the admitted owned display. Canvas clients send
modifiers only to protocol517 or newer; trusted local paste retains the
existing text-ingress path. The kernel remains the input authority.


## MP-08 / MP-10 / MP-11 display region contract (519 / peer 127)

Allocated local519/peer127 preserves the mirror517 snapshot and its modifier
contract. `display_subscribe` accepts an optional `target`: `{kind:"region",
mirror_subscription_id,document_id,sequence,region_id}` or
`{kind:"browser_chrome",window_generation}`. The enclosing tab/generation and
caller admission remain mandatory. No client rectangle, selector, PID or XID
is accepted. The mirror resolver owns canonical live geometry, identity and
protection; ChromeWindows owns the tabbed window, band and lifetime.

A successful crop negotiation returns `source_kind:"region"`, `binding_id`,
`document_id`, `sequence`, canonical crop `css_width`/`css_height`, scale and
the existing subscription/codec/bitrate fields. Fractional page clips round
inward to even device dimensions; input retains the canonical clip offset.
Page document epochs and Chrome window epochs are distinct. Native readbacks,
encoded delivery and input await the mirror's live geometry fence as well as
checking its cheap synchronous lifetime predicate. Refusal never becomes a
whole-page crop or PNG-polling source.

Region `display_input` adds paired `binding_id` and `sequence`. The crop is
caller-bound; agents cannot use this terminal-only path. A read-only private
preflight resolves Chrome input to the owner arbiter's active page before the
existing Rust actor ledger admits the action. Page-region input uses the same
mirror hit/document/Vault fences. Frame credits and `display_ack` use the
ordinary display sequence, independent of the region's applied mirror/window
epoch. No second pump, grant, history or resumption mechanism is introduced.

`browser-display-region-519.json` pins both targets, region input, ACK and
response metadata. The focused drill is
`docs/drills/MP08_BROWSER_DISPLAY_REGIONS.md`. The region client's floor is519;
whole-page and mirror clients retain their existing floors. This contract is
source implementation, not real-path acceptance.

## MP-08 / MP-10 / MP-11 Browser chrome state (528 / peer 136)

Allocated local528/peer136 adds two fields to the `KernelBrowser` `state`
result. `chrome_window` is `{window_generation, active_tab_id}` when the kernel
has a live, bound native tabbed window and its display is enabled, otherwise
`null`; a viewer uses `window_generation` for the 519
`{kind:"browser_chrome",window_generation}` subscription and follows
`active_tab_id` when the person switches Tabs in Chrome's own strip.
`browser_lockdown` is `"managed"` when the kernel's managed Chromium policies
apply and `"unavailable"` when only the kernel's CDP fail-closed layer applies
(for example Ubuntu ≥23.10 without the Setup's AppArmor profile); viewers show
the second case. Clients feature-detect both fields, so no client floor moves.
`browser-chrome-state-528.json` pins the public state keys (Rust hash test
`mp08_mp10_mp11_browser_chrome_state_528_snapshot`; the host's Node test
compares its real state keys to the fixture). The focused drill is the native
band section of `docs/drills/MP08_BROWSER_DISPLAY_REGIONS.md`.


## MP-08 / MP-10 / MP-11 page display placement (529 / peer 137)

Allocated local529/peer137 extends a page `display_subscribe` result for
`target.kind:"region"` with `region_offset:{x,y}`. Both values are finite,
nonnegative CSS pixels relative to the original opaque element's border box.
The kernel computes this from the private mirror lease's `element_offset`
(viewport and ancestor-frame clipping) plus the producer's inward rounding:
`x = element_offset.x + ceil(rect.x * scale) / scale - rect.x`, with the
corresponding formula for `y`. Existing `css_width`, `css_height` and
`device_scale_factor` describe the inward-rounded encoded crop. Placement may
be fractional; a client must not round it or reuse PNG tile offsets, which
have a different origin. No request accepts client-selected crop geometry.

The page consumer uses this placement for paint and subtracts it before
sending region-local input through the existing binding. The producer adds
only its inward-rounding offset when translating that input into the private
lease's canonical clip. Clipping must not be added twice. Missing, nonfinite,
negative or out-of-element placement refuses video and preserves the existing
still. Geometry, identity, protection and current-window fences remain kernel
owned. Stream resumption retains the same admitted placement.

The native producer derives the visible page rectangle from the owned window's
validated GTK frame insets and the browser-owned active Tab dimensions, independently
of page emulation. Its exact native page origin can have odd device-pixel coordinates;
only the disjoint Chrome band rounds inward to even codec rows. Native page readback
adds that origin, while protected CDP reference crops and mirror input remain page
relative. The native origin is not added to element-relative `region_offset`.
Missing or changed native page geometry refuses or retires the page stream; crops
remain inside the visible native page. Exact pixel attestation remains required.

Only page opaque-region video requires529. Native Chrome band clients retain
519; whole-page video and mirror clients retain their existing floors. The
historical519 snapshot is unchanged. `browser-display-placement-529.json`,
its Rust hash/round-trip test and `scripts/browser-display-placement-529.test.mjs`
pin the additive response and allocated pair. The focused real-path drill is
the page-placement section of `docs/drills/MP08_BROWSER_DISPLAY_REGIONS.md`.
The contract snapshot alone does not establish producer emission or acceptance.

## MP-08 / MP-10 / MP-11 Browser chrome gestures and popups (530 / peer 138)

Allocated local530/peer138 lets the band behave like Chromium's own strip.
`KernelBrowserInput` `click` takes an optional `button: "middle" | "right"`
(absent is the primary button, so pre-530 clicks keep their shape) and a new
`{kind:"drag",x,y,to_x,to_y}` is a primary-button drag. The buttons reach only
the `browser_chrome` band: middle-click closes a Tab and right-click opens
Chrome's context menu. On the band a drag must start and end in the tab strip
(Tab reorder; a Tab is never torn into a new window). A page `display_input`
drag (selecting text while the page shows video, e.g. for a Note) is admitted
only for the person watching that Tab through a live display lease: both points
lie in the viewport, neither may be on a protected field (a cross-origin frame
counts as protected), it passes the document fences, and its moves and release
are queued with the press so cancellation cannot strand the button. Page
regions and popups refuse drags. Agents remain refused on every band, popup and
page drag path.

`display_subscribe` accepts `{kind:"browser_auxiliary",window_generation,
auxiliary_id}` for one popup of the band's window: Chrome's menus, the omnibox
dropdown, extension popups and bubbles (same browser PID, transient for or
anchored inside the tabbed window). The kernel issues `auxiliary_id`; the
Browser state's `chrome_window.auxiliary` lists the current popups as
`{auxiliary_id,x,y,width,height}` in CSS px from the window's top-left so a
viewer paints each one where Chrome shows it. An id is new whenever its
window or size changes, and the popup's stream retires when it closes. While
a band stream is live the kernel follows the window's popups from the band's
own native worker inventory. Popups take primary clicks, wheel, keys and text
through the same arbiter and fences as the band, under the managed lockdown
only. `browser-chrome-ui-530.json` pins the new requests and state keys (Rust
hash test `mp08_mp10_mp11_browser_chrome_ui_530_snapshot`; the host's Node
test compares its state keys to the fixture). Mirrored undo and redo travel as
the mirror keys `"Ctrl+Z"` and `"Ctrl+Shift+Z"` (`mirror_input` `key`, no new
field): the kernel's mirror resolver turns them into the editor's own chords
under its observed-frame, live-focus and epoch guards (before 530 they were
document-bound `display_input` chords, which refuse any focused frame). Clients
feature-detect 530; no client floor moves.

### MP-08 / MP-10 / MP-11: mirror initial snapshot completion (local 539 / peer 147)

MP-08 / MP-10 / MP-11: the same coordinator-authorized additive unreleased539
allocation adds `mirror_subscribe.font_requirements?: true` and the v2 operation
`{op:"fonts", id, required}`. Kernels emit the operation only for explicitly
negotiating v2 viewers and acknowledge `font_requirements:true` in the subscribe
result; older viewers keep their existing operation set. An acknowledged viewer
holds every document lacking its certificate; an older kernel without the
acknowledgment retains the conservative legacy path. `id` must name a
known document record, including same-origin and rebased cross-origin child
roots. `required` is null while native font loading is pending, otherwise at
most128 unique sorted SHA-256 descriptors for native loaded FontFaces, using
the canonical descriptor below. More than4096 faces, a loaded descriptor above
4096 characters, or more than128 distinct loaded descriptors stays pending;
an incomplete list never becomes a ready empty certificate. Loading/completion
wakes the existing credit. Snapshots carry the operation before deltas; each
child's document ID is rebased, while descriptor hashes are unchanged.

For a certified document, clients require every matching required face to load
from the existing validated kernel font resources. A source-loaded offscreen
face is explicitly preloaded. Failed unused fallbacks do not block a document
whose requirements are satisfied; missing required faces do. Certificates
retire with their document/frame or reset, and packet changes during hashing,
font loading or image decoding invalidate the handover proof. No name, source
URL, page text, credential or new input/protection authority is added. Older
kernels without this operation retain the conservative failure-metadata path.
The protocol/hash fixture is `browser-mirror2-font-requirements-550.json`.

MP-08 / MP-10 / MP-11: the coordinator-authorized additive extension of mirror's
unreleased 539/147 allocation (current union 540/148) adds
`font_failures?: string[]`. It contains at most 128 unique lowercase SHA-256 hex
descriptors. Every matching native FontFace must have status `error`; any
unloaded, loading or loaded match prevents certification. Hash UTF-8 JSON of
`[family, style, weight, stretch, unicodeRange]`: remove matching family quotes,
trim/lowercase family, trim/collapse style and weight whitespace, normalize
weight `normal` to `400` and stretch `normal` to `100%`, remove whitespace and
uppercase unicodeRange. Descriptors above 4096 characters or FontFaceSets above
4096 faces are not certified. A client failed face with a matching authenticated
kernel descriptor may use the same fallback. Missing metadata is conservative.
An explicit empty array clears prior failures; unchanged lists inherit through
the existing compact/deflated delta. Native font completion/failure wakes the
existing mirror credit. No font name, URL, credential or input authority is
added. The snapshot/hash fixture is `browser-mirror2-font-failures-550.json`.

The mirror v2 packet header adds `snapshot_complete?: boolean`. The kernel emits
`true` only when the main document's initial serializer has drained and its
native `document.readyState` is `complete`. A bounded prefix, even one with a
hidden body, emits `false`. This is main-document readiness; child-frame
completion cannot override it. Resources may continue refining independently.
A readiness change wakes an outstanding credit. A completion change between
credits is retained until the next drain, so an otherwise empty completion
header cannot be lost. Compact deltas inherit an omitted value from their base,
just like focus, scroll and selection; resets always carry the boolean.

The shared renderer requires protocol 539. It keeps the previous inert page
while an incoming prefix has no visible viewport content. Only confirmed
completion starts the bounded two-second hold for an intentionally empty page.
A completed empty timer also emits a local presentation notification carrying
only the last applied packet metadata, so View promotion does not wait for another
credit. This neither creates a packet nor advances sequence/acknowledgement state;
closed renderers and replaced frames cannot publish it. Visible content may paint
before completion; the serializer and opaque relay
chunk transport remain bounded and keep their existing input/band interleaving.
The field does not relax observation protection, frame admission or input fences.

The frozen header fixture `browser-mirror2-completion-550.json` is hash-pinned by
`mp08_mp10_mp11_mirror_completion_539_147_snapshot_hash`; real-Chromium observer,
controller, compact-header and renderer drills cover pending prefixes, completion
wakes (including between credits), completed empty pages and pre-539 rejection.
These supplementary checks do not replace the MP-10 real hosted UI/timing matrix.

#### MP-08 / MP-10 / MP-11: retained mirror sheets in the unreleased 539/147 allocation

A `mirror_next` credit may carry `known_sheets`, at most 128 lowercase 24-digit
hexadecimal stylesheet digests. These name sanitized CSS texts that this viewer
actually retains until its subscription closes. Omission means no retained
cross-document dictionary, preserving the existing client path. A reset includes
all other sheet definitions; deltas keep the existing snapshot dictionary.
The kernel uses the advertised digests only to omit repeated CSS text. They do
not authorize a document, input, resource fetch or observation.

The viewer keeps an immutable subscription dictionary of at most 128 sheets and
8 MiB of UTF-8 text. It never evicts an advertised entry while a credit or reset
could still refer to it. Additional definitions use ordinary per-document delivery.
Every resolved CSS use passes the existing sandbox/CSS validation. Closing the
renderer discards both dictionaries. This extends mirror's own unreleased
539/147 allocation additively, as allocated by the coordinator; no new protocol
number or client floor is introduced. `browser-mirror2-sheet-cache-550.json` pins
the request extension and its hash, including legacy omission/round-trip coverage.

MIRROR-P2: local 1011 lets a `mirror_next` credit carry `known_fonts`, at most 128 lowercase
24-digit hexadecimal digests (the first 24 characters of a font resource's `resource_id`) of fonts this viewer keeps
for its subscription across documents. A reset credit lists them and the kernel keeps the list until a credit lists
another (a reset credit without one means none). A font whose digest is listed travels as a resource without bytes,
`{key, resource_id, mime_type, data_base64: "", retained: true}`; the viewer binds its retained bytes to that key for the
new document and refuses an unknown digest, a non-font MIME type or a retained resource with bytes or slice fields.
Images and every other resource keep their per-document delivery. The viewer keeps at most 64 fonts and 16 MiB, never
evicts a listed entry before close and takes new fonts by ordinary delivery once full.
`browser-mirror2-font-cache-1011.json` pins the request and the resource shape (`browser_mirror2_font_cache_1011_shape_is_pinned`).

MP-08 / MP-10 / MP-11 — 539/147 native navigation preview (same unreleased allocation):
`mirror_subscribe.navigation_preview: true` opts into a `wire:2`, reset,
`fallback:"navigation_preview"`, `snapshot_complete:false` notification before
observer preparation. It is nonterminal only for the opting-in viewer; the next
credit supplies the new document's actual snapshot. Old input epochs and region
leases retire before the notification. No page pixels or new input authority
travel in this packet. With protected display disabled it is never issued.

The viewer may show the existing whole-page protected VIDEO display while
preparing its script-free DOM offscreen. `mirror_next.flush:true` requires
`wait_ms:0`, ends earlier long polls and performs a fresh observer drain; it
never replays a history packet. Opted-in native input awaits CDP dispatch ACKs
so a flush after those receipts is causal. The client must match document and
geometry, await full snapshot/assets and settle in-flight input before atomic
handover; a newer input or document invalidates that attempt. Active pointer
and IME composition remain on the existing native input surface until complete.

MP-08 / MP-10 / MP-11: allocated 540/148 keeps the omnibox suggestion list's
stream warm. While the person's keys are in the band's address bar (a click on
it, Ctrl+L, typing there; at most 30 s without such input) the Browser state's
`chrome_window.auxiliary` keeps listing the last list of that window epoch under
the same `auxiliary_id` with `height: 0` (nothing visible), so a viewer keeps
its `browser_auxiliary` stream and the next list paints from a running stream
instead of a new subscription (r12 quiet host: ~0.9 s list first paint). The
stream is the same in-window popup capture as before: every readback carries the
active Tab's masks at the page's native origin, input on it is refused outside
the live list, and it covers no page region while closed. Enter, Tab, another
toolbar button, the strip or another browser shortcut end it; a state read
while it is warm re-reads Chrome's list first. `browser-omnibox-warm-540.json`
pins the shape (Rust hash test `mp08_mp10_mp11_browser_omnibox_warm_540_snapshot`).
Clients feature-detect 540 (a pre-540 viewer shows a zero-height popup box);
no client floor moves. Within 540, the reply to a person's `display_input` on a
`browser_chrome` or `browser_auxiliary` binding may also carry `chrome_window`
(the same shape as the state's): the window the input left, read after a strip
input had up to 150 ms to show another Tab and after an address-bar key had its
list re-read. A viewer shows that Tab and those popups in the input's round trip
instead of at its next state read; a state read issued before it does not undo
it. The field is omitted when the active Tab is one the kernel has not adopted
yet (a new Tab), and the viewer then reads the state at once. Older viewers
ignore it. A 540 `display_subscribe` may also set `initial_push: true` (omitted
when false): the viewer's relay registration holds frames that arrive before its
registration response, so the kernel's push pump grants the first frame at
registration (as a 535 resume does) instead of after the viewer's first
`display_ack` — one round trip less per stream open. Kernels report it only on
the kernel-private `display_attach` reply; the relay sees nothing new.

MP-08 / MP-10 / MP-11: allocated 550/158 versions the mirror v2 wire contract
that 539/540 kernels shipped unversioned: `mirror_subscribe`
`navigation_preview`/`font_requirements`, `mirror_next` `known_sheets`/`flush`,
explicit `snapshot_complete` and the font packets. No shape changes; the
`browser-mirror2-*-550.json` fixtures pin them. Clients require 550 for mirror v2
(`browserMirror2MinimumProtocolVersion`) and send every field without a schema
retry; older kernels keep the legacy mirror.

MP-08 / MP-10 / MP-11: allocated 552/160 adds the optional integer `parked_input`
to a Browser reply (the input `op` and `state` for the observer; omitted when 0).
A viewer's input that a busy renderer cannot pass the renderer-bound fences for is
parked in order by the kernel and answered with success; `parked_input` is how many
inputs of that observer are still parked. A `state` read for an observer with parked
input answers from the kernel's last observation without waiting for the renderer.
The viewer holds its preview-to-mirror handover while `parked_input` is positive,
because the handover retires the display the parked input is bound to. The kernel
never re-resolves or re-binds a display for parked input. The
`browser-parked-input-552.json` fixture pins the shape. Older kernels never park
(they refuse the input), so the field is simply absent.

MP-08 / MP-10: allocated 556/164 adds the `KernelBrowser` command `state_wait {after, wait_ms}` so a
viewer no longer polls `state` every 250 ms. Its reply is the `state` reply plus
`revision`, an opaque string the viewer sends back as `after` (empty or invalid:
read at once). The kernel answers when the state, as the caller sees it, differs
from `after`, or after `wait_ms` (at most 2000; at most 10000 from 1008), and re-reads Chromium once per
wake, not per tick. The host raises a signal on Tab creation, destruction, retitle
and navigation, loads, native window/active-Tab/zoom/resize events, popup and
window changes, Tab or agent requests and a policy change; a person's keys and
wheel raise none. A signal only means "read again": the reply's content decides, so
a missed signal costs at most `wait_ms`. The wait holds no protection barrier, so
Vault insertion never waits on a parked viewer. `state` itself is unchanged.
`browser-state-wait-556.json` pins the shape (Rust hash test
`mp08_mp10_browser_state_wait_556_snapshot`). Viewers feature-detect 556 and poll
older kernels as before; no client floor moves.

Local 1008: a `state_wait` that reaches `wait_ms` without a change answers only
`{"revision": ..., "unchanged": true}` (an idle Browser view re-read the whole state, Tabs with their
icons, every two seconds). The viewer keeps the state it read last and waits after the same revision.
`browser-state-wait-unchanged-1008.json` pins the reply (`mp08_browser_state_wait_unchanged_1008_snapshot`).
The same release lets an idle viewer park one `state_wait` and one `mirror_next` credit for up to 10000 ms (2000 before), so a quiet
Browser view asks the kernel once per wait; a change still answers the parked request at once.

Local 1012: every Tab in a Browser reply names its icon by `favicon_hash` (16 lowercase hex characters of the
PNG's SHA-256, `null` without an icon) instead of carrying the PNG. A `state_wait` lists the hashes whose PNG the viewer holds in
`known_favicons` (at most 128; a longer or malformed list is refused) and carries `favicon_png_base64` only for a Tab whose hash
is not listed; `state` and every other reply never carry it (the link probe and the CLI show no icons). A viewer keeps the icons
of the Tabs it lists by hash and reads with `state_wait`, `wait_ms: 0` when it must read at once. Eleven Tabs' icons were about
12.5 KB on every read. `browser-favicon-cache-1012.json` pins the shape (`mp08_mp10_browser_favicon_cache_1012_shape_and_hash`).

MP-08 / MP-10 / MP-11: allocated 560/168 adds the `display_subscribe` target
`{kind:"browser_window", window_generation}`: the owner's view of the Chrome window's page area. It
is bound to the window epoch (the same `window_generation` as `chrome_window`), not to a Tab or
document: Tab create, switch and navigation neither retire it nor ask any page renderer anything
before its first frame, and `tab_id` only labels the subscription. A page-geometry or window
change retires it and the viewer subscribes again. Frames carry the window epoch as
`document_id` (`chrome-window-<generation>-<window_generation>-page`) and `sequence`. Masks stay per
document and are measured only while a Vault fill target exists. The display is view-only: input
on it is refused (the mirror and the band own input). `browser-window-display-560.json` pins the
shape (Rust hash test `mp08_mp10_mp11_browser_window_display_560_snapshot`). Older kernels refuse
the target; viewers feature-detect 560.

MP-08 / MP-10 / MP-11: allocated 567/175 adds the optional `absent` list to the mirror v2 `fonts` op
(sent to viewers that negotiated `font_requirements`): the lowercase font family names the
document's computed font stacks list that the native machine does not have (at most 64, each
1-128 characters without quotes, backslashes, braces, `<>;` or control characters; page-defined
faces and generic names never appear; omitted when empty). The viewer declares each name as a face
that covers no character, so its stack falls through to the next family exactly where the native
page's did, instead of landing on a family only the viewer installed. A `fonts` op without `absent`
clears the list. `browser-mirror2-font-absent-567.json` pins the shape (Rust hash test
`browser_mirror2_font_absent_567_shape_is_pinned`). Older kernels never send the field; older
viewers refuse it, so they must stay below 567 or negotiate the same wire.

Allocated 603/209 extends the original594/200 `Dictation` request with service and setup state
(updated in 1041 for per-person recognition languages).
The original594 fixture remains immutable. The expanded contract uses the `Dictation` request (terminal callers only, like `Notes`): kernel
dictation, speech-to-text on the kernel the person is connected to. `status` reports the model as
`not_downloaded`, `downloading` (`received_bytes` of `total_bytes`), `ready` or `failed` (`reason`),
the person's recognition `languages`, `auto_detect` and `languages_chosen`, explicit `configured` flag, selected `service`, owner-scoped `vault_key`
handle and `key_state` (`not_required`, `locked`, `missing` or `saved`; never a key value).
`set_service` selects local/OpenAI/ElevenLabs and marks the kernel configured; `clear_service` resets
configuration to Not set up without deleting the model. `download_model` starts or resumes the pinned download (it never starts
without this explicit request); `set_languages` saves `{ languages, auto_detect }` (1 to 8 ISO 639-1 codes, primary first, or empty with `auto_detect: true`);
`append_audio` adds 16 kHz mono 16-bit little-endian PCM at the `offset` the kernel already holds
(chunks of at most 256 KiB, a recording of at most 120 s, four recordings at a time, discarded after
120 s idle); `transcribe` returns `{ text, language }` and discards the recording. Refusals use the
relay error codes `dictation_model_missing`, `dictation_audio_invalid`,
`dictation_audio_out_of_order`, `dictation_audio_too_long`, `dictation_audio_unknown`,
`dictation_language_invalid`, `dictation_settings_failed`, `dictation_busy` and
`dictation_transcription_failed`. `dictation-603.json` pins the shape (Rust hash test
`dictation_603_snapshot`). Older kernels refuse the request; clients require603 for the expanded contract. See
`docs/DICTATION.md`.

Allocated 1082 (relay peer unchanged): on a phone the `Dictation` status has `better`, a better speech model beside the
small one: `model_id`, `size_bytes`, `free_bytes_needed`, `memory_bytes`, `model` (the same states), `in_use` and
`small_model_ready`. A machine with one model leaves it out. `download_better_model { mobile_data }` starts or resumes it;
with `mobile_data: false` it is refused off Wi-Fi with `dictation_mobile_data`, and the person decides whether to send
`true`. `use_better_model { on }` changes between the two. New refusals: `dictation_mobile_data`, `dictation_no_space` and
`dictation_no_better_model`. The owner's agents may send both.

Allocated 1040 (relay peer unchanged) adds the `Device` request and reply: device services, a phone's
system controls on the Linux services its shell uses, so the shell's quick settings and Chariox
always show the same state. `Device { command }` names the area in `op` and the step in `action`;
the reply is `Device { result }` with the state after the command. `areas` lists `network`,
`bluetooth`, `modem`, `sound`, `display` and `power`, each `available` with its
`service` or `absent` with a `reason` (off Linux every area is absent: "Device services need
Linux."). `wifi` (NetworkManager): `status`, `set_enabled { enabled }`, `scan`,
`connect { ssid, selection_id?, password_ref?, request_password? }` (1041) and `forget { ssid }` answer `{ enabled, radio_available, networks }`,
one network per name with `strength`, `security` (`open`, `password`, `enterprise`), `connected`
and `saved`. `connect` answers once the network is joined or refused. NetworkManager has 30 s.
1041 replaces inline passwords with the ID of a Password entry bound to `{ kind: "wifi", ssid }`.
When a person selects a scanned name, the client sends a fresh UUID as `selection_id`. This requires
an exact SSID even after the password prompt. The terminal matches only its own Vault card by the
`secret-request-wifi-<selection_id>-` prefix. A typed name with no selection still refuses ambiguous matches.
Without a password ID, a secured join uses the saved profile or the unique entry for the scanned SSID.
If none exists, the owner has 90 s to answer a masked Vault card. For correction,
`request_password: true` asks again. Include the chosen ID to correct only that matching entry. See [Device settings](DEVICE_SETTINGS.md).
`bluetooth` (BlueZ): `status`, `set_enabled { enabled }`, `set_discovering { on }` (a scan ends by
itself after two minutes), `pair`, `connect`, `disconnect` and `forget`, each with the device's
`address`, answer `{ enabled, discovering, devices }`, each device with `address`, `name`, `kind`,
`paired`, `connected` and, when it reports one, `battery_percent`. `mobile` (ModemManager and
NetworkManager): `status`, `set_data_enabled { on }`, `set_data_roaming { allowed }`,
`unlock_sim { pin }` and `unlock_sim_puk { puk, new_pin }` answer `{ sim, own_number?, operator?, registration, access_technology?, signal_percent,
data_enabled, data_connected, data_roaming_allowed }`, where `sim.state` is `ready`, `missing`,
`pin_required`, `puk_required` (both with `retries_left` when the modem tells) or `carrier_locked`.
For a ready SIM, `own_number` is the first nonblank number the selected modem reports in
`OwnNumbers`, trimmed of surrounding whitespace. It is omitted if unavailable or when the
request comes from the device's locked screen.
`sound` (PipeWire, through its own tools `pw-dump` and `wpctl`): `status`,
`set_volume { target, percent }` (0 to 100), `set_muted { target, muted }` and
`set_default { target, id }`, with `target` `output` or `input`, answer `{ outputs, inputs }`, each
device with `id`, `name`, `default`, `volume_percent` and `muted`, the default one first; volume
and mute go to the default device of the `target`. `display` (the kernel backlight, read from its
files and set through logind on the foreground session of the kernel's user): `status` and
`set_brightness { percent }` (1 to 100, never 0) answer `{ brightness_percent }`. `power` (UPower and Linux `/sys/class/power_supply`): `status` and, since 1068,
`set_battery_saving { enabled }` answer `{ battery_percent, state, seconds_to_empty?, seconds_to_full?,
on_external_power, warning, not_charging_reason?, battery_saving? }`, where `state` is `charging`, `discharging`, `full`, `not_charging`
or `unknown`, `warning` is `none`, `low`, `critical` or `shutdown_imminent`, and `not_charging_reason`
(omitted while charging, unplugged, or when no cause is identified) is `thermal`, `charge_limit`,
`paused`, `weak_charger` or `full`.
The target kernel resolves the Wi-Fi entry locally and passes its value only to NetworkManager.
The SIM `pin`, `puk` and `new_pin` exist only in the request. The kernel hands them to
the SIM, redacts them in command records and keeps them out of receipt
fingerprints. The reads (`areas` and each `status`) run again on a retry and are
neither cached nor audited; every other command is a change with a receipt. A gateway caller waits 120 s longer for
a Wi-Fi `connect` and 75 s longer for a Bluetooth `pair` or `connect`. Refusals are machine request
errors with a `code` and a message saying what to do next: `device_bus_unavailable`,
`device_permission_denied`, `device_unsupported`; `wifi_absent`, `wifi_off`,
`wifi_network_not_in_range`, `wifi_network_ambiguous`, `wifi_vault_locked`, `wifi_password_ambiguous`,
`wifi_network_not_saved`, `wifi_password_required`,
`wifi_password_wrong`, `wifi_password_not_needed`, `wifi_security_unsupported`, `wifi_join_failed`,
`wifi_join_timeout`, `wifi_refused`, `wifi_unavailable`; `bluetooth_absent`, `bluetooth_off`,
`bluetooth_blocked`, `bluetooth_device_unknown`, `bluetooth_device_unreachable`,
`bluetooth_pairing_failed`, `bluetooth_pairing_timeout`, `bluetooth_refused`,
`bluetooth_unavailable`; `mobile_absent`, `mobile_data_unavailable`, `mobile_refused`,
`mobile_unavailable`, `sim_missing`, `sim_pin_required`, `sim_pin_invalid`, `sim_pin_wrong`,
`sim_puk_required`, `sim_puk_invalid`, `sim_puk_wrong`, `sim_puk_blocked`, `sim_carrier_locked`; `sound_absent`, `sound_no_device`, `sound_device_unknown`,
`sound_volume_invalid`, `sound_refused`, `sound_unavailable`; `display_absent`,
`display_no_session`, `display_screen_off`, `display_brightness_invalid`, `display_refused`,
`display_unavailable`; `power_no_battery` and `power_unavailable`. `device-1040.json` pins the shape (Rust hash test
`device_1040_snapshot`). `device-sim-puk-1040.json` pins the PUK request in
`device_1040_sim_puk_snapshot`. Older kernels refuse the request; clients feature-detect 1040. Agents
send it through `chariox.kernel_request` (guide `device/phone-settings`).

1040 also adds the notification source kind `device` (row 1012): on a machine whose system bus
runs UPower, ModemManager, NetworkManager or BlueZ, the kernel registers one source per owner,
"Device events" (`workflow_id` `device`, `exit_node_id` `event`, no `session_id`: it belongs to
the machine's owner, not to a Room), and lists it wherever sources are listed
(`NotificationSources`, `chariox.notification.sources`). The kernel follows the services' own
change signals and asks nothing on a timer; a change is an occurrence once it has held for five
seconds, so a connection that drops for a moment says nothing, and what is so when the kernel
starts is not an occurrence. An occurrence's `message` is one sentence and its `data` is
`{ event }`, the value of the source's one option `event` (text), so a subscriber picks one of
`battery_low`, `battery_full`, `sim_missing`, `sim_pin_required`, `sim_ready`,
`mobile_network_lost`, `mobile_network_regained`, `connectivity_lost`, `connectivity_regained`,
`bluetooth_connected`, `bluetooth_disconnected`, or hears all of them. A low battery and a SIM
that waits for its PIN are also Inbox notices of origin `kernel` (card type
`notify_person_notice_origin_agent`, ids `device:battery_low` and `device:sim_pin_required`) for
as long as the condition lasts: raised when it begins or is found at start, removed when it ends.

1068 adds battery saving (row 1827). The mode belongs to the machine, survives a restart of its
kernel and is `battery_saving` in the `power` status; a page follows the mode of the device it is
shown on, never of a machine it looks at. While the battery charges, the mode ends at 80 percent,
however it was turned on; turned on by hand at 80 percent or more, it stays until the next charge
passes 80 percent. At 20 percent and discharging, the kernel asks once with the Inbox notice
`device:battery_saving_question`, whose action is `turn_on_battery_saving` (`kernel_id`, `label`,
`dismiss_label`), and again only after the battery was charged above 20 percent. A charger or
turning the mode on removes the question. While it stands, `device:battery_low` is not shown
beside it. A client shows the question only on the device `kernel_id` is. Where the device pack
made the directory `/run/chariox-battery`, the kernel writes `normal` or `saving` to
`/run/chariox-battery/mode` for the machine's own services; a missing file means `normal`. Heat
never changes the mode.

1040 serves a machine's device settings as kernel resources (section 4.1.1), so no settings
panel reads them on a timer. `device_areas` (no params) is the `areas` reply. `device_area`
(`{ area }`, one of `network`, `bluetooth`, `modem`, `sound`, `display`, `power`,
`lock`) is the reply of that area's `status` request, `{ result: { op, ... } }`, read through the router as
the watching caller; a client paints the copy it holds and is answered `unchanged` or the
snapshot, as for every resource. A status the machine cannot give (`power_no_battery`, `mobile_absent`,
`device_bus_unavailable`, ...) refuses the watch with the request's own code; `device_areas`
tells when to watch again. The refusals of a phone's modem that is late keep the watch, and its
snapshot follows once the modem is there, without a new request: `mobile_absent` for `modem`, and
while the modem's program does not answer, `mobile_unavailable` for `modem` and the
`local_transport_error` of the resource `messages`.
Unlike the other resources, these are never read to find a change:
the device services follow each watched area and the feed reads it when they say it changed,
at most once per 500 ms per area, and sends a snapshot only if its revision moved. A follower
that has just started says so once, so what changed while it started is read too. Followed
while at least one client watches the area and not otherwise: NetworkManager, BlueZ,
ModemManager and UPower by the D-Bus signals of the properties the panel shows (a Wi-Fi
strength or a modem signal quality counts once it moved 5 points); sound by one
`pw-dump --monitor` process; the screen by inotify on the backlight's files, which the Linux
backlight class notifies on every change. On the phone image `device_areas` also
follows the modem guard's file `/sys/kernel/chariox_modem_guard/state` by inotify. While it reads
`dead` (the modem's program crashed twice, and the guard leaves the modem off), `modem` is
`absent` with the reason `Calls and Wi-Fi stopped. Restart your phone.`, even though ModemManager
still runs. With any other word, or without the file, `modem` again follows ModemManager; the guard
leaves `dead` only when the phone restarts. A change made through the `Device`
request is told to the same follower, so the snapshot follows the reply. Off Linux `device_areas`
answers every area absent and each `device_area` is refused with
`device_unsupported`.

Allocated 1040 adds `DeviceArea::Lock` (`op: "lock"`) and
kernel-enforced device screen lock (row 1013 / plan 3c): `status`, `lock`, `unlock { pin }`,
`set_pin { current_pin?, new_pin }`, `clear_pin { current_pin }`, and `set_auto_lock { seconds? }`
returning `DeviceResult::Lock { lock: LockState }`. PINs are Argon2id-hashed at rest with
exponential backoff (`pin_incorrect`, `pin_rate_limited`), redacted from command logs, and
`unlock` / `set_pin` / `clear_pin` are human-terminal-only (`kernel_access_human_only`). On Linux,
the kernel also observes `org.freedesktop.login1` `LockedHint`, `org.gnome.ScreenSaver`
`ActiveChanged`, and backlight `bl_power` (triggering auto-lock after blanking). While locked, the
kernel refuses agent inference and data requests (and non-lock resource watches/subscriptions) from
the device's own screen — matched both by local transport (`same_computer`) and by persisted
`public_key_thumbprint` of browsers that previously connected over local loopback so reloading the
phone UI cannot bypass the lock — returning `device_locked`, while leaving remote owner clients
unaffected. Refused resource watches are not kept, and the ones already running end when the
device locks: a client on that screen sends its watch set and its refused reads again once
`device_area { area: "lock" }` says `locked: false`.
`device-lock-1040.json` pins the shape (Rust hash test `device_1040_lock_snapshot`).
The power button and the way to sleep lock only a machine with a screen: a panel, a device pack's screen, a kiosk
session, or a desktop login on a seat of a machine with a display output. On any other machine a saved lock without a PIN is released when the kernel
starts, because nobody could open it there; one with a PIN stays until `unlock`.

Allocated 1073 (row 1764, relay peer unchanged) adds what an App plays on this device's own speaker: optional
`LockState.sound { title, line?, playing }`, sent only to the device's own screen and only while `locked`,
and the `lock` actions `pause_sound` and `resume_sound`, which that screen may send while locked. From any
other caller they are refused with `device_screen_only`; an agent uses the App that plays. A paused sound is
shown for ten minutes, a failed one too with `playing: false` and a `line` that says so, and nothing is shown during a call. The `device_area` snapshot of `lock` follows each
change. `device-lock-1073.json` pins the shape (Rust hash test `device_1073_lock_screen_sound_snapshot`).

The same row has the kernel show its owner's Inbox on the machine's own shell, with no protocol
shape: where the session bus has a notification service (`org.freedesktop.Notifications`, on the
phone the shell's), every unsnoozed needs-you card and every unread notice is a notification
there from the app `Chariox` (hint `desktop-entry` `chariox`), with the card's own title and
text, cut to 200 and 1000 characters and stripped of secret-shaped text. A card whose text
changes replaces its notification; a card that is answered, read, snoozed or removed closes it.
The card is stored first, and each call to the shell ends within five seconds, so a missing or
stuck shell delays nothing. A kernel that starts under a running shell shows only what arrives
after; a shell that starts later is shown everything that waits. The notification carries no
action: tapping it brings the Chariox app forward by its desktop entry and opens nothing in it.

Allocated 1041 (relay peer unchanged) updates `Dictation` for per-person recognition languages
(row 1246). `DictationCommand::SetLanguage` is replaced by `set_languages { languages, auto_detect }`
(1 to 8 ISO 639-1 codes, primary first, no duplicates; `auto_detect` is an explicit choice, and
empty `languages` is allowed only when `auto_detect` is true; invalid input is refused with
`dictation_language_invalid`). `DictationStatus` replaces `language` with `languages`,
`auto_detect`, and `languages_chosen`; before the person chooses, status reports the kernel host's
locale language (`en` fallback) with `auto_detect: false` and `languages_chosen: false`.
`dictation-603.json` pins the updated shape (Rust hash test `dictation_603_snapshot`).

MP-08 / MP-10 / MP-11: allocated 596/202 makes two changes for clients that draw a Room from its first reply.
`GetSessionState` (and the `state` of `AttachSessionView`) reads `agent_activity_revision` before it reads
the session, so a state is never older than its revision; `session_snapshot` already labelled its
revision before its state, so a client can order the two by revision and apply a snapshot's `session`,
`room_workflows` and `agent_activity` instead of asking `GetSessionState` again. `AttachSessionView`
takes the optional `latest_prompt_count` (default 1, capped at 20 like the history outline): how many of the latest prompts per
agent the initial `history` holds, so a pane that needs more than one turn draws filled in one reply and
older turns only ever load above it. Older kernels ignore the field and return one turn; clients
feature-detect 596 for both and keep the read-after-event path below it.

MP-08 / MP-10 / MP-11: the same 596/202 allocation (still unpublished on main, so it stays inside 596; if it
had been published it would take 598/204) adds two events to a session subscription and one field to every
subscription, so a client draws from events instead of reading again. Fixture: `session-feed-596.json`
(`session_feed_596_shapes_are_pinned`), which pins all three shapes.
- `agent_turn_changed { session_id, agent_id, history_revision, turn }`: the agent's latest turn changed.
  `turn` is exactly the `SessionHistoryOutlineTurn` that `GetSessionHistoryOutline` (one prompt) and
  `AttachSessionView.history` return, read the same way, so a client applies it with the code it has. It is
  sent when terminal output, an assistant message or an activity change touches the agent, at most once per
  50 ms per agent, and once more at the turn's end with its final status (`completed`, `cancelled` or
  `failed`; the kernel looks again for up to 2 s until history shows the end). Nothing is sent when the
  turn is identical to the one last sent, nor before the subscription's first snapshot: the view's own
  read covers everything before it. `history_revision` is the newest history sequence stored for the agent
  when the turn was read, before it was read, so the turn is never older than its revision. It orders
  events of one agent, never decreases and, like `agent_activity_revision`, is a label the client compares,
  not a cursor. Only agents of the session the caller may see get the event; external-agent streams never do.
- `home_extension_audit_appended { session_id, agent_id, audit_event }`: a row appended to the agent's home
  extension audit. `audit_event` is the row `ListHomeExtensionAudit` returns (`sequence`, `event_id`, `kind`,
  `subject_id`, `timestamp_ms`, `payload`). It is named `audit_event` because `event` is the tag of every
  kernel event. Only the caller's own audit rows arrive (same authority as the list) and only those of the
  session's agents.
- `home_extension_audit_lagged { session_id }`: the subscription's audit broadcast backlog overflowed.
  The surviving partial batch is discarded and one signal replaces it. A client re-reads
  `ListHomeExtensionAudit` once for each watched agent, replacing its cached list, then resumes applying
  appended rows (deduplicated by audit `event_id` or `sequence`). Unrelated durable-state events share
  the backlog, so their sequences cannot detect gaps in this audit feed.
- `subscription_scope: "session_metadata"` (local protocol 1006, MP-08 / MP-09 / MP-10 / MP-11)
  retains an attachment's Room events, notices, completions and heartbeat, while draining its terminal
  records without sending their bytes. Replay also excludes terminal records. A browser page uses this
  for view subscriptions and holds one ordinary session subscription per Room for terminal bytes,
  distributing that stream locally to its Room consumers. Each view still retires its own attachment;
  the page releases the byte attachment when its last consumer leaves. The relay forwards the scope
  opaquely; its peer protocol does not change.
- `heartbeat_interval_ms` on the subscribe frame of a Room-list (`room_list`) or session
  subscription: how often this subscription's `heartbeat` event arrives, at least 500. Left out, the interval
  is as before (5 s). Below 500 the subscribe is refused with the error code `invalid_heartbeat_interval`.
  Over the relay the field travels in `client_subscribe` and `daemon_subscribe`, next to
  `resume_from_event_id`; a relay or kernel that does not know it ignores it and the default stays, so a
  client keeps its liveness check while heartbeats arrive slower than it asked. `AttachSessionView` does not
  take the field: the subscription that follows it does.
  Repeating a client subscription applies the new interval; omitting it restores the default. A relay
  client retires the old binding before replacing it when the interval changes, keeping the event cursor.
  Direct and relay subscriptions continue emitting heartbeats while turn revisions, history outlines,
  and audit feed rows are read; a slow history writer or database query does not suspend the schedule.
Older kernels send neither event; clients feature-detect 596 and keep the read-after-event path below it.
External agents v2 (provisional 568/176, renumbered by landing order): an access grant has a typed
`term`, `{"minutes": n}` or `"until_holder_exits"`, replacing `lifetime_minutes` on
`RequestKernelAccess`, on `KernelAccessGrant` and on access popups (`PasskeyPrompt.term`, the term the
popup starts on; sudo popups keep `lifetime_minutes`). A request without a term gets the configured
default (`grant_default_minutes`, 8 hours); `lifetime_minutes` is now an unknown field and is refused.
The approve answer's `custom_reply` chooses the term: a number of minutes, or `until_exit` (access
grants only; an extension adds minutes and refuses it). An unrecognised reply is refused. A grant of
`until_holder_exits` has no `expires_at_ms`, no "extend?" notice and no deadline; it ends when the
holder process exits or its identity no longer matches (a reused PID never inherits it), on revoke,
or on passkey rotation. It survives a kernel restart under the same grant id and event inbox while
the same holder process lives: the stopping kernel returns unread events to a waiting holder, or an `events_refused` error
with the reason `kernel is shutting down; retry event wait after restart` when none are ready
(not an empty `timed_out` list or `subscription_ended`). The next start restores the grant after checking
the holder again (a holder gone by then ends the grant as `process_exit`). Descendants of the holder
are admitted as for every grant. `kernel_access.grant` audit events carry the term. Clients that list
grants or draw the popup need 568.
Relay peer 176 carries the same shapes. The Rust hash test
`local_kernel_access_protocol_451_has_no_session_scope_or_bearer` pins them.

Optional machine capabilities (local 959 / peer 408; MP-08 / MP-09 / MP-10 /
MP-11). `ControlPlane` uses the same process-bound owner grant as the ordinary
kernel gateway. The kernel authenticates to Cloud with its enrollment
credential, never a human session bearer. Cloud validates that current
enrollment and its owner's account role and allowance on every operation.
Closing a client, disconnecting or signing out does not remove machine
authority. Revoking/unenrolling the kernel, ending the agent grant, or
exhausting the account's existing allowance prevents further operations.
Room membership alone is insufficient. Capability revisions bind to the kernel
enrollment generation and current catalog, independently of client sessions.
See [the real drill](drills/MP08_CONTROL_PLANE_MACHINES.md).

Kernel gateway (same provisional 568/176). A grant holder names another kernel and the local kernel
forwards the request over the relay, as a terminal-class client of the target kernel; the target stays the
authority for its own sessions, agents, terminals and files.
- Unix-socket frames: `request` frames take an optional `kernel` (the name `ListGatewayKernels` shows: the computer's name, `<name>-2`, `<name>-3` for its later kernels; a kernel id or a machine name also works when it fits exactly one kernel, else `kernel_ambiguous` lists the candidates).
  The response frame echoes it (`kernel`, absent for local answers). A frame with `kernel` on a connection
  that is not a grant holder's is refused; a kernel request is never answered locally.
- Several kernels (local 1040): `kernel` may also be a list of names (`["b3","mac"]`) or `"all"` (every other
  kernel of the owner; a kernel really named `all` is addressed by its kernel id), whatever any screen has
  selected. The answer frame has no `kernel` and its response is `GatewayFanOut { results: [entry] }`, one
  entry per kernel: `{kernel, kernel_id?, outcome: "answered", response}`, `{kernel, outcome: "not_applicable",
  reason}` or `{kernel, outcome: "failed", error: {code, message, retryable}}`. `not_applicable` is a kernel that
  has no such request or setting: one that does not know the request's name (an older kernel) or answers
  `request_not_applicable` (a capability or hardware area absent there, for example a modem on a server). It is
  skipped, never an error; offline and refused kernels keep their own `failed` code. Each target is the same
  gateway forward a single `kernel` uses, with the command id `<command_id>:<kernel id>`; no kernel asks another.
  A name means the kernel the gateway resolves it to, as for a single `kernel` (a kernel is this one only by its
  id, or by this computer's name when no other kernel answers to it). A kernel named twice, by id and by name or
  by two names, is one entry: a list or `all` never runs the request twice on one kernel.
  An empty list, a blank name or `"all"` inside a list is refused as `invalid_request`. The tool
  `chariox_kernel_request` takes the same `kernel` and includes this kernel in `"all"`; the CLI takes
  `--kernel all` or `--kernel` repeated (this kernel answers the request without `--kernel`).
- Machine name (local 1040): `SetMachineName { name: string | null }` -> `MachineNameSet { status }`, the new
  `RelayStatus`. The name is trimmed, 1 to 64 characters, without control characters; `null` goes back to the
  OS's name. It is the computer's name, kept in one file per OS user outside every `CHARIOX_HOME`
  (`$XDG_CONFIG_HOME/chariox/machine-name`, else `~/.chariox/machine-name`, `%ProgramData%\Chariox\machine-name`
  on Windows), read live like the OS name: kernels in any home take it at their next check-in, and a reset
  through any one of them clears it for all. `RelayStatus`, `RelayMachinePresence` and `RemoteMachineRecord` carry `machine_alias` (the name in
  use), `os_machine_name` (the OS's own name) and `machine_name_chosen` (true: the owner chose `machine_alias`),
  so a client can offer "Use the computer's name". The relay names a machine by a chosen name before any OS name.
- Subscriptions: a `subscribe` frame with `kernel` starts the same event stream on that kernel (a relay
  `ClientSubscribe` from the gateway key; the target heartbeats the attachment itself). The ack is the target's;
  each `event` frame carries `kernel`, and its `event_id` counts on the target's stream, so a resume sends
  `resume_from_event_id` from the last one seen. The gateway renews the relay token in place before it expires.
  If the connection to the kernel ends, the agent receives a second `response` frame with the subscribe
  request's id and error `kernel_connection_lost` naming the last event id. One subscription per connection.
- Attachments: an `AttachToSession` answered by a kernel is kept alive by the origin kernel while the grant is
  live and the kernel answers: every 10 s it sends `HeartbeatAttachments { attachments: [{session_id,
  attachment_id}] }` -> `AttachmentsHeartbeated { lapsed: [attachment_id] }` (the target records a terminal
  heartbeat for the caller's own attachments; any other id is reported lapsed). A `DetachFromSession` stops it; a
  grant that ends or three missed beats stop it, and the target sweeps the attachment after 30 s.
- `ListGatewayKernels {}` -> `GatewayKernelsListed { kernels: [{name, kernel_id, label, machine_id, machine_alias,
  status: online|offline|unpaired, last_seen_ms, gateway_ready, via: hosted|self_hosted, protocol: number|null,
  update: current|update_needed}] }`. `protocol` is what the kernel last reported (its relay registration, or its status
  answer when paired; null for a kernel too old to report one) and stays on an offline kernel. `update` is the kernel's
  own verdict, the rule behind `kernel_update_needed`: `update_needed` when `protocol` is null or below the protocol this
  gateway needs. It says whether this gateway can use the kernel, not whether a client can open it (the web keeps its own,
  lower minimum). A kernel the relay refuses for its age (relay peer 450) is listed `offline` and `update_needed` with the
  protocol it reported. The list comes from one
  inventory source (the relay inventory, filtered to the account's fresh Cloud targets when hosted). An offline
  kernel stays listed with its last-seen time. A self-hosted kernel that answers but refuses this gateway (its owner revoked it there) is `unpaired`, not `offline`; hosted lists cannot tell and keep `online` until a call answers `kernel_unpaired`.
  A relay-refused kernel that reports no protocol is an explicit exception: the list shows
  `protocol: null` and `update: "update_needed"`, but looking it up returns `kernel_offline`.
  Update that kernel so it can report a supported protocol; this list entry does not establish a usable route.

- Origin decision: the local kernel checks that the grant is live and that the request shape is not human-only
  (`authorize_gateway_request`; the same shape set as a local request: credentials, pairing, relay and Cloud
  identity, protected configuration, any answer carrying a passkey). Interactions belong to the target.
- Forwarding: one relay client connection per target (key-bound 5-minute client token from the kernel's Cloud
  credential when hosted, replaced before it expires, closed after 5 idle minutes). The gateway key pair is made
  by the kernel on first use and never returned by any request. The encrypted request is
  `{command_id, request, on_behalf_of: {origin_kernel, origin_name?, grant_id, harness}}`. `origin_name` is how the origin kernel names itself to its owner (`<machine>/<alias>`); the target lists the gateway as `Agent gateway of <origin_name>` in its paired clients, and as `Agent gateway of <origin_kernel>` when it is absent. A target that advertises the
  `kernel_gateway_v1` capability (in `RelayStatus.capabilities` and relay presence) refuses the human-only set for
  any request that carries `on_behalf_of`, classifies `RespondToInteraction` from its own pending interactions and
  never needs the origin's grant. A target without it rejects the envelope; the gateway then sends a plain
  request for everything except `RespondToInteraction`, which is refused with `kernel_incompatible`.
- Terminals: `RoomTerminal` is forwarded like any request. It is repeatable by `operation` (`list`, `snapshot`,
  `read_output`, `wait`); `open`, `input`, `resize` and `close` go through the ledger, so a retried `input` never types
  twice. The origin waits the usual 30 s plus the request's own `wait_ms` / `timeout_ms` (at most 240 s). A target
  advertises `room_terminal_v1` (in `RelayStatus.capabilities` and relay presence); the gateway refuses
  `RoomTerminal` to a kernel without it with `kernel_incompatible`, before sending anything. A grant holder is told
  the terminal service's own sentence ("this Room has no terminal ...") instead of a withheld-detail message.
- Sudo: `RequestKernelSudo` is forwarded like any state-changing request and, with `on_behalf_of`, is raised on the
  target as its own sudo popup (requester shown as `<harness> via <origin_name>`; the person chooses the 1/2/4/8 h
  window and types the target's passkey there). The origin waits for the answer (30 s plus 10 minutes). The requester
  lives on the target as `<origin_kernel>:<grant_id>` until the origin reports its grant ended: a forwarded
  `RevokeKernelAccessGrant { grant_id }` whose `grant_id` is the `on_behalf_of.grant_id` ends that requester's pending
  request and running window (idempotent, no `command_id`, nothing else is revoked). Without `on_behalf_of` the
  request is still refused.
  The target also enforces the requester's liveness itself: the requester carries a 45 s lease, and the origin renews it
  every 10 s while its grant lives with `RenewKernelSudoRequester {}` (only with `on_behalf_of`, no `command_id`, answered
  `KernelSudoRequesterRenewed { renewed }`; `false` means the target no longer knows the requester). A lease that lapses
  (origin killed, restarted, partitioned) ends the pending popup and the running window on the target without any report,
  and a lapsed lease is never revived by a later renewal. Both shapes were added to the provisional 569/177.
- The gateway on the target: a request carrying `on_behalf_of` records its sender, keyed by the relay's
  authenticated client key (`gateway-origins.json`), and `ListPairedClients` lists it as `Agent gateway of <origin
  kernel>` with client id `agent-gateway:<thumbprint>`. `RevokePairedClient` on that id refuses the key from then on,
  with or without `on_behalf_of` (the origin reports `kernel_unpaired`). The owner lets it back in with
  `RecordPairedClient` for that id, or by pairing it again with a link they just made (`JoinTerminalPairingLink`, the
  one request a revoked gateway may still send). An unreadable list refuses gateway
  requests only. `KernelAccessGrant.holder_harness` (a registered provider id; absent when unknown) names the
  provider harness the kernel recognised, for display.
- At most once: every non-read request (repeatable means a variant that starts with List, Get, Search, Stat or Heartbeat)
  is reserved in the target's durable gateway ledger (`gateway-ledger.jsonl`, at-most-once receipts, 4096 entries)
  before it runs and settled after. A retry with the same `command_id` returns the original result; a retry of an
  interrupted reservation returns `kernel_outcome_unknown` and never runs again; a different request under the same
  id is `duplicate_command_conflict`; a full or unreadable ledger is `ledger_unavailable` and nothing ran.
  Local protocol **1017** (relay peer 454) adds `GetGatewayCommandStatus { command_id }` on the same gateway route and access grant.
  Run `chariox request --kernel NAME` with that request on stdin. It reads the target's receipt without resending the
  command. `GatewayCommandStatus { command_id, status }` reports `not_run` for an unreserved ID, `running` for a live
  reservation, or `ran` with its original `result.response` or `result.error`. After the target restarts, a reservation
  without a result reports `interrupted`. An evicted one reports `expired`. Both give a next step and fence the original ID.
  A different gateway or access grant cannot read the receipt.
- Errors (code, one sentence, next step): `kernel_unknown`, `kernel_ambiguous`, `kernel_offline`,
  `kernel_unreachable`, `kernel_unpaired`, `kernel_incompatible`, `kernel_update_needed` (the target runs protocol N and needs M), `kernel_request_timeout` (30 s),
  `kernel_connection_lost`, `kernel_outcome_unknown`, `kernel_not_available`. Nothing falls back to local or to
  another kernel. Grant revoke, expiry and holder exit stop forwarding at once; work already started on the
  target keeps running.
- Kernel files (kernel API requests, any kernel, owner only: a Chariox terminal or a local grant holder, or the
  gateway acting for one): `StatKernelFile { path, with_sha256 }` -> `KernelFileStat { stat: {path, exists, kind,
  size, modified_ms, revision, mode, sha256, partial_size, partial_upload_id} }`; `ListKernelDirectory { path, offset }` ->
  `KernelDirectoryListed { path, entries: [{name, kind, target_kind?, size, modified_ms, revision, mode}], truncated }` (2000
  entries a page, sorted by name; `truncated` means more follow at `offset` + the entries returned; local 1005;
  a link has `kind: "symlink"`, which transfers skip, and local 1011 adds `target_kind`, what it points to, so a window opens it as that; a link to nothing has none); `ReadKernelFile { path, offset, length }` (length <= 64 KiB) ->
  `KernelFileChunk { path, offset, data_base64, size, eof }`; `WriteKernelFile { path, upload_id, offset, data_base64,
  total_size, sha256?, overwrite }` (chunk <= 64 KiB; chunks may be sent without waiting for each answer, and one that arrives ahead of the staged bytes waits up to 30 s for them) -> `KernelFileWritten { path, received, complete,
  sha256 }`. Paths are absolute or `~/`. An upload lives in `<path>.chariox-partial` and the file appears at `path`
  only when `total_size` is reached and `sha256`, if sent, matches (otherwise `file_hash_mismatch` and nothing is
  kept); a chunk at the wrong offset is `file_offset_mismatch` and the message names the offset to continue at.
  Local 1017 / peer 454 require `upload_id`, a UUID shared by every chunk of one attempt. A fresh
  offset-zero attempt uses a fresh UUID. To resume, read stat and send its current non-null
  `partial_upload_id` with `offset: partial_size`; stat returns null when no partial can be resumed.
  A stale ID fails with `file_upload_changed`: read stat again before retrying. Admission, append and
  publication on one staging inode are serialized, so an already admitted chunk cannot append into a
  resumed attempt's completed file. A fresh nonzero-first chunk waits for its own offset-zero opener,
  including when the opener must replace a stale untrusted staging name.
  The first chunk replaces whatever is at the staging name; later chunks continue only a private regular file of the
  kernel's user, never a link or another user's file (`file_staging_untrusted`: remove it and upload again).
  Files have no size cap; whole-file hashing requests (`StatKernelFile { with_sha256: true }` and a final `WriteKernelFile`) allow up to 5 minutes. Reads and write chunks name their offset, so a retry is safe and they
  skip the at-most-once ledger. Typed errors: `file_path_invalid`, `file_not_found`, `file_permission_denied`,
  `file_not_a_file`, `file_chunk_too_large`, `file_offset_mismatch`, `file_hash_mismatch`,
  `file_staging_untrusted`, `file_upload_changed`, `file_exists`, `file_io_failed`; each message already says what to do next.
- Self-hosted kernels (no Cloud profile): the kernels are the kernels this kernel paired with. Human-only requests,
  refused for grant holders and forwarded requests: `JoinKernelLink { link, relay_token? }` -> `GatewayKernelJoined
  { kernel }` (the gateway key asks the kernel that made a terminal pairing link, over the operator relay, to admit
  it with `JoinTerminalPairingLink`; the link's relay must be this kernel's relay; a scoped relay also needs the
  operator CLIENT token in `relay_token`) and `ForgetGatewayKernel { name }` -> `GatewayKernelForgotten
  { kernel_id }`. Pairings are kept in `gateway-kernels.json` (0600) with the target key learned at first contact
  and pinned from then on (a connection that announces another key is refused). `ListGatewayKernels` asks each paired kernel for its status over its own relay link: one that answers is online and its capabilities refresh, one that does not is offline with its last answer time. No relay inventory permission is needed, so a scoped relay works with the CLIENT token alone. Every state-changing request is audited as `kernel_access.forward` (kernel, request kind, outcome, latency; no payload) on the sending kernel and `kernel_gateway.request` (origin kernel, harness, request kind) on the receiving one. A refusal is
  `kernel_join_refused`. The grant on the other kernel is revoked there; forgetting only drops it here.
The Rust hash test `kernel_gateway_protocol_568_shapes_and_hash` pins the shapes.

Allocated 930 (relay peer unchanged) adds agent triggers: prompts that fire into an agent's own
conversation. `CreateAgentTrigger {session_id, agent_id, source, busy_policy, prompt?}`,
`UpdateAgentTrigger {session_id, trigger_id, busy_policy?, prompt?, enabled?}` and
`DeleteAgentTrigger {session_id, trigger_id}` answer `AgentTriggerCreated|Updated|Deleted {trigger,
session}`. 930 has one source, `{"kind": "schedule", "interval_seconds", "repeat": "once"|"every"}`.
`busy_policy` decides what a firing does while the agent runs a turn: `queue` waits in the prompt
queue, `steer` is queued and then steered into the running turn exactly like the queued-prompt
steer. A refused steer leaves the firing queued, records `last_error` and raises a notice. A
schedule whose previous firing is still queued or running coalesces (`coalesced` counts it).
Triggers are deleted with their agent. Whoever may prompt the agent may manage its triggers. The
session lists them in `agent_triggers`. `/wait-in` and `/wait-every` are queue-policy schedule
triggers. 931 removes the `/wait` schedule shape: `CreateAgentPromptSchedule`,
`CancelAgentPromptSchedule` and the session's `agent_prompt_schedules` are gone, and stored
`/wait` schedules from earlier kernels are not migrated. The shape is pinned by
`local_daemon_protocol_agent_trigger_shape_is_versioned`.

Allocated 933 (relay peer 382) adds the portable header state to the `KernelBrowser` state: `active_tab_id` (the Tab Chromium
shows, `null` when none or while a pending activation is unsettled) and, per Tab, `can_go_back` and `can_go_forward` (Chromium's
navigation history bounds, `null` while unknown) and `favicon_png_base64` (a bounded PNG read from Chromium's own favicon cache, `null`
without one). `null` means unknown: a client keeps Back and Forward disabled for it and never invents an icon. They are presentation
hints; they never admit input or pixels. `mp08_mp10_browser_header_933_shape_and_hash` pins the shape.

Allocated 932 (relay peer 381; allocated as 386) adds the HTTP trigger source `{"kind": "http", "ingress_id", "port"}` (the
create request sends `{"kind": "http"}` and the kernel picks both), `InvokeAgentTrigger
{session_id, trigger_id, payload}` answering `AgentTriggerInvoked {invocation}` and
`ReadAgentTriggerTranscript {session_id, trigger_id, cursor?}` answering `AgentTriggerTranscript`.
The `schedule`, `http` and `notification` prompt origins also travel in
`SubmitLeasedPrompt.git_context.prompt_origin`: the home refuses a worker below peer 381 instead of sending one. `local_daemon_protocol_http_agent_trigger_shape_is_versioned` pins the shapes.

Allocated 1087 (relay peer unchanged, row 2000) adds `new_key` to `UpdateAgentTrigger`: true gives the address of an HTTP trigger a
new key at once. `ingress_id` is that key: 256 random bits, sent to the owner of the trigger's agent only. Other members of the Room
and every agent, whichever Room or kernel it asks about, get the trigger with an empty `ingress_id`, and the key is masked in the
Room's history. The local gateway answers 401 on every path without it. An address of an earlier kernel, whose key was the
trigger's `id`, gets a new one when this kernel starts. After each new key the trigger's `last_error` says that the address must be
copied again, until a request arrives; a gateway that does not start is reported beside it and started again. Whoever calls the address from a command line shows the key to the computer's other users
while that command runs. An agent that sets the address up elsewhere calls `chariox.vault.generate` with `trigger_id`: the address gets
a new key and is stored in the Vault for the one use named there, and the agent gets the entry's id only.

Allocated 1070 (relay peer unchanged, row 1855) makes an HTTP trigger's page a visitor's own: a
visitor sees their own requests and the answers to them, the Room stays the owner's full view.
`OpenAgentTriggerVisitor {session_id, trigger_id, visitor?}` answers `AgentTriggerVisitorOpened
{visitor}`: the value given, or a new one when the kernel does not know it for this trigger. The
kernel keeps only its hash; the page server keeps the value in an `HttpOnly` cookie for the page's
path. `InvokeAgentTrigger` takes `visitor?` (a page sends the value it has or an empty one, a
program none and is a visitor of its own for that request) and `accepted` returns `visitor`.
`ReadAgentTriggerTranscript {session_id, trigger_id, visitor?, before?}` answers
`AgentTriggerTranscript {page: {ingress_id, agent_id, agent_alias, enabled, online, turns,
next_before}}` with up to 20 of the visitor's requests, oldest first: `{position, prompt_id, input,
sent_at_ms, state: waiting|working|done|stopped, finished_at_ms, answers: [{text, at_ms}],
answered_elsewhere, not_confirmed, images}`. Answers carry the agent's text, without its reasoning
and tools. `answered_elsewhere` says that the answer, or the rest of it, belongs to another
conversation; `ReadAgentTriggerReply` takes `visitor` and has the matching reply
`answered_elsewhere {text}`. `ReadAgentTriggerPicture {session_id, trigger_id, visitor, prompt_id,
image}` answers `WorkspaceFileContent` for the picture at that place in the turn's `images`.
`ResendTriggerDelivery` takes `visitor?`; without it the owner resends. A `steer` request from a
page joins a running turn only when that whole turn is the same visitor's, otherwise it waits for a
turn of its own. Requests from before 1070 stay in the Room only. A stored `http` source no longer
carries `recent_firings`. The shapes are pinned by
`local_daemon_protocol_http_agent_trigger_shape_is_versioned`.

Allocated 1079 (relay peer unchanged, row 1860) gives every visitor of an HTTP trigger's page an
agent of their own. It has the settings of the trigger's agent and an empty conversation, runs
without a runtime token or any other tool of the kernel, and works in a folder of its own beside a
read-only view of the trigger's folder. A program that calls the address, one without a visitor,
keeps the trigger's agent. Where an agent cannot be kept to such a place, `InvokeAgentTrigger`
answers a page `visitors_refused` and starts nothing. `ReadAgentVisitorAccess {session_id,
agent_id}` answers `AgentVisitorAccessRead {refused: string | null}`: the reason in words for the
owner's trigger menu, `null` when visitors are taken. The page carries `takes_visitors`, and each
turn `new_conversation`: the agent that got this request knows nothing of the ones before it. The
page's `agent_id` is the visitor's own agent once they have one. The shapes are pinned by
`local_daemon_protocol_http_agent_trigger_shape_is_versioned`.

Allocated 1091 (relay peer unchanged, row 1997) lets the owner choose what the agents of an HTTP
trigger's visitors may use beyond reading the shared folder. A stored `http` source carries
`visitor_access`, a map of name to bool that names only what this kernel keeps to. Everything is
`false` in a new trigger and in one stored before 1091. `UpdateAgentTrigger` takes `visitor_access?`
with the names to change; an unknown name, or a trigger that is not `http`, refuses the whole
request. The first name is `change_files`: the visitors' agents may change files of the shared
folder, except those that set up programs and agents there (`.git`, `AGENTS.md`, `.mcp.json` and
the like). What is turned off ends at once, also in the middle of an answer; what is turned on comes
with the next request an idle agent gets, so one already waiting behind an answer runs without it.
The shapes are pinned by
`local_daemon_protocol_http_agent_trigger_shape_is_versioned`.

Allocated 1006 (relay peer 445) gives agent triggers the Workflows panel's trigger options. A
`schedule` source is `{"kind": "schedule", "trigger": {"kind": "interval", "every_seconds"} |
{"kind": "cron", "expression", "timezone"}, "repeat": "once"|"every", "overlap_policy"?:
"skip"|"queue", "max_runs"?}`: the workflow schedule's trigger (six-field cron in an IANA timezone,
validated with the same messages), `skip` (the default, as `/wait-every` always did) skips a firing
while the previous one is queued or running and `queue` lets one firing wait behind it. `max_runs`
left out takes the workflow schedule default (100), `null` never stops and N makes the trigger done
after N firings: it stays in `agent_triggers`, never fires and wakes nothing; `/wait-in` (`once`)
takes none. Clients preview with `PreviewWorkflowSchedule`. An `http` source takes `route` (default
`/`, below the trigger's address; the page's own paths are refused), `methods` (`GET`, `POST`;
default both), `parser` (`{"kind": "path_template", "template"}` with a `:prompt` segment, `json`
(default), `query_params`, `webhook`), `mode` (`async` default, or `sync` with `sync_timeout_ms`
1..300000, default 300000, and `poll_ms` 50..timeout, default 500; refused with `async`) and
`input_schema` (a JSON Schema object, compiled at creation). The stored source carries them and
`recent_firings` (the last 64 HTTP firings). `InvokeAgentTrigger` is now `{session_id, trigger_id,
input, http?: {body_base64, content_type}}`: `input` is what the gateway's parser (the publication
parser) made of the request; a non-conforming `input` answers `invalid_input {message}` and
delivers nothing. (1070 drops `recent_firings` and names the visitor.) `ReadAgentTriggerHttpOptions {session_id, trigger_id}` answers
`AgentTriggerHttpOptionsRead {enabled, options}` for the local gateway and the hosted ingress, and
`ReadAgentTriggerReply {session_id, trigger_id, prompt_id}` answers `AgentTriggerReplyRead {reply:
pending | completed {text} | failed {message}}` for a sync response, only for the trigger's own
recent firings. Create, update and invoke requests refuse unknown fields. Relay peer 445 follows
the local allocation (the hosted ingress admits the two reads). The shapes are pinned by
`local_daemon_protocol_agent_trigger_shape_is_versioned` and
`local_daemon_protocol_http_agent_trigger_shape_is_versioned`.

Allocated 931 (relay peer 380) makes every trigger firing a labelled prompt and lets a person
resend one the provider did not confirm. A firing's transcript prompt carries `prompt_origin`
`schedule` (a schedule trigger), `http` (an HTTP trigger) or `notification` (a workflow notification) and is recorded before
the provider write, so it exists even if the kernel stops first. A steered firing that the provider
did not confirm, whether a receipt was lost or the kernel restarted mid-delivery, is never sent
again by itself: the session lists it in `trigger_deliveries` as `{prompt_id, trigger_id,
agent_id, origin, prompt, busy_policy, state: "not_confirmed"|"resent", recorded_at_ms}` (newest
last, 32 kept). `ResendTriggerDelivery {session_id, prompt_id}` answers `TriggerDeliveryResent
{session}`: it admits one more labelled prompt under the entry's `busy_policy` (queue or steer)
and refuses a second resend. A transient claim excludes concurrent clicks. The replacement's
durable admission atomically consumes the resend; a failed admission leaves it `not_confirmed`.
Relay peer 380 carries the new `schedule` and `notification` origins in a leased prompt's
`prompt_origin`: a worker below 380 cannot read them, so the home refuses it instead of sending one.
Once admitted, it stays `resent` even after the replacement finishes, a later processing error,
or a restart from a stale session event or snapshot. Whoever may prompt the agent may resend. An HTTP
trigger's page shows a visitor their own `not_confirmed` requests (1070). The shape is
pinned by `local_daemon_protocol_trigger_delivery_shape_is_versioned`.

The TUI advertises `/trigger resend <prompt-id>` and shows unconfirmed firings
in the existing trigger stripe and `/trigger list`, including their origin and
busy policy.


Steered trigger settlement records an internal SQLite firing receipt atomically with its session event. Recovery uses that prompt identity to avoid advancing a recurring trigger twice after interrupted hold removal.

MP-08 / MP-10 / MP-11: the same 560/168 allocation adds `mirror_subscribe.layout_width` and
`layout_height` (both or neither, integers in CSS px): the size of the display that views the Tab.
A viewer narrower than the canonical desktop (a phone) sends its page area; the kernel lays that
Tab out at the size through per-target device metrics (width 320-8192, at or above the canonical
width means canonical, height clamped to the canonical height) and the mirror packets carry the
laid-out size as `css_width`/`css_height`. The newest subscription owns the layout; a subscribe
without the fields, or closing the owning subscription, restores the canonical page. Older
kernels ignore nothing: they refuse unknown fields, so viewers send them only on 560+.
`browser-mirror2-layout-560.json` pins the shape (Rust hash test
`browser_mirror2_layout_560_shape_is_pinned`).

MP-08 / MP-10 / MP-11: the 535 browser delivery client also negotiates the
relay capability 98 `chariox-relay-binary-v98`. Bounded CXR1 routing
metadata enters the same sender-authenticated display decrypt/binding path;
text chunks remain compatible with peers that do not select that capability.
No additional resume, input, or relay authority is introduced.

Protected completion checks omit public privacy markers from their evidence.
The existing neutral, tool-free assessment utility receives a bounded,
exact-turn kernel-private assistant result only through an ephemeral internal
envelope field excluded from serialization and Debug output. Known values and
secret-shaped text are scrubbed before submission. Public prompts, history and
durable hidden context never receive it. Missing, expired, oversized or unbound
results fail closed; protected leased results unavailable at home cannot establish
success. No native-thread/workspace/tool authority is inherited. The kernel-private
structured response and public receipt/terminal/history privacy fences still apply.

### MP-08 / MP-10 / MP-11: visible-page default display (536 / peer 144)

On the kernel-owned desktop, a default Browser `display_subscribe` (without
`target`) returns the existing region binding for the visible page content.
The kernel intersects its current Chrome page rectangle with trusted live CDP
content bounds and rounds inward to even device pixels, excluding native
scrollbars. It never resizes Chrome or the shared desktop. The response's
`css_width`, `css_height` and `device_scale_factor` are authoritative, including
when the issued density differs from the viewer's offer. Input carries the
returned `binding_id` and `sequence` through the ordinary display input ledger.
CaptureVisibleRegion uses the same observer's current protected crop.
All live active-Tab, document, window, Vault and exact-RGB checks still apply.
Explicit region and Chrome UI targets retain their existing contract.
This default-crop activation requires local536 / peer144; full-viewport
producers on hosts without the owned desktop retain their negotiated geometry.

### MP-08 / MP-10 / MP-11: timed display acknowledgements (536 / peer 144)

The same unreleased allocation additively admits optional `held_ms` on
`display_ack`: an integer receipt-to-ACK hold time in milliseconds (bounded by
60000 by the viewer). A successful ACK advertises `ack_timing: true`. The
viewer requires that capability and local protocol >=536 before sending the
optional field; older kernels retain their original ACK shape. The receiver
clock starts before local CXR1 conversion/decryption, and holds include time
waiting to decode, present or send a bounded outstanding ACK. Frame clocks
stay local and never become relay or session authority.

The kernel subtracts a valid hold from the matching frame's send-to-ACK age
when estimating ACK transport RTT. This still includes transport processing;
the latency acceptance gate uses its separately measured wire RTT. A hold
larger than the frame age cannot create a zero RTT sample. Untimed clients retain their existing allowance; timed clients
use one observed frame interval plus recent RTT jitter. ACK requests pipeline
within an eight-request bound and retain the newest pending sequence and any
recovery request. Sender/generation admission, lease renewal and protected
frame publication keep their existing paths. `browser-visible-page-536.json`
pins the additive request and ACK capability response. See the display region
drill for required real-path checks; source regressions do not close acceptance.

MP-08 / MP-10 / MP-11 — native-to-DOM handover retains an issued visible-page
crop as a presentation clip around the canonical mirror layout. The temporary
video producer closes after handover. A subsequent protected capture may resolve
the same crop afresh for a live opted-in mirror of that observer/document/policy;
the kernel requires exact issued geometry, active owned window, density and
pre/post-capture fences. A frame-size hint never supplies capture coordinates or
observation authority. This composes unreleased mirror539 with union 540/148.

### BYOM C5 — local 520 / relay peer 128 (MP-05 / MP-08 / MP-10 / MP-11)

Coordinator allocation for the main-merged owner-managed contract. Local 520
binds the former SSH machine add/remove, interactive owner-managed context admission, and
credential-free destination receipts together with main's local 491 contract.
Peer 128 binds owner-managed context arming and the merged embedded local
request/response unions. C4's experimental local 480 / peer 88 and the interim
main-merged local 491 / peer 101 are historical candidates, not C5 identities.

The owner-context request helpers require local >=520 / peer >=128 and the
`owner_managed_context_transfer_v1` capability. The Copy flow rejects older or
unknown versions before sending the request, with an upgrade diagnostic; general
Web/native minimums remain unchanged. Local snapshots, relay snapshots and
version assertions pin this allocated generation; payload-only hashes retain
their values except snapshots that explicitly serialize a peer protocol number.
The focused real Web/TUI Copy/restart drill must use the exact C5 kernel and
client, through hosted WSS, and record receiving protocol and owner binding.
Signing input checks do not establish installed-target or multi-hour acceptance.

### MP-08 / MP-11 BY-05 owner-copy refusal projection

Owner-context ticket consumption returns distinct Cloud error codes
`owner_context_ticket_revoked`, `authorization_expired`, and
`owner_context_ticket_already_used` after admitting the exact owner/source.
The source kernel maps these to `owner_context_authorization_revoked`,
`owner_context_authorization_expired`, and
`owner_context_authorization_already_used` in the existing string-valued
`failureCode`, with a bounded actionable `failureMessage` and no retry.
Revoked or consumed status takes precedence over the original ticket TTL.
Reauthorization of the consumed operation for transfer recovery remains distinct
from replay of the one-use capability. Clients cannot supply that capability.
Web Copy and TUI `/kernel copy-status <context-id>` project the same authoritative
outcome. Refusals occur before packaging or publication; no bytes are copied.
The existing C5 allocation remains local 520 / peer 128: this correction changes
error strings and client rendering, with no new serialized fields or variants.
### MP-08 / MP-10 / MP-11: reuse of sudo task consent

The live owner/task/run-bound sudo window also supplies prior permission at
provider tool approval and watched-command execution seams. These seams return
the official one-operation response before registering another interaction.
They do not authorize responding to arbitrary RuntimeInteractions. Leased
watched commands revalidate the current home window through the existing
leased kernel-request path, including before execution. Startup workspace trust
is never answered by a sudo window. Scope expansion, missing authentication values, identity choices,
revocation, sandboxing, tenant/owner checks and once-only effects keep their
normal fences. This is kernel policy on existing shapes; no protocol shape or
version changes.

### Live output prompt identity — local 545 / relay peer 153 (MP-08 / MP-10 / MP-11)

Structured provider output and terminal stream events carry the existing optional
`prompt_id`, now populated from kernel ownership: the active prompt of the agent
(local runs) or the dispatched home prompt (leased remote runs, including the
settled prompt for dispatch failures). Home worker projections use the home
prompt ID, never the worker's. Providers that reuse assistant or reasoning merge
keys across turns (Claude) therefore no longer merge a later reply into an
earlier answer in clients that scope live rows by prompt. Clients must treat an
absent `prompt_id` (kernels below local 545) as unscoped. No field or variant is
added; the bump records the changed relay terminal-event semantics under the
Protocol Change Rule. Web/native minimums are unchanged unless a client requires
prompt-scoped live rows.


### Room stars (588/194)

MP-11: `SetRoomPinned { session_id, pinned }` returns `RoomPinned { session }`.
It persists the Room's `pinned` flag on its session and publishes the normal
session and Room list projections so all of the person's clients see it.
Like Project stars, the Room owner controls the pin. Room stars do not change
last-used ordering. Legacy session records default to unpinned.

Clients use these requests only with protocol 588 or newer. Protocol 567 clients
continue to work; web clients attached to a 567 kernel keep Room stars in their
own browser storage. This feature does not raise the general client minimum.

### MP-08 / MP-09 / MP-10 / MP-11 — tool result images (910 / peer 361)

The `ProviderTool` payload gains two optional fields. `images` is a list of
`data:image/{png,jpeg,gif,webp};base64,…` URLs from a tool result (up to 4 per
call, 512 KB of base64 each). `images_omitted` counts the images of that result
left out because they were too large, or because the kernel's image budget
(2.5 MB per record) was used up; clients say "Image omitted (too large)".
The terminal and history caps (16 KB per record, 12 KB per string) never cut a
data URL: the `images` list is bounded by whole images, and the size of images
does not count toward the live-payload cap that turns a record into a
suppressed running record. Codex `webSearch` and `imageView` items are tool
calls (`web_search`, `view_image`); their status is `running` on the started
notification and `completed` on the completed one. Clients draw `images` when
present and need no minimum version: a kernel below 910 never sends the fields.
Snapshot: `provider-tool-images-910.json`; drill: `scripts/drills/tool-result-images.mjs`.

### MP-08 / MP-09 / MP-10 / MP-11 — hide an agent — local 1003

`HideAgent { session_id, agent_id, hidden }` keeps an agent out of the Room's panes
without touching its work: the run, queued prompts, wakes and triggers all go on.
`AgentHidden { session, agent }` returns the result. The agent's `hidden` flag
(absent when false) is part of every session snapshot, so every client of the Room
sees it. The kernel clears the flag when the agent's last active or queued prompt
finishes (a workflow prompt included) and when the agent raises a decision card, which is how a
hidden agent comes back for every client; hiding an idle agent holds until
`hidden: false`. Only the owner hides or unhides, and an agent cannot do it through sudo.
There is no agent-level archive: `ArchiveAgent`, `ListArchivedAgents`, `AgentArchived` and the
agent `archived` flag are removed (Rooms are still archived). Drill: `local::api::tests::agent_hide`.

### MP-08 / MP-09 / MP-10 / MP-11: Stop replies (1006 / peer 445)

`CancelActivePrompt` keeps its request shape. When the targeted agent has no active
prompt but owns parked tasks (Waiting tasks whose provider turns have ended), the
kernel cancels all those tasks and answers `AgentWorkUpdated { session_id, work }` instead
of `PromptCancelled`. A request that names `expected_prompt_id` never cancels a
parked task. Shared clients accept `AgentWorkUpdated` as a successful Stop.
An unconditional Stop with no active prompt and no unfinished task succeeds with `NothingToStop { session_id, agent_id }`. A Stop
that names `expected_prompt_id` still returns `no_active_prompt` when that
prompt is no longer active. Shared shell Stop and rendered Claude interruption
accept the idle success, including when work finishes after an activity read.
Focused drill: `node apps/cli/scripts/live-idle-stop-drill.mjs --kernel-url URL
--session SESSION --evidence-dir DIR`, after building the real CLI and launching
an idle Room with an authenticated provider on the kernel under test. It checks
repeated Stop before and after a real provider turn and retains the terminal
recording and request results outside the repository.

### Staging new UI union (599/205)

MP-08 / MP-09 / MP-10 / MP-11: this union combines Room stars (588/194),
usage (589/195), agent archive (592/198), dictation (594/200), and session
snapshot state (596/202).
The general web minimum remains 567; clients gate additive requests separately.


### Staging new UI + dictation union (610/216)

MP-08 / MP-09 / MP-10 / MP-11: this union adds Vault speech services
(603/209: speech-service selection, owner Vault metadata, setup state and
recording context) to the 599/205 staging union. Clients
require 603 for the Dictation settings contract and gate it separately from
the general web minimum.

### Staging union with external agents v2 (614/220)

MP-08 / MP-09 / MP-10 / MP-11: this union carries the 610/216 staging line and
the external agents v2 line (609/215: gateway kernels, outside events, agent
deadlines, kernel files, provider account copy). Both lines keep their
contracts; clients feature-detect each by its own allocated number.
A subscribe frame that names a `kernel` (gateway route) and also sets
`heartbeat_interval_ms` is refused with `heartbeat_interval_not_routable`: the
routed kernel's own interval applies, so the field is not silently dropped.
### Agent task and wake ledger projection — allocated 561 / 169 on the event-core line, carried by the merged local 567 / relay peer 175 (MP-08 / MP-09 / MP-10 / MP-11)

The kernel keeps one durable task per provider turn and one durable wake per
kernel-owned wake source (`kind` names the driver, for example `timer`). Both are
additive; no client minimum is raised, and an old client simply ignores them.

- `RuntimeSession.agent_work` is the session's `AgentTaskExecution` list: every
  unfinished task plus the 32 most recent finished ones. A task has a `state`
  (`working`, `waiting`, `blocked`, `done`, `cancelled`), its open `obligations`,
  its `wait` (registration ids and finite `deadline_ms`), a monotonic `revision`
  and a redacted `reason`.
- `RuntimeSession.agent_wakes` is the `AgentWake` list: every armed wake plus the 64
  most recent finished ones from the last day, with the driver's one-line
  `summary`, proof of life (`verified_at_ms`), `next_due_ms`, and the receipts of the
  last occurrence (`last_fired_at_ms`, `last_delivery`, `last_delivered_at_ms`,
  `last_acknowledged_at_ms`). A client shows them and never decides them. Each row,
  like each `agent_work` row, names its work `work_id` (local 1023). A work row's `state` is
  `working`, `waiting`, `blocked`, `completed` or `cancelled` (local 1023: finished work is
  `completed`, never `done`, wherever an agent or a client reads it; an outside event says
  `work_state` and `refs.work_id`).
- Both lists follow agent trace visibility: a caller who cannot see an agent's
  trace does not receive its tasks or wakes. Empty lists are omitted.
- Kernel event `agent_work_updated` (`session_id`, `work`; `agent_task_updated` before local 1023) carries one changed
  task. A subscriber that receives it applies it by `task_id` and `revision` and
  need not wait for the next full snapshot. A wake change, or a task leaving the
  bounded list, still sends the full session snapshot, because no event carries it.
- Relay peer 169 binds the peer-visible session projection to local 561. There is
  no new peer message.

`ListEventConnectionEvents { connection_id, limit }` returns
`EventConnectionEvents` with the webhooks the integration's generator received for
the calling owner (delivery id, event/action, `repo#PR` subject, received and
published times, status; never prompt or reply context).
`ReplayEventConnectionEvent { connection_id, delivery_id }` re-publishes one stored
event and returns `EventConnectionEventReplayed`; AEDS dedupes on the occurrence id,
so a replay of an already published event is acknowledged without a second run.
Both are served by the generator's `POST /v1/events/query` and `/v1/events/replay`
management routes (docs/AEGS_SDK.md). Clients need kernel protocol ≥551 for either
request (`integrationReceivedEventsMinimumProtocolVersion`); other minimums stay.
Relay peer 159 only pairs the embedded local response union with local 551.

### Kernel terminals — local 1012 / relay peer 449

A kernel has terminals of its own that belong to no Room: the same PTY terminals as a Room's, owned by
`TerminalScope::Kernel`. One request, `KernelTerminal { directory?, operation }`, carries the Room terminal's
`operation` (`open`, `list`, `snapshot`, `input`, `resize`, `read_output`, `wait`, `close`) and answers with the
same `RoomTerminal { result }`. `directory` is where `open` starts (the kernel user's home folder when absent) and
is refused on any other operation. The `exec_*` operations belong to a Room and are refused. A terminal summary
carries `scope` (`room` or `kernel`); `session_id` is present for a Room's terminal only. The output stream is the
Room terminal stream (`subscription_scope` `kernel_terminal`, `attachment_id` `<terminal_id>`, no Room id: the relay
requires a `session_id`, so the client sends the sentinel `__kernel_terminal__`, which the kernel does not read). The kernel advertises
`kernel_terminal_v1` in `RelayStatus.capabilities`.

Who may use them is decided in one place, `authorize_kernel_terminal`: the kernel owner's own clients, which includes
an external agent working under the owner's kernel-access grant. A Room agent (its `reach:` grant), a Room guest or
member, a peer kernel and a hosted service are refused, and a Room's terminal list never shows a kernel terminal.
A kernel terminal lives until it is closed or the kernel stops; it survives web reloads, other clients and a hot
reload (the same handover as a Room terminal). Closing it, or the kernel stopping, ends its whole process tree.
A kernel terminal opened with a `command` (`chariox terminal open --kernel K -- argv`; every kernel terminal is opened as the user, so the
command is what marks it) removes itself: once the command exited, a
`read_output` was answered with its last byte and its end, and a later `read_output` starts at that byte (its reader
asks past the end it was told), it leaves the list and the store. A periodic sweep also removes a finished one-command
terminal 60 s after its recorded exit time whenever cleanup has not completed — even if a reader already fetched the
final page without issuing the cleanup read. A `close` that arrives after removal answers that the kernel has no such
terminal; a client treats that as closed. That removal only drops the terminal's record: a process that left the command's session (`setsid nohup job &`) keeps running, as it does after the command ends, and stops with its Room, its agent or the kernel; an explicit `close` still ends it. See "Ended terminals" under Room terminals for every other one.
A dropped link does not end the command: the terminal stays while within the 60 s exit-time retention window, and repeating the same `wait` or `chariox terminal read --since <offset>` (`read_output`) from the same offset after the link returns answers it. The answer that first carries a finished command's last byte and its end keeps its terminal, so a drop that loses that answer can be retried with `chariox terminal read --since <offset>` from a pre-end offset to get the same bytes and exit code. Two limits apply: (1) the 60 s sweep always measures from the recorded exit time until cleanup completes, even after a reader already read the final page without issuing the cleanup read, and (2) a read starting at the end offset (`after_offset >= end_offset`) after the end has already been answered removes the terminal record before transmitting its reply, so if the first response at the end offset was lost and that second retry response is also lost, the terminal is already gone and its exit code can no longer be recovered.
`chariox terminal [--kernel K] open|list|send|read|wait|close` (no `--session`, no `--workspace`) uses it. `chariox exec
[--kernel K] -- argv` does not: it runs through `RunCommand` (`exec_open` / `exec_read`, below), whose cursor reads a retry repeats.

`open` with `command` also takes `stdin`, the program's standard input: `{ kind: "inline", data_base64 }` (at most
64 KiB decoded) or `{ kind: "file", path }` (a file already on that kernel, for example from `chariox files put`;
a relative path starts at the terminal's folder). The program reads that file as fd 0 and sees end-of-file where it
ends; without `stdin` it reads the terminal. Inline input is staged in a private file the kernel removes as
soon as the program holds it open; a named file is read as it is and left. `stdin` without `command`, input over the
limit, bad base64 and a missing file are refused naming the limit or the file and the other way to pass it. An
argument over 4096 bytes is refused naming stdin and the stdin file. `chariox exec` sends its own stdin inline when it
is a file or a pipe that has data at once (an idle open stdin is closed after a short probe, never waited on, and a terminal
is not read; `--stdin` waits for a slow pipe to end; data that arrives on an idle stdin while the command runs is not sent, and one stderr line after
the command's output says so); over 64 KiB it is refused before sending, naming `files put` and
`--stdin-file KERNEL_PATH`; `--stdin-file` sends the file reference. Clients need kernel protocol ≥1014 for `stdin`
(`programStdinMinimumProtocolVersion`, provisional number; an older kernel would ignore the field).

### Room terminals — carried by local 570 / relay peer 178 (formerly provisional 569 / 177)

Numbering: the terminal shapes below were written at 562/170 and are carried by
the provisional pair local 569 / peer 177 (568/176 is provisional for external
agents); the final pair is fixed by landing order. The "170 re-binds ..." wording
below means the peer version that carries them.

A Room has kernel-owned terminals: real PTYs running the user's login shell
(`$SHELL -l -i`, else the account's shell; bash instead of a bare `sh` account shell,
as in a slice) in the Room's project folder, or a given program (argv, no shell). One request, `RoomTerminal { session_id,
acting_agent?, operation }`, answers with `RoomTerminal { result }`.

Operations: `open` (cols, rows, title?, command?), `list`, `snapshot`
(screen text, scrollback text, redraw ANSI, cursor, output offset), `input`
(base64 keystrokes written as one unit), `resize`, `read_output`
(`after_offset`, `wait_ms`; `gap: true` means resync from a snapshot), `wait`
(`finished`, `output_contains`, `waiting_for_input` conditions, capped at 240 s
below the provider tool limit; on timeout `fired` is null and the program is
still running) and `close`.

A runtime tool `chariox.events.terminal` (`terminal_id`, `until` as for `wait`,
`after_offset`, `host_agent` / `home_kernel` as for the other terminal tools,
the agent's own machine by default) registers a notification in the wake
registry as a `terminal` wake: yield on its registration and the kernel wakes
the agent once with the exit code (`finished`) or the matched text and the
screen, ending the wake. A terminal closed or ended first ends it as lost. For a
terminal on a leased worker the worker runs the watch (the capped `wait` of the
Room terminal peer request, repeated from the last output offset) and the home
reports the one occurrence; a worker unreachable for 120 s, a replaced lease or
a home restart ends the wake as lost, and the terminal itself is not affected.

- Only the Room's owner may send it. A Room made before Cloud enrollment (owner
  `local`) stays usable by the enrolled terminal. `host_agent` and `acting_agent`
  must belong to the request's Room. Invited members get
  `OwnershipAccessDenied`; people outside the Room never pass membership.
- `acting_agent` names a Room agent to type as (the runtime tool bridge sets
  it). Without it the actor is the user.
- One driver: at the prompt any Room agent can type. A foreground program
  (foreground process group is not the shell) belongs to the actor who
  submitted it until it exits; other agents get `accepted: false` with
  `refusal: "busy (driven by <actor>)"` and can still read. The user can
  always type. The state is `driver: free | busy { driven_by }` in every
  summary.
- A tab the user typed in, resized or opened can be closed only by the user.
- No limit on how many terminals a Room or the kernel holds: only the machine's own limits (descriptors, memory)
  refuse an `open`, in words that say what to do. Nothing counts ended terminals.
- Ended terminals (Miguel 11-24): the kernel never removes a terminal a person opened, or one a person typed into
  (`user_interacted`), ended or not: like a program in a normal OS, only that person closes it. A terminal an agent
  opened and no person used is removed from the list and the store 1 h after it ended (a `close` earlier removes it at
  once). The clock is the recorded end time, so a terminal that ended before a kernel restart or hot reload is
  removed on time too; one the restart ended starts its hour at the restart. The kernel's own one-command terminals
  are the exception that follows the paragraph under Kernel terminals. Nothing counts ended terminals. No
  serialized shape changes (the end time is only in the stored record); a client never assumes an ended agent
  terminal stays. The retention numbers, 60 s and 1 h, are provisional constants in `room_terminal/service.rs`.
  The kernel's removal drops only the record and the list entry: what the terminal's shell left running in the background
  keeps running and stops with its Room, its agent or the kernel, as before. An explicit `close` ends it as always.
- Closing a terminal, or its shell exiting, ends every process left in the shell's
  session (background jobs included). A process that left that session
  (`setsid nohup job >log 2>&1 </dev/null &`) keeps running after its shell or command
  exits, in the same resource domain (memory limit and the kernel's memory accounting),
  until it ends. It stays the terminal's: the session's process list (Health) shows it
  with that terminal as owner, `StopSessionProcesses` stops it, and it ends with its
  Room, at kernel stop and when a terminal whose program still runs is closed. An
  agent's own tools behave the same way: a job they detached from the provider's
  session survives a provider restart (cancel, model change, stall recovery) under that
  agent, and ends when the agent is stopped or deleted. A terminal command starts with SIGHUP ignored (like `nohup`),
  and what stays in the session ends half a second after the program exits, so a job
  may still be detaching when its command returns. The shell keeps the kernel user's SSH agent and
  Git settings and does not inherit the kernel's own relay and local-auth tokens.
- An operation for an agent that is leased to a worker (leased worker or slice) runs
  on that worker as `RelayPeerRequest::RoomTerminal`, keyed by the lease; `host_agent`
  names the agent whose machine hosts the terminal when the actor is the user.
  Every summary of a worker's terminal carries `host_agent`, to send back on later
  requests about it. A `list` without `host_agent` or `acting_agent` is Room-wide:
  this kernel's terminals plus those of every worker the Room's agents are leased
  to; a worker that cannot be reached fails the list instead of hiding its tabs.
- `wait` and `finished` use the shell's own report. For bash and zsh the kernel hands
  the shell prompt hooks through its environment (no rc file is edited): OSC 133 `C`
  before a command line runs and `D;<status>` after it, so a builtin or an instant
  command is reported finished with its exit code. Nested shells do not repeat the
  marks. A shell that cannot report (any other shell, a profile that replaces the
  hooks) falls back to sampling the foreground process group, which reports no exit code.
- An agent uses the terminals through the runtime tools `chariox.terminal_open`,
  `_list`, `_send` (returns the `after_offset` to pass to `_wait`), `_read`, `_wait`
  and `_close`, typed as the calling agent. Typing follows the agent's own permission
  level in the Room: `yolo` asks nothing; `required` asks per `open` with a command and
  per `_send` through the Room's `RuntimeInteraction`. Terminal output is untrusted data.
- Tearing down a leased agent's backing Room (destroying the lease, expiry) ends its
  terminals.
- A terminal survives client disconnects. It ends on close, when its shell or
  command exits, or with its Room. A kernel restart ends it as
  `ended: kernel restarted` and keeps the scrollback.
- Peer 177 only re-binds the embedded local response union to local 569; no
  peer request is added.

#### Pushed output stream — local 1006 (Landing 10)

A viewer that shows a terminal live subscribes once instead of sending one `read_output` per page.
The relay subscription has `subscription_scope: "room_terminal"`, `session_id` the Room,
`attachment_id` the terminal as `<terminal_id>` or `<terminal_id>@<host_agent>` (a terminal on the
machine of a Room agent), and `resume_from_event_id` the output offset the viewer has drawn
(required). The kernel answers the subscription only after a first read with the same access check
and routing as `read_output`; a refusal is the subscription's error. It then reads on its side and
pushes (a live read, polled or pushed, waits while the program keeps writing: one more 16 ms frame
each time the output grew, at most four, so a burst is one page and an echo waits one frame):

- `room_terminal_output` (CXT1: JSON header, raw bytes after it): `next_offset`, `bytes: [0, n]`,
  `gap: true` only when the offset is no longer retained (the viewer rebuilds from a snapshot and
  subscribes again), and `terminal` (the summary) only on the first page and when anything but its
  `output_offset` changed. The event id is `next_offset`. After a gap, or the page that reaches the end
  of an ended terminal, the stream sends nothing more.
- `room_terminals_listed { terminals }` (JSON): the Room-wide `list` result (the viewer's tabs), first
  before the first page, then whenever a terminal came, went or changed in anything but its
  `output_offset`; the kernel compares every 3 s. A list that fails while a worker is away is skipped.
- `heartbeat` (JSON) after a heartbeat interval in which the stream sent nothing.
- `room_terminal_stream_ended { message }` when a read fails (worker away, terminal closed); the
  viewer subscribes again from its offset.

Nothing is retained for replay: a lost stream is resumed by subscribing again from the offset reached.
A hidden view unsubscribes and receives nothing until it is shown again; while a view streams it
does not poll `list`. `read_output` and `list` stay for replaying retained output, the TUI and agent
tools.

#### Terminal clients (TUI)

`chariox terminal --session REF [--kernel-url URL] [list | new [TITLE] | close TERMINAL | TERMINAL]` and the TUI's
`/room terminal [...]` attach the screen to a Room terminal (the newest running one, else a new one). Ctrl-] detaches;
the terminal keeps running. The client resizes the terminal to its own size, draws `snapshot.screen_ansi_base64` on the
outer terminal's alternate screen, then long-polls `read_output` from `snapshot.output_offset` and sends keystrokes
as `input`. Rules every client follows:

- A full-screen program inside the terminal never switches the outer screen: its alternate-screen switches are
  turned into a clear (entering) or a fresh snapshot redraw (leaving).
- A lost connection keeps the last screen; the client retries `read_output` from the same offset. `gap: true` means
  the offset is no longer retained: redraw from a snapshot. Only a refusal by the kernel ends the attach.
- Input that was in flight when the connection dropped is not replayed.
- While a person types or output flows, the kernel looks at the PTY every 5 ms (every 100 ms when idle), so an echo
  does not wait for the idle tick.


### MP-08 / MP-10 / MP-11: bounded Room list sessions (provisional 569/177)

The Room list inventory and public snapshot return the 100 most recently used
sessions (fewer when the byte budget is reached), `sessions_total`, and an optional
`sessions_next_cursor`. A client opens the full session list by sending
`ListRoomListSessions { cursor, limit }`; `RoomListSessionsListed { page }`
returns `sessions`, `total`, and `next_cursor`. Limits default to 500 and clamp to
1–500. Row updates also carry the current count and cursor, including metadata-only
changes while the visible recent rows stay the same. Cursors order by last-used
time and session id, so equal timestamps do not
skip or repeat rows. New activity may move a row into the recent inventory;
clients merge by session id. Each snapshot/page stays below 2 MiB of JSON, leaving
room for the encrypted/base64 relay envelope within 4 MiB. Oversized metadata or
an individual summary returns a typed error and a recovery instruction. The
relay's message cap is unchanged. Old clients receive the recent inventory;
clients that need the full list feature-detect the cursor and fetch older pages
when the person opens the picker. These shapes stay on the coordinator-approved
provisional 569/177 pair pending integration renumbering.

`RequestKernelSudo` returns distinct `kernel_sudo_refused` and
`kernel_sudo_expired` errors, on Unix and forwarded paths. The first records a
person's refusal; the second tells the caller to submit a new request and approve
it in a Chariox client. Neither error retries automatically.

A third refusal, `kernel_sudo_room_owner_local`, tells the caller that the Room
was created before the kernel was enrolled (its owner is `local`), so sudo cannot
be authorized for it; the fix is to re-create the Room after enrollment. It carries
no other detail.

### Outside event inbox (MP-08 / MP-09 / MP-10 / MP-11)

Allocated local protocol 585 covers the external-agent / agent-model union,
outside event subscriptions and agent deadlines; relay peer 181 retains the
merged peer contracts. External Unix access grants and agents of the kernel's
owner can use the outside event inbox. An owner's agent uses its run identity
from the CLI, including in a watched command. The requests are absent from
session-agent tools and sudo's allowed request vocabulary.

`SubscribeEvents { targets, sources? }` follows `{ kernel, session_id, agent_id? }` targets;
omitting the agent follows every agent in the session, including later additions.
The CLI supplies `local` for session targets when `--kernel` is omitted. `sources`
names notification source ids of this kernel (see `EVENT_TRIGGER_PROTOCOL.md`, "Outside agent
grants"); their occurrences arrive as `notification` events, and `ListNotificationSources {}` (answer
`NotificationSources { sources }`) lists the ones the grant can follow.
`UnsubscribeEvents { targets, sources, all }`, `GetEventSubscription`, `ListEvents
{ since?, limit }`, `WaitEvents { since?, timeout_ms, limit }` and `AckEvents
{ cursor }` share one grant-owned inbox. A wait returns pending records immediately
or an empty timed-out batch. The kernel refuses a `timeout_ms` above 540 seconds
with `events_refused`. The CLI splits longer `events wait --timeout` values
across requests and resumes each one at the previous `next_cursor`.
With `--turn-end`, it reports only agent records with an outcome, gaps and
subscription endings. Filtering advances the read cursor without acknowledging
records. A later acknowledgement covers all records through that cursor. Batches are
oldest first, limited to 1,000 records and the existing relay envelope budget.
Omitting `since` starts after the acknowledged cursor. Cursor expiry returns
`EventsCursorExpired { oldest_cursor }` rather than skipping missing records.

Records contain a home cursor, source kernel and machine, session and optional
agent, a typed state change, one-line summary, timestamp and resource references.
Only agent/task states, interaction state, terminal job exits, delivered steers and
session changes are collected. Passkey interactions carry the section 8 approval pointer, without
the prompt body. Session agents retain their existing session-scoped event tools.

Turn outcome (EA2-75 and EA2-80, local protocol 642, relay peer 243): every turn that
ends says how, in one general shape, `outcome { kind, retryable, reason }`. The same
value appears in the three places a reader looks:

- the `agent` outside event whose `run_state` is `idle` or `error`: `outcome` with the
  `prompt_id` and `turn_id` of the turn it ends (summary `error: overloaded, retryable`
  on an error); a `working` event carries none;
- the history outline turn: `outcome` on every turn that is not `open`, read back from
  the durable settlement entry (`turn_outcome`);
- the state: `outcome` of the completed turn action (`last_completed_turn`), also
  `provider_termination.failure` when the provider run's termination is known, and the
  relay peer's projected completion `failure` and its persisted replay.

`kind` is a closed list: `completed`, `cancelled`, `interrupted_by_restart`,
`overloaded`, `usage_limit`, `sign_in_required`, `provider_crashed`, `network`,
`model_refused`, `stream_ended`, and `other`. A client that meets a `kind` it does not know, because a newer kernel added
one, reads it as `unknown` and still shows `reason`. `completed` and `cancelled` are
not errors: the agent is `idle` and the turn is not failed. Every other kind is an
error and the agent is in the `error` state. `retryable` is whether a later attempt
may succeed without anyone changing anything (overload, crash, network loss, a plain
HTTP 429 and `interrupted_by_restart` are; an exhausted plan, a missing sign-in and an
unrecognised error are not). A reader decides to retry or stop from `kind` and
`retryable` only. `reason` carries the provider's message with credentials masked
and its first nonempty line bounded. An error without a provider message uses a Chariox explanation.
The reason is empty for `completed` and `cancelled`. Kernel-authored failures can
include specific recovery details such as a missing workspace path.
Chariox resumes usage-limit stops according to the Room settings and leaves other
retry decisions to the orchestrating agent.

OpenCode's free service answers an exhausted free model with HTTP 429
`FreeUsageLimitError`; OpenCode then reports no error and retries for hours, only
as a `retry` session status whose `action.reason` is `free_tier_limit`. The kernel
reads that status (live event or poll) as the end of the turn: it aborts the
OpenCode session so it stops retrying and settles the turn as `usage_limit`, not
retryable, with the reason `Free usage limit reached; sign in to OpenCode Go for
more.` and the usual usage-limit recovery and decision. The provider's own text,
the retry time and the HTTP status go to the kernel log only.

The kernel types a failure once from the harness's native error: Codex
`codexErrorInfo` codes, Claude `result` errors and `StopFailure` kinds, OpenCode
error names with their HTTP status and native `isRetryable` flag, then the words of
the error. The outcome distinguishes `model_refused`, `stream_ended`, a process
exit or signal (`provider_crashed`), and a transport failure (`network`). The reason
for a CLI exit includes its status when the kernel observed it. Rejected Codex
dispatches retain structured `error.data.codexErrorInfo` when present.
`explicit_provider_error` records the termination provenance.
`provider_termination.failure` carries the typed cause. A declined sign-in recovery
preserves the original typed cause and message.

The error entry and settled-turn history record the failure. The parent's
`child_finished` receipt carries its `outcome` and `finished_at_ms`.
`chariox.get_session_agent` and `chariox.list_session_agents` include the last failure
and its timestamp for an agent in Error. Inspection reads the durable settlement
after a restart. A completed deadline stop takes precedence over an earlier Error.
Agent inspection returns `ended (deadline)` and session activity returns
`ended_deadline`.

`interrupted_by_restart` is a turn the kernel restarted in the middle of and could
not resume (its reason names only what the kernel observed, such as a locked Vault
that refused the launch, or that no provider session identified the turn). A turn the
task already went on from under a continuation prompt ends without an outcome. The
turn settles as failed, not cancelled; the agent is in the `error` state; one `SubmitPrompt` on the same agent continues the same provider
conversation and its turn ends `completed` with its own turn id. A turn that
restart recovery does resume ends with the outcome of the resumed turn.
A provider run whose process is gone and whose exit the kernel never saw is
`provider_crashed`, retryable.
The provider-error transcript entry of a failed turn, shown by every client, reads
`<controlled explanation> <recovery>`, for example `The provider is at capacity.
Try again in a moment or choose another model.` It replaces the earlier `Provider prompt
dispatch failed: <message>` entry and, for a process exit, the bare exit text; the
entry text carries no new serialized field. A Claude account whose plan limit is
reached still passes the credential check, because the limit answer proves the token
authenticated. Claude's `You've hit your <session|weekly|usage|...> limit` dialogs are
all usage limits. A turn on another machine whose provider stopped answering gets no
such entry (see Failed requests).

Every source kernel filters its own durable part. The gateway commits imported
records and each source cursor together before acknowledging that source. Target
restart and relay loss preserve parts and cursors. Pending inboxes retain at most
100,000 records, replacing removed ranges with explicit per-kernel gaps. Source
acknowledgements update bounded forwarding counters in the subscription metadata;
those counters contain subject identifiers and counts only.

Grant expiry, revoke, holder exit, a home-kernel restart (except of a grant that
lasts until its holder exits, which keeps its subscription) and explicit cancellation
end the subscription. The final control record is the only reply an admitted wait
may send after its grant ends. Remote cleanup remains durable through reconnect.
Sessions and agents created under an external grant are followed automatically;
`no_subscribe: true` on CreateSession, SpawnAgent or SpawnAgents opts out.

Creation and event interest have separate outcomes. `SessionCreated`, `AgentSpawned`
and `AgentsSpawned` retain their successful IDs if automatic following fails,
including an already cancelled subscription or the 1,024-target limit. The reply
then includes optional `event_subscription_error: {code, message}` (code
`events_subscription_failed`); normal success omits it. Keep the returned IDs
and recover the subscription rather than retrying creation. Local 585 covers
this metadata too; relay peer 181 is unchanged.

A steer is observable by the outside agent that sent it. When `SteerActivePrompt`
has been taken by the agent's provider (the home provider or the leased worker),
the kernel records `{ "type": "steer", "value": { "steer_id" } }` for the agent,
where `steer_id` is the prompt id in the `ActivePromptSteered` reply. A refused or rejected steer records nothing. A steer admitted as the next
prompt produces the normal prompt lifecycle events. If the event cannot be recorded after
delivery, the request fails with the code `prompt_steer_event_unrecorded` and a
message that names the steer id, says it was delivered and must not be sent again;
it is distinct from `prompt_steer_rejected`, which means nothing was delivered.
When `SteerQueuedPrompt` goes to an agent on another machine and that machine does
not confirm it, the request fails with `prompt_steer_waiting`: the message is held
in the queue and settles by itself, so do not send it again. If the hold could not
be saved, the code is `prompt_steer_unconfirmed`; check the agent first.
Local 591 and relay peer 197 add this event shape, and
`RelayStatus.status.capabilities` advertises `outside_steer_events_v1` for it.

MP-08 / MP-09 / MP-10 / MP-11, local 631 / peer 234: the gateway records
per-kernel health transitions in the same grant-owned inbox:
`{ "type": "kernel_health", "value": { "online": false,
"reason": "kernel_offline" } }`. `kernel` identifies the followed source;
`session_id` and `machine` are empty for this kernel-level control record, and
`agent_id` is absent. `reason` is the gateway error code (a reason class, without
error details), `events_part_failed` for a remote part failure, or `connected` on
recovery. A non-retryable refusal of a caller's `SubscribeEvents` is returned
without changing the health baseline or appending a health event. Background
pump failures still update subscription health and append a transition, including
persistent non-retryable refusals. The first successful connection
establishes a baseline; an initial failure and each later online/offline change
append a durable event. Repeated failures, including a different failure reason,
do not append duplicates; `GetEventSubscription` retains the current full error.
A busy kernel is not an outage: a pull request that times out (`kernel_request_timeout`, 5 seconds per request)
changes nothing until the requests have timed out for 15 seconds with no answer in between; only then is the
kernel offline. Every other failure is reported at once.
The health observation and inbox append commit together. Events have home
cursors, retain normal ordering and acknowledgement rules, wake an outstanding
`WaitEvents`, and never enter another grant's inbox. Removed targets and ended
subscriptions collect no later health events. Callers that depend on these wakes
require gateway protocol 631; existing CLI callers keep their supported minimum.
Retention excludes home-observed health records from source gap ranges and
dropped counts. A kernel's gap position still advances through its dropped
health records so an unacknowledged listed cursor cannot silently skip a lost
transition. Health-only loss advances the home cursor floor, even when other
kernels retain source gaps, without fabricating source loss; subscription status
retains the current health.
A followed target that its kernel refuses (`events_refused`: its session ended before the
install reached the kernel) no longer stops the
kernel's other targets from being pulled: the home kernel drops it and records
`{ "type": "session", "value": { "state": "ended" } }` (`agent_removed` for an
agent target) for it, with an empty `machine`. Any other permanent error of the install
is a health failure of the kernel and ends no target. A kernel that holds no part of the
subscription settles the cleanup the home kernel owes it.
An ended subscription keeps its unread events and ending receipt for 24 hours;
after that it is deleted with its events, unless a remote cleanup it owes is still
pending, and a request for it is answered like one for a subscription that never
existed.
The relay remains an opaque carrier and clients need no health polling.

File writes and file transfers alone are not inbox events. Lane coordination
uses the existing explicit interaction primitive: follow the lane's Room/agent,
then have that agent call `request_popup` with the question, fixed choice ids and
exact replies, and a bounded timeout. The outside inbox receives the pending
interaction with `refs.interaction_id`; read that Room's interaction through
`GetSessionState`, then answer using `RespondToInteraction { session_id,
interaction_id, choice_id }` on the event's kernel. Follow resolution normally.
Do not use a handoff file's appearance as an implicit question. This keeps
ordinary files and transfers independent from request/reply coordination and
adds no filesystem watch lifecycle or path authorization surface. In the c3
coordinator, file-only asks in `flat`/`lanewait`/`watch` must move to this path;
file/resource monitoring that is not a lane question keeps its explicit watcher.
With a 631 gateway, `c3-wait.sh` can invoke `chariox events wait` directly and
delete its post-wait `events subscription` request and synthetic exit-4 branch:
health changes now return exit 0 with an event and the next cursor, even during
a long wait. Inspect `value.online` and retain the subscription on disconnect;
never replay an uncertain command automatically.

Focused red/green drill: `scripts/drills/outside-health-events.mjs` takes private
`--kernel-binary`, `--cli-binary`, `--relay-binary`, `--state-root` and
`--evidence-dir` paths. `--binary-manifest` names JSON containing `expectation`
(`base` or `green`) and a `head` (40 hex characters) and `sha256` for each of
`kernel`, `cli` and `relay`; binary hashes must match before anything starts.
It runs the native CLI against two real kernels and a local scoped relay,
checks a terminal exit, interrupts a drained wait by stopping the worker, and
starts recovery while a second wait is outstanding. `--expect-base` asserts
the old timeout behavior; without it both health wakes and increasing cursors
are required. The drill removes its state and stops only its recorded children.

### MP-08 / MP-10 / MP-11: live browser layout (629/232)

Allocated local 629/peer 232 adds `KernelBrowser.command={op:"resize",tab_id,generation,width,height}`.
The result is `{width,height}` in CSS pixels. The current bounds are 320×200 through 1920×1080.
This is a normal owner/agent mutation on the existing Tab and action ledger. It does not start a
stopped browser or grant observation/input. Native rectangles retire before the owned window
changes; fresh captures repeat the ordinary document, policy, ownership and pixel checks.
Mirror registrations remain attached. Resize sets one shared window layout for every existing
and subsequently opened Tab until the browser stops or another resize replaces it. This intentionally
takes precedence over protocol 560 subscription layouts: remote browser observers see the same
page geometry, and opening or closing a viewer does not restore its previous layout.
An acknowledgement confirms layout application, not client paint.

The web sends the newest container size per animation frame with one request in flight. It reflows
mirror CSS without scaling; video retains its old pixels unscaled, cropped/padded until the new
capture arrives. Kernels below 629 retain the existing fitted layout and receive no resize command.
Functional and performance acceptance must be recorded separately from this protocol contract.

### MP-08 / MP-10: viewport-first mirror snapshot and `:visited` links (629/232)

Allocated local 629 adds two opt-in `mirror_subscribe` capabilities for `wire:2`; the
subscribed reply echoes each one it accepted.

`viewport_first:true` lets the reset snapshot carry the on-screen part of the document first.
An off-screen block-level element in normal flow may arrive without its children and with
`deferred:[x,y,width,height,height_pin,margin_top,margin_bottom]` in document CSS pixels; the
viewer holds that box until the children arrive in later `children` ops. Packets carry
`snapshot_viewport_complete` once every on-screen node has been sent and the document has loaded.
The web hands over on it only when each kept box sits where the page has it, and otherwise waits
for `snapshot_complete` as before. A subscription that did not ask receives whole snapshots and no
viewport flag. Kernels below 629 and older viewers keep the existing behaviour.

`visited_links:true` lets a link the kernel saw visited travel with `href:""` instead of `href:"#"`; the
viewer draws it `:visited`, because an empty `href` names the viewer document itself. Like Chrome's
partitioned visited links, a visit counts on the origin whose page started it (a typed URL on its own
origin). The kernel keeps the 4096 most recent visits of the browser profile in memory, applies them
at each snapshot and re-marks a link visited later with an ordinary `attr` op, without a reset. A
viewer that did not ask never receives an empty `href`, and its validator keeps refusing one.

The relay never parses mirror records, which travel inside `KernelBrowser` results; peer 232 is
raised for the resize command above. The web offers the new fields only to kernels at local 629 or
later.

### MP-08 / MP-10: mirror layout deltas (local 1015)

Local 1015 (relay peer unchanged) adds the opt-in `mirror_subscribe` capability `layout_delta:true` for `wire:2`; the
subscribed reply echoes it when accepted. The viewer already re-lays out its copy of the page at a new size in the same
frame (the live layout contract above). For such a subscription, a change of the page size no longer resets the stream with
`resetReason` `layout` once its snapshot is complete (`snapshot_complete`, so no `deferred` box still holds the old
geometry), nor before that while the page keeps its width: the next credit is an ordinary delta whose header carries `css_width` and `css_height`, sent at
once to a credit that is waiting for the page. Region stills are taken again at the new size, and what the page's own
script changes in reaction (sizes, moved nodes, classes) follows as ordinary ops. A delta without the two fields keeps
the base's size. The first packet follows the same rule: it names the size its region stills were taken at, which can be
newer than the one its read began at. The viewer keeps its DOM, so no transition replays and the page is not laid out twice. A subscription
without the capability, or with deferred boxes open at another width, still re-snapshots as before. Older kernels refuse the unknown field,
so the web asks only kernels at 1015 or later. `browser-mirror2-layout-delta-1015.json` pins the shape (Rust hash test
`browser_mirror2_layout_delta_1015_shape_is_pinned`).

### Row 2007: changed lists of children (local 1092)

Local 1092 (relay peer unchanged) adds the opt-in `mirror_subscribe` capability `child_splice:true` for `wire:2`; the
subscribed reply echoes it when accepted. A `children` op names every child its parent has. Each part of a large page, and
each later change of a long list, therefore repeated the whole list, which is larger than the deflate window and so is not
packed away. For a subscription with the capability such an op may carry `splice: [first, removed]`: `children` then
holds only the ids that replace `removed` entries from position `first` on in the parent's last list. `nodes` is as before.

Both sides remember a parent's last list from the `children` ops alone, in the order of the packets and by the same rules:
a reset packet (`reset`) forgets all lists; a list of fewer than 64 children is not remembered; at most 64 lists are, and the
one that no op named for longest goes first. The first op for a parent, and one whose list is new for the most part, names
all children without `splice`. A viewer refuses a `splice` that does not fit the remembered list and asks for a reset on the same subscription.
Subscriptions without the capability get whole lists. Older kernels refuse the unknown field, so the web asks only kernels at
1092 or later. `browser-mirror2-child-splice-1092.json` pins the shape (Rust hash test
`browser_mirror2_child_splice_1092_shape_is_pinned`).


### Row 1449: a live region cut out of the screen (local 1088)

Local 1088 (relay peer unchanged) adds `layers_included: true` to the answer of a `display_subscribe` for a region. It says that
the region's pixels are cut out of the screen: what the page draws over the region (a dark see-through layer over a video) is in
them. The viewer draws that layer again above the video, so it takes the share of every even see-through layer out of the live
picture. Without the field the pixels are the element's own and stay as they are; an older kernel sends none, and its viewer
behaves as before. `browser-display-layers-1088.json` pins the shape (Rust hash test `browser_display_layers_1088_shape_is_pinned`).


### Row 1449: the room of a page's scrollbar (local 1083)

Local 1083 (relay peer unchanged) adds the mirror v2 op `{op:"gutter", id, width, hidden:[x, y]}` for a document. `width` is the
measured room in CSS px that the page's own scrollbar takes beside the document; `hidden` names the axes whose scrollbar the page
hides itself. The viewer lays its copy out beside exactly that room instead of working it out from the page's style rules, so text
wraps where the page's does. It arrives with the snapshot and again when it changes; a document that was never named has no room
and hides nothing. `browser-mirror2-scrollbar-room-1083.json` pins the shape (Rust hash test
`browser_mirror2_scrollbar_room_1083_shape_is_pinned`).

### MP-08 / MP-10 / MP-11: visible-page video follows a resize (local 1015)

Local 1015 (relay peer unchanged) adds the opt-in `display_subscribe` field `resize_rebind:true` for a default visible-page
subscription (no `target`). A viewer asks for it only of a kernel that advertises the capability `display_resize_rebind_v1`
in its status; the reply echoes it when accepted. Without it, a resize of the Browser window retires the window binding
(`viewport_resize`), so every visible-page crop on it is removed and the viewer re-subscribes. For a subscription that
asked, the kernel instead keeps it: credits wait (bounded) while the kernel admits the same Tab and document on the resized
window through the same visible-page admission (layout read, geometry, native attestation, lease, Vault projection). It then
swaps that capture into the subscription (same `subscription_id` and `binding_id`), and its encoder restarts with a key frame
at the new size. Every frame of such a subscription carries `binding_sequence`, the window epoch its binding is at. A viewer
accepts a frame whose `binding_sequence` is later than its binding's `sequence` as the same binding at that epoch and at the
frame's CSS size (validated as a region binding, at the binding's density or, for a still, its `viewer_scale`), and names
that epoch in input. The kernel refuses input naming the old one, as it refuses any stale epoch. If the admission refuses
(another document, a covered page, protection) or does not finish in 3 s, the subscription is removed exactly as before. A
subscription without the field keeps the retire-and-resubscribe behaviour. `browser-display-resize-rebind-1015.json` pins the
shape (Rust hash test `row487_display_resize_rebind_1015_shape_is_pinned`).

### OSS landing union protocol 629 / peer 232

The combined landing keeps local protocol 629 and peer 232. It includes the
viewport resize, viewport-first mirror and visited-link shapes from 629/232,
and the optional prompt attachment history `size_bytes` from 627/230. Web clients
using live browser layout or attachment size metadata require local 629; peer
kernels forwarding these operations require peer 232. The encrypted carrier's
12 MiB prompt request admission changes bounds without adding a wire shape.
Older history without `size_bytes` remains readable. The protocol fixtures and
shape/hash tests cover both changes under this shared pair.


### Run a command

`RunCommand` carries pipe operations on an explicit target. `kernel` runs on the
selected kernel with no Room or attachment. `room_workspace { session_id }`
runs in the Room's workspace. `agent_slice { session_id, agent_id }` runs where
the Room agent runs, including on a leased worker. The owner or a grant covering
the target authorizes each operation. `run_command_v1` advertises this contract.
The relay carries opaque encrypted requests and responses.

- `exec_open { command: [program, ...args], directory?, timeout_ms? }` validates
  argv and the working directory and allocates `exec_opened { exec_id }` before
  spawning. The kernel target defaults to the kernel user's home. A Room or
  agent target confines a supplied directory to its workspace. The launch
  intent carries no resolved Vault values, environment or descriptors.
- A time limit is enforced by the kernel running the process. It reports
  `timed_out { timeout_ms, exit }` after stopping and reaping the command.
  `exit` is `not_started` for a launch that expired before spawning, or the
  observed `exited { code }` or `signaled { signal }` state.
  Output continues through the same independent pipes.
- MP-08 / MP-09 / MP-10 / MP-11: resource admission holds a binary launch before
  spawn when its predicted memory or disk need does not fit. Concurrent binary
  decisions reserve capacity in the existing resource pool. `exec_list` returns
  tagged `queued { wait }`, `starting`, `running` or `finished` state, the original
  command and its owner. `exec_start_now { exec_id }` admits only queued work;
  cancellation before dispatch never starts the user program. The original
  authority is checked again immediately before spawn. A gateway submission
  retains the existing remote-requester lease and the authenticated gateway's
  admission generation. Grant-end delivery, lease expiry or target revocation
  ends queued authority; re-pairing the same key cannot revive an old intent.
  Queueing preserves the
  same bounded stdin offsets, stdout/stderr cursors, cancellation and reader
  lease. Queued work counts as busy for the managed shutdown fence.
- Observed process `held` and `paused` states still describe programs that have
  already executed. Their existing Run anyway control continues the same
  process. They cannot be converted into new launch intents or placed elsewhere.
  VM acquisition, verified context transfer and durable remote claim/results
  remain separate unfinished work; this protocol change does not advertise them.
- `exec_place { exec_id, kernel, directory? }` runs a launch that is still
  `queued` on another of the owner's kernels and answers `exec_opened { exec_id }`
  (the same ID stays the handle on this kernel). A started or finished exec is
  refused `exec_not_queued`; the launch then keeps running where it is. The caller
  is the owner's person (under the owner's own gateway grant, `owner:<user>`) or
  the agent that started the launch (under its own live reach, so ending the run
  ends the placement); another agent, a stranger, an agent slice target and a
  request that arrives through a gateway are refused (`exec_not_yours`,
  `exec_place_not_here`, ownership errors). `kernel` is a name `chariox kernels`
  lists; an unknown, ambiguous, offline, unpaired or too old kernel is refused with
  the gateway's own typed error and the launch stays queued. The kernel first makes
  a Room on the target in `directory` (default: the target kernel's own default Room
  directory, read with `GetRoomListSnapshot` under command id
  `place:<exec_id>:target`; a target without one refuses with
  `exec_target_no_directory`; command id `place:<exec_id>:room`), then opens the command there (`place:<exec_id>:open`) and
  forwards stdin offsets, output cursors and cancellation to it. A request whose
  outcome stays unknown after one retry with the same command id ends the launch
  `failed`, saying the other kernel may have started it; it is never replayed. The
  target labels the process `<origin kernel>/<agent>`; the holding kernel keeps its
  own agent as the owner of the row. The Room made on the target is not removed
  when the command ends.
- `exec_listed` rows may carry `placeable_on: [kernel name]` on a `queued` row:
  the owner's other online, gateway-ready kernels, for a caller that may place that
  launch (the owner's person, or the agent that started it). Absent otherwise,
  and when the kernel list cannot be had; clients offer placement only from it.
- `exec_list {}` returns `exec_listed { execs }` for the selected target. Each entry
  has `exec_id`, tagged `state`, `age_ms`, `buffered_bytes`, `command` and `owner`.
  It uses the same Room authority and worker forwarding as all exec operations.
- `exec_write { exec_id, offset, data_base64 }` accepts at most 256 KiB at the
  next stdin byte offset; `exec_input { next_offset }` acknowledges admission to
  the bounded input queue. A repeated last write with identical bytes is safe.
  `exec_input_busy` means retry that same offset after draining output. No byte
  count or time limit applies to the whole stream.
- `exec_stdin_close { exec_id, offset }` queues EOF after accepted writes.
- `exec_read { exec_id, after_cursor, wait_ms }` acknowledges all output through
  that cursor and returns `exec_output { chunks, next_cursor, outcome }`.
  Each chunk is `{ cursor, stream: stdout|stderr, data_base64 }`; cursors start
  at one and increase across both streams. Per-stream bytes stay ordered;
  cross-stream order records read arrival, not OS write chronology. A page has
  at most 256 KiB of raw data. Waits cap at 240 s. Empty pages retain the cursor.
  Output is replayable until acknowledged; stale or never-issued cursors fail
  explicitly. `outcome` is present only on a page containing the final output,
  after process reaping and both output pipes settle: `exited { code }`,
  `signaled { signal }` or `failed { message }`.
- `exec_cancel { exec_id }` cancels the owned process and closes its pipes;
  already-buffered output remains available. Cancellation before pipe EOF publishes
  `failed` with `command canceled before its output ended; the stream is incomplete`,
  even if the process exited zero. Lease expiry uses `expired` in that message;
  an actual pipe read error retains its I/O failure reason.
  `exec_close { exec_id }` cancels and
  releases the record. Room end and kernel shutdown cancel all owned execs.

Each exec retains at most 1 MiB / 128 chunks of unacknowledged raw output,
one 32 KiB read per output pipe and eight stdin chunks (at most 2 MiB queued,
plus one 256 KiB write in flight). Full output buffers stop
reading the child pipes; full input queues refuse new admission. Slow readers
therefore apply backpressure without dropping bytes. There are at most sixteen
records per Room and sixty-four per kernel, including completed records: close
collected commands. List execs to discover abandoned IDs, then close them to
reclaim their processes. A record expires five minutes after its last output
read request, including completed records. A read renews that lease on entry;
listing, stdin writes and the completion of an old long poll do not. Expiry removes the record, kills the
owned process tree and reaps it before releasing managed work. A disconnected
reader can resume within that bound using its exec ID, accepted stdin offset
and last consumed output cursor; disconnect never reruns the command. Records
and bytes are memory-only: a kernel restart invalidates them and a crash leaves
command outcomes unknown. These bytes never enter Room history or the persistent
gateway ledger. Open uses the existing at-most-once ledger; chunk,
EOF, list, read, cancel and close operations are repeatable without growing it.
Managed placement uses the same implementation; running execs count as work and
respect the existing quiescence fence, preserving automatic shutdown policy.

`chariox exec [--kernel NAME] --session ROOM [--host-agent AGENT] -- argv...`
wires binary stdin/stdout/stderr directly, drains both output pipes while feeding
stdin, closes stdin on EOF, and returns the remote code (128 + signal on Unix).
While a local stdout or stderr write is pending, the CLI renews the reader lease
every minute with a non-waiting read at its last locally consumed cursor. The
renewal's page is left unconsumed; the CLI settles any in-flight renewal before
its next normal read acknowledges more bytes.
SIGINT/SIGTERM cancel the remote command before closing it. Transport loss is
reported with the exec ID and cursors; commands are never automatically replayed.

### Shared page JavaScript dialogs (local 630 / peer 233)

MP-08 / MP-09 / MP-10 / MP-11: browser `state` and `state_wait` expose
`dialogs[]` with `dialog_id`, `tab_id`, `generation`, `document_id`, `kind`
(`alert`, `confirm`, `prompt`, `beforeunload`), `message` and `origin`.
Prompts also publish their bounded initial reply as `default_prompt`, so the
viewer input shows the page's default. Defaults never enter the event journal
or dialog-answer results; oversized defaults remain controller-local.
The kernel controller retains one pending identity per page from CDP opening
and closing events, independently of native Chrome window availability.
A dialog opening during a state read releases that read without waiting on
its blocked renderer. Navigation, target retirement and disconnect retire it.

Viewers and agent browser tools answer through the same `KernelBrowser`
`dialog` command with the four exact identity fields and `action` (`accept`
or `dismiss`). Optional `prompt_text` is bounded to 2048 UTF-8 bytes; omission
preserves the private prompt default and an explicit empty string clears it.
Defaults and entered replies are excluded from the event journal. A replaced,
answered or concurrently claimed identity is refused without answering another
dialog. The answer bypasses renderer observation barriers, retains ordinary
browser authority checks and wakes shared state readers.

The Web dialog presentation depends on 630 and feature-detects the optional
field; older kernels keep their existing behavior and the overall Web minimum
does not rise. Both native-window and mirror/video viewers use this shared
state. The relay remains an opaque encrypted carrier.

MP-08 / MP-09 / MP-10 / MP-11: local v710 exposes metadata-only
`ListProviderAccountCopyOffers` and recipient-initiated
`CopyProviderAccountFromKernel`. When the owner's own client sends it, choosing the
offer is the consent and the recipient raises no decision. When anything else sends it
(an agent, a leased or remote run, a Metaagent), recipient consent is an existing detached
kernel operation interaction, answered through `AnswerUserDomainInteraction`.
Peer v274 adds `RequestProviderAccountCopy`, bound to the authenticated
same-owner recipient's kernel identity and key. It reuses the independent
Vault-backed account transfer and `ProviderAccountCopyReceipt`; it does not
create a worker lease or enable synchronization. See
[provider account copy](drills/PROVIDER_ACCOUNT_COPY.md).
## Semantic session activity (local 780 / peer 330)

MP-08 / MP-09 / MP-10 / MP-11: public snapshot schema 14 and persisted sessions carry `last_activity_at_ms`. The kernel advances it for prompt admission, agent turn start/end, completed agent messages, and answered interactions. Focus, configuration, output acknowledgement, presence, heartbeat, and connection updates never advance it. Clients order from this field, with creation time and id as fixed tie breakers. Session metadata writes and replay preserve the greatest activity timestamp.

The focused local 780 / peer 330 drill is `node scripts/session-activity-drill.mjs <external-workspace> <linked-codex-profile-id>`, with `CHARIOX_HOME` and `CHARIOX_KERNEL_PORT` set for an isolated running kernel. It exercises schema 14, pin insertion timestamps, focus without activity, a real Codex turn, and activity invalidation of paged reads. It deletes its session and closes its attachment when finished.

`ListRoomListSessions` accepts `inventory_version` from the initial snapshot. A changed version returns `room_list_changed`; the client rereads the snapshot and publishes only a complete list. Cursors bind activity time, creation time, and session id.

Projects and sessions persist `pinned_at_ms` when their pin changes from off to on. Clients preserve pin insertion order with this field; pinning never changes semantic session activity.
MP-08 / MP-09 / MP-10 / MP-11: local 810 / peer 360 adds optional `identity_summary` to each `ProviderUsageAccount`. This is provider-reported public account identity, never a credential or profile path. Claude browser input is validated in the kernel: incomplete callbacks return `provider_login_code_incomplete`, malformed callbacks return `provider_login_code_invalid`, and neither consumes the running attempt. Duplicate completed account labels return `provider_account_name_taken`. Unfinished managed profiles reuse their isolated account root.

MP-08 / MP-09 / MP-10 / MP-11: local 811 / peer 361 adds optional `problem` to the ephemeral `RuntimeProviderLogin` projection. The kernel supplies code-validation/rejection feedback and omits it for initial instructions. A newly attached client can show retry feedback without interpreting message wording; a new interaction request answers a submitted code even when the feedback repeats. The field follows the existing human-only login projection and is excluded from model context and history.

### Durable agent Move peer carrier (638/240)

MP-08 / MP-09 / MP-10 / MP-11: `AgentMove` peer messages identify the home,
source, target, owner, operation generation, and pinned kernel keys. They
prepare source capture, transfer bounded workspace/native chunks, publish a
Project receipt, attach a backing, and activate or retire execution. The
ordinary encrypted peer admission and lease caller checks apply. Temporary
peer connection suffixes identify the same canonical home kernel.

The home owns commitment and retries. Publishing files or probing native state
does not authorize a prompt. Native bytes stay in protected artifacts and peer
transport; the public client protocol gains no native-history projection.

### MP-08 / MP-09 / MP-10 / MP-11: composed Move resource receipts (639/241)

Move binds its selected account configuration, granted extension manifest,
skill hashes and Project setup definition before source capture. Home checks
that selection again across preparation waits and before committing. Home MCP
authority and authenticated forwarding stay at home; required skills are
materialized and verified through ordinary worker package admission.

The encrypted AttachTarget reply carries a typed readiness receipt for the
exact Move identity/generation, requirements digest, workspace/native artifact
digests, target Project/account and backing agent. Project setup uses the
ordinary target-native setup engine before readiness. ActivateTarget requires
that receipt and durably records a separate commit receipt before replying.
Repeating activation queries the same recorded result rather than starting a
second execution. Account transfer retains the existing no-overwrite/native
validation and rollback behavior; no Vault or provider profile tree is copied.
These private peer carriers require peer protocol 241. Existing public Move requests retain
their shapes; local protocol 639 binds the integrated contract.

### MP-08 / MP-09 / MP-10 / MP-11: kernel-owned deferred Move (639)

`MoveAgentToRemote.machine_ref` accepts a kernel label from the gateway's live machine list.
The kernel resolves the label before checking Room placement and keeps that kernel ID if the
Move waits. Duplicate labels require a kernel ID. A machine ID still selects a worker on that machine.

A `MoveAgentToRemote` / `MoveAgentToLocal` request made while the agent's turn
runs is acknowledged at once. The reply is the ordinary `AgentMovedToRemote` /
`AgentMovedToLocal` whose agent carries `agent_move: {"state":
"waiting_for_turn", "target_ref"?}`; the home kernel, not the request, holds the
wait, so a request that ends or a client that reloads does not lose it. The same
`agent_move` status is published with every `agent.updated` event and Room
snapshot: `moving` while the Move runs, and
`{"state":"failed","reason"}` when it cannot continue. A failed status stays
(with its journalled operation, if any) until the person cancels it with
`MoveAgentToLocal{abort_pending}` or asks for the Move again. Success and a
cancelled wait remove the status. A kernel restart ends a wait for a turn. A
Move requested while the agent is idle still answers when it is done.

### Integration received events — local 911 / relay peer 362

`ListEventConnectionEvents { connection_id, limit }` returns
`EventConnectionEvents { page }` with the webhooks the integration's generator
received for the calling owner, newest first (`limit` defaults to 50, at most
200). Each event carries its delivery id, event type, `connection_scope`, a short
`subject` such as `#1026`, `received_at_ms`, `published_at_ms`, `attempts`,
`publication_count`, `last_error` and one `status`: `pending` (stored, still being
retried), `published`, `unmatched` (no active trigger was left to receive it) or
`failed` (retries ran out; `last_error` names why). The provider payload, prompt
and reply context are never part of the view.
`ReplayEventConnectionEvent { connection_id, delivery_id }` publishes one stored
event again with a fresh attempt budget and returns `EventConnectionEventReplayed
{ result: { event } }`; AEDS dedupes on the occurrence id, so replaying an event it
already holds starts no second run. A replay of an event that another attempt is
publishing right now is refused with a conflict; an unknown delivery id, or one of
another owner, answers not found.
Both are served by the generator's `POST /v1/events/query` and `/v1/events/replay`
management routes (docs/AEGS_SDK.md). Clients need kernel protocol ≥911
(`integrationReceivedEventsMinimumProtocolVersion`). Relay peer 362 only pairs the
embedded local response union with local 911. The managed-upgrade predecessor list
holds the current release (636) and the one before it (629).

### Bounded daemon health diagnostics (local 790)

`GetDaemonHealth` returns a collected snapshot. `metadata.generated_at_ms` is its
collection time; repeated reads can share the same snapshot. Collection runs
outside the request worker and normally refreshes once a second.

`projection_invariants` includes `mismatch_count` and
`mismatch_counts_by_kind`; `mismatches` is a sample of at most sixteen entries.
`sample_counts` maps diagnostic collection paths to their counts before
sampling; child collections count the parents included in the sample. Nested
arrays and long diagnostic text are sampled to keep the complete
response below 64 KiB. Counts remain authoritative when a sample is shortened.
`sample_counts.browser_native_frame_channel_unavailable` is present only while that
many browser controllers run without the native display frame channel (the kernel could
not open its short socket, so Node publishes every frame and video is slower); it is
absent when every controller has the channel. The key is not a collection and the response
shape is unchanged.

`request_timings` contains the most recent 128 completed requests per kind, up to
1,024 known kinds. Each entry has `kind`, `samples`, and p50/p95/max distributions
for `queue_us`, `handler_us`, `durable_wait_us`, `durable_commit_us`, `fsync_us`,
and `response_bytes`. Handler time includes durable waits and excludes actor
queue time. Sync time measures actual SQLite VFS and terminal-artifact sync calls; batched
requests share the batch's commit/sync time. Response size measures the JSON response body.
Metrics contain no request payloads, identifiers, paths or credentials. The health
response samples timing entries when necessary, with the full kind count in
`sample_counts.request_timings`. Relay peer shapes are unchanged.

### Contacts

`PersonContacts { command }` (local 1052, relay peer 474) reads and changes the person's contacts, which every
machine the person owns keeps, with or without a phone's address book. Only the kernel's owner may send it (`not_owner`),
and a locked phone refuses it (`device_locked`). It replaces the `contacts` area of `Device`, which no longer exists. The
step is in `action`, and the reply is `PersonContacts { contacts }`, told apart by `kind`.

A contact is `{ id, details }`. `details` has a `name` (empty for one saved with a number or an address only), `phones`
(`{ number, label? }` with `mobile`, `home`, `work` or `other`), `emails` (`{ address, label? }` with `home`, `work` or
`other`), `aliases` (other names), `handles` (`{ namespace, value }`, what a service knows the person by), `note`,
`organization`, `photo` (the sha256 of a person asset, read with `ReadPersonAsset`), `favorite` and `is_me`. What a
contact does not have is left out.

- `list { query?, limit?, offset? }` answers `list { contacts, total, next_offset? }` by name; `limit` is 1 to 2000, 50
  when absent. `query` keeps those with it in a name, the organization, an address or a handle, and those whose number it
  is, however it is written. `by_number { number }` answers everyone who has the number, and `get { id }` one `contact`.
- `create { contact }`, `update { id, was?, now }` and `delete { id }`. An update changes what differs between `was`, the
  contact as the editor opened it, and `now`, so what another machine changed meanwhile stays; without `was` the contact
  says afterwards what `now` says. A client with an editor sends `was`.
- Two contacts are shown as one only when they share a number or an address and their names are equal or one has none.
  `maybe_one` answers the other pairs that may be one person, and `answer_maybe_one { one, other, same }` takes the
  person's answer: they become one contact, or are not asked about again. No client and no agent answers for the person.
- `preview_import { vcard_text? | path? }` says what an import of a vCard 2.1, 3.0 or 4.0 text or file of at most 16 MiB
  would do, `import_vcard` does it, and `undo_import { batch_id }` takes one of the latest eight imports back until the
  kernel stops. `kept` counts contacts that were changed since and stay. `export_vcard { ids?, offset? }` answers vCard
  text in parts; the parts in their order, each asked for with the `next_offset` before it, are the file.
- On a machine with a phone's address book (evolution-data-server), `take_book_over` takes every contact of it over, after
  the kernel wrote a private copy and read it back, and keeps both the same from then on. `book_status` answers how it
  stands: `no_address_book`, `not_taken_over`, `taking_over`, `take_over_failed` (nothing was changed),
  `taken_over { since_ms }`, `many_gone { since_ms, known, gone }` or `put_back`. Until the contacts are taken over, names
  of callers still come from the phone's address book. `put_book_back` makes the address book as the copy has it and ends
  the exchange, until `take_book_over` starts it again; the contacts here stay.
  When many contacts were gone from the address book at once, nothing goes on until `answer_book_gone { deleted }`.

Every machine of the owner keeps a full copy, and they exchange changes directly (relay peer 474), with no client open.
`ReadContactChanges { after? }` answers `ContactChanges { contacts, read, more? }`: contacts with their history, deleted
ones too, after the place `read` of an earlier answer; a place in another store answers everything. The reader stores the
contacts and the place together, so a stop in between loses and doubles nothing. `ContactsChanged { now }` tells the others
that there is something to read, and `ReadContactPhoto { sha256 }` answers a photo that a contact names. A machine asks
every other one when it starts, when its relay link is up and every 30 minutes. Only kernels of the same owner are
answered; slices and leased workers neither ask nor answer.

The kernel resource `person_contacts` (no parameters) is `{ sequence, photos, book }` and holds no contact: `sequence`
moves with every change, whoever made it, and a client reads its list again then. `photos` moves when photos came from
another machine after their contacts, and a client asks again for those it could not read. `list`, `get`, `by_number`, `maybe_one`,
`preview_import`, `export_vcard` and `book_status` are reads; they run again on a retry and are neither cached nor audited.
Every other command is a change with a receipt.

Contact data is the person's. A command record holds the step and ids only, so do receipt fingerprints; an answer is never
in the command cache's file, `Debug` output shows counts, and the kernel logs no contact. Refusals are machine request
errors: `contacts_not_found`, `contacts_invalid`, `contacts_limit_invalid`, `contacts_import_not_found`,
`contacts_absent`, `contacts_unavailable`, `contacts_unreadable`, `contacts_refused`, `contacts_changed`,
`contacts_book_not_loaded`, `contacts_book_unreadable`, `contacts_book_not_taken_over`, `contacts_book_copy_failed`
and `contacts_photos_failed`. `person-contacts-1052.json` pins the shapes (Rust test `person_contacts_1052_snapshot`).

Minimum-client decision: a client that shows contacts requires 1052 (`contactsMinimumProtocolVersion`) and says that an
older machine needs an update.

### Room state, finished tasks and machine resources

`GetSessionState`, the state inside `AttachSessionView`, and `session_snapshot` publish
the Room's current read model. Workflow labels, endpoints and controls come from
`room_workflows`. Read full definitions with `ListWorkflows` or `ResolveWorkflow` when
opening the workflow editor and read run history with `ListWorkflowRuns`. A Room
reports `connected_cli_count`. Attachments are created with `AttachToSession` or
`AttachSessionView`, and the creating client receives its own attachment ID.

`GetSessionState` and the state inside `AttachSessionView` answer `viewer_owns_room`
(local 1051): whether the caller owns this Room, as the kernel decides it. An invited
guest gets `false`. A client offers the Room's Browser, Terminal, Files and Extensions
only when it is `true`, never from comparing user ids, because a client without a Cloud
sign-in knows no user id. An absent field means `false`. The kernel checks every request
for those views again, so the field only decides what a client shows.

`ListFinishedRoomWork {session_id, before}` reads the finished work visible to the
caller, 32 entries at a time from newest to oldest; `FinishedRoomWork.work` names each
entry by `work_id` (local 1023). Omit `before` for the first page. Use
`FinishedRoomWork.next_before` unchanged for the next page, or stop when it is
null. The cursor identifies a position in that Room's durable work order and
survives a kernel reload. New work can arrive above a page already displayed.

Room process rows belong to its visible agents. Machines reads `GetMachineRoomResources
{session_id}` on demand for process and disk samples grouped by Room. The
`machine_room_resources` kernel resource uses the same request and parameters.
The resource sends updates while a client watches it.

### MP-08 / MP-09 / MP-10 / MP-11: process rows in `SessionState` — local 913 / relay peer 364

The `SessionState` response (`GetSessionState`, and the `state` of
`AttachSessionView`) carries `processes`: the same rows the live
`session_processes_changed` event carries (`owner`, `process_id`, `pid`,
`command`, `resident_set_bytes`, `cpu_millis`, `sampled_at_ms`, `age_ms`), read
when the request is answered. A one-shot `chariox request` therefore reads what
Health shows, with no subscription. Clients need no minimum raise unless they
read the field; the CLI/TUI puts it on the session it returns, so Health shows
the rows from attach. The managed-upgrade list is [629, 636, 913].

### MP-08 / MP-09 / MP-10 / MP-11: landing union 911 / peer 362

The integration lands one pair, local 911 / relay peer 362, over 910 / 361. It
carries integration received events (branch 880 / 430), session process samples,
controls and the `memory_limit` / `outside_end` terminations (branch 800 / 350)
and daemon health request timings (branch 890). A `memory_limit` or `outside_end`
provider termination carries the typed turn outcome in `failure` (`kind: other`,
not retryable, the termination reason with its byte limit), so the turn's outcome
and the termination name the same cause. The managed-upgrade list is
[629, 636, 911]. Focused checks: `cargo test -p chariox-kernel --lib protocol_shapes`
(including `local_daemon_protocol_session_process_memory_outcomes_are_versioned` and
`local_daemon_protocol_received_event_shape_is_versioned`) and
`node --test scripts/protocol-versions.test.mjs`.

### Durable local jobs across a kernel restart

A hot reload hands over a running local job and its output reader. After a full
kernel restart, an interrupted local job settles under the original job ID.
`chariox.jobs.status` returns a finished result with a null exit code, the
restart reason, and retry guidance. The result includes a bounded tail of the
saved output and a path to the retained log when one exists. An orderly stop
drains already captured output before closing the reader. After an abrupt
stop, the log contains output the previous kernel had already saved.

Multi-step commands can print a line such as `Completed: validate inputs`
after each successful step. Use those lines to identify reported completions.
Check the affected files and systems for partial work before retrying. Only
repeat work once the original process has stopped and its effects are safe to
repeat.

### MP-08 / MP-09 / MP-10 / MP-11: a hot reload's relay close — local 925 / peer 376

A kernel that stops for a hot reload (SIGUSR2, EA2-86) is back on the relay within
about a second, under the same daemon id. Its last relay message says so:
`{"kind":"close","reason":"daemon shutting down","kernel_reload":true}`. The relay
remembers the flag of the registered daemon's close and puts it on the close it sends
to that daemon's subscribed clients:
`{"kind":"close","reason":"target daemon disconnected from relay","kernel_reload":true}`.
Any other loss (an ordinary stop, a dropped socket, a replaced registration) is
announced as before, without the field (`kernel_reload` is omitted when false). The
reason string is unchanged, so clients that do not read the field keep treating the
close as temporary.

The web retries a subscription whose socket closed with `kernel_reload` every
~250 ms (+0–50 ms jitter) for up to 10 s, then falls back to its normal backoff for a
kernel that is away (up to 3 s); every other close keeps that backoff. The managed-upgrade
list is [629, 636, 911, 925]. Focused checks: `cargo test -p chariox-relay --lib
subscribers_hear_that_their_kernel_left_for_a_hot_reload` and the hot reload test
`a_hot_reload_tells_the_relay_it_is_a_reload`.

### Direct browser sessions over WebRTC — local 917 / relay peer 362

`local_browser_connect` may carry an SDP `offer`; the kernel answers
`LocalBrowserConnectIssued` with an SDP `answer` (no `endpoint`) and the browser
runs the same grant/key handshake and encrypted relay client frames over a WebRTC
data channel (binary messages: one kind byte — 0 last fragment, 1 more, 2 ping,
3 pong — then up to 16 KiB of UTF-8 text). Relay peer protocol unchanged. The
managed-upgrade list is [629, 636, 917].

The answer carries a host candidate per interface address and a server-reflexive
candidate per socket a NAT translates. The interface list is read for every offer:
after a network change the kernel binds the new addresses, stops offering the
vanished ones and keeps the sockets of addresses that remain. Both sides learn their public address from
the STUN Binding responder every relay runs on UDP 3478 of its host
(`CHARIOX_RELAY_STUN_ADDRESS`, `off` disables): the kernel asks from each of its
sockets, the browser passes `stun:<relay host>:3478` as its ICE server. STUN only
reflects addresses; no TURN, and a pair that cannot connect stays on the relay.

### Direct data channel liveness — local 926 / relay peer 377

No frame changes; the data channel's ping/pong become a contract (TR-16). The kernel
puts a ping ahead of its queued fragments every second and the browser answers each
with a pong. A browser that hears nothing for 2.5 s leaves the path and moves its
lanes to the relay as a carrier switch (commands replay, subscriptions resume from
their cursors, the open view keeps its state); the kernel ends a peer that neither
answered nor acknowledged queued data for 3 s (on a slow link the ping can wait behind
a megabyte already in SCTP; a browser still acknowledging it is alive). A viewer's display
registered again on another carrier (same viewer key, same generation) keeps the pump that
serves it: the pump moves to the new carrier with its encoder state, gate and worker lease,
and sends there once the registration response is queued, so the switch starts no pump and
asks for no independent frame (a frame the viewer missed in the switch still asks for one,
as on any lane); the carrier it left can no longer stop it. Another viewer key, another
generation or a 535 resume gets a fresh pump, which stops the one it replaces at once so a
late end cannot retire the generation the new one serves.
The way back is proven first: the browser opens and admits direct sockets for every
lane the relay carries while the relay keeps carrying them, and switches only once all
are admitted. Browsers open data channels only to kernels >=926
(`dataChannelMinimumProtocolVersion` in the web). The managed-upgrade list is
[629, 636, 911, 926].

### MP-08 / MP-09 / MP-10 / MP-11: user-side browser frame stream removed — local 919 / peer 370

The `KernelBrowser` ops `subscribe` and `poll` (the old PNG frame stream for a
user-domain browser) and the display request `subscribe` no longer exist. A client
that sends one now gets the "unsupported operation" refusal that any unknown op gets;
`unsubscribe` stays for display streams. Viewers watch a kernel browser through the
mirror and the display transport only. Relay peer 370 only pairs the embedded local
request/response union with local 919. The managed-upgrade list is [629, 636, 919].

The same pair adds the optional `paused: true` on `display_ack`: the viewer's display is
not watched. The push pump captures and sends nothing (not even the stall reprobe) and
forgets what is in flight; the acknowledgement still renews the 60 s delivery lease, so a
viewer repeats it every 20 s while hidden. Only an acknowledgement with `lost: true`
(watched again, independent frame wanted) resumes the pump; late plain acknowledgements
of frames sent before the pause do nothing.

While paused the kernel also stops the capture source: it parks a Tab or region display
(`display_park`), and for a Room display it sends the worker the peer command
`RoomSharedDisplay.command={op:"park"}`. Both renew the host binding and the home and
worker leases, so the 60 s expiry never runs for a paused view. The worker stops the
shared desktop source once every viewer lease on it is parked; the next `capture` starts
it again and returns the independent frame. `park` is a new peer command inside 919/370
(not yet on `main`).

Focused check: `cargo test -p chariox-kernel --lib protocol_shapes` (including
`the_legacy_user_side_frame_stream_is_not_a_command`).

### MP-08 / MP-10 / MP-11: document mode and pointer cursor — local 920 / peer 371

A mirror v2 reset of a page that is not in no-quirks mode carries `document_mode`
(`quirks` or `limited-quirks`, the HTML document mode the parser chose; absent
means no-quirks). Deltas never carry it. The viewer creates its frame document in
the same mode: an `iframe srcdoc` document is always no-quirks, so a frame for
another mode is an about:blank document written with a doctype that selects it.

`KernelBrowser` `{op: "pointer_cursor", tab_id, generation, x, y}` (CSS px inside
the Tab's page) answers `{generation, cursor}`: the CSS cursor keyword the page
shows there, read in the kernel's isolated world of the live document (open
shadow roots and same-origin frames included; `auto` resolves as Chrome does: an
I-beam over selectable text and editable fields, else `default`; a `url()` cursor
answers its fallback keyword). It is an observation: it neither starts the
browser nor moves the native pointer. A viewer showing the page as video (whole
page or the navigation preview) asks while the pointer moves, one read in flight.
Relay peer 371 only pairs the embedded local response union with local 920. The
managed-upgrade list is [629, 636, 920]. Focused checks: `cargo test -p
chariox-kernel --lib protocol_shapes` (`browser_pointer_cursor_and_document_mode_920_shape_is_pinned`).

### Session-less Vault unlock — local 923 / relay peer 374

`UnlockCredentialVault { passphrase }` answers `CredentialVaultUnlocked { status, action }`
with `action` one of `unlocked`, `already_unlocked` or `not_required` (a plain backend). It
needs no session or agent: it is about the kernel's Vault, like `GetCredentialVaultStatus` and
`LockCredentialVault`, and only the owner's own clients send it: a terminal caller with the
owner's user id. A session member, an agent and a Metaagent get `vault_unlock_owner_only`;
kernel-access grant holders and sudo agents are refused too, and no agent tool carries it. The passphrase
is a redacted, zeroed value: command records show `[redacted]`, and it is never logged. The
request unlocks an existing Vault only; a kernel with no Vault file is refused with
`vault_awaiting_passphrase` and nothing is created (`CreateCredentialVault` below takes the passphrase).
How long the Vault stays open is the owner's choice on every unlock (local 984, below).

Refusals carry a code and a plain sentence: `vault_passphrase_wrong`,
`vault_unlock_rate_limited` (the sentence names the wait in seconds), `vault_awaiting_passphrase`,
`vault_unlock_owner_only` and `vault_locked`. A session-less operation that needs the Vault
while it is locked answers `vault_locked`, so a client unlocks and repeats the same operation;
`ManageCredentialVault` on a locked Vault answers it too and raises no prompt. Wrong passphrases are
counted per owner in kernel memory (5 free, then 30 s doubling to 15 min, one check at a
time), shared by this request, the passkey check and the unlock prompt an agent's run raises.
Clients need kernel protocol >=923 (`credentialVaultUnlockMinimumProtocolVersion` in the
web). The managed-upgrade list is [629, 636, 923]. Focused checks:
`cargo test -p chariox-kernel --lib vault_unlock` and `node --test scripts/protocol-versions.test.mjs`.

### OSS boundary: retired Cloud controls removed — local 967 / relay peer 416

The 25 local requests that only forwarded to the connected service's account or acquisition API are gone, with
their responses: `PairCloudRelayClient`, `PairCloudRelayMachine`, `CreateCloudSessionInvite`,
`ShowCloudSessionInvite`, `AcceptCloudSessionInvite`, `RevokeCloudSessionInvite`,
`ListCloudSessionMembers`, `ListCloudCollaborators`, `ListManagedEnvironmentCatalog`,
`GetManagedEnvironment`, `GetManagedEnvironmentReimagePreflight`, `GetManagedEnvironmentReimageReceipt`,
`CreateManagedEnvironment`, `RequestManagedEnvironmentLifecycle`, `RequestManagedEnvironmentReimage`,
`RequestManagedEnvironmentReleaseUpdate`, `GetManagedEnvironmentReleaseUpdate`,
`PrepareManagedEnvironmentContextTransfer`, `PrepareManagedEnvironmentGitCredentialEnrollment`,
`KeepManagedEnvironmentRunning` and the five `*DisposableWorker*` requests. Since protocol 491 the kernel
refused them with `client_cloud_authority_required`; it now answers an unknown variant like any other. Cloud
account and acquisition actions belong to the connected service's own client API, and machine acquisition goes
through the generic `ControlPlane` request. Relay peer 416 pairs the embedded local union with local 967.
Clients carry no minimum: a kernel older than 967 still knows the names and refuses them. The
managed-upgrade list is [629, 636, 967]. Focused checks: `cargo test -p chariox-kernel --lib protocol_shapes`
and `node scripts/oss-boundary-guard.mjs`.

No serialized shape changes with the disposable-worker removal that followed: `chariox-managed-bootstrap
--disposable-worker`, its exchange and confirm calls, the `DisposableWorker` envelope and receipt variants of the
managed bootstrap, and the managed-activity reporter's `/v1/disposable-workers/activity` mode are gone. The
managed-activity HTTP contract (protocol 340) now has the single `/v1/managed-kernels/activity` endpoint. What
remains of the worker is the receipt reader that gates managed-context import and project setup on a
`RemoteLeaseWorker`; nothing in this repository writes that receipt.

Two Kernel-to-Cloud wire names became neutral together with the matching Cloud change (no local or relay shape
changes, so no protocol bump): the managed bootstrap envelope key `cloudApiUrl` is now `controlPlaneUrl`, and the
quiescence routes lost `auto-stop`: `/v1/managed-kernels/quiescence/poll`, `/ack` and `/release-ack`, whose signed
`action` values are `quiescence_poll`, `quiescence_ack` and `quiescence_release_ack`. A kernel and a Cloud API from
before this change do not talk to each other on those routes.


### A new machine's own Vault — local 973

`CreateCredentialVault { origin }` gives this kernel a Vault from the owner's own client, with no session or
agent (the same callers and refusals as `UnlockCredentialVault`). `origin` is
`{ kind: "passphrase", passphrase }` (typed for this kernel) or `{ kind: "seed", seed }`, a `VaultKeySeed` that
another kernel sealed for this one with `SealCredentialVaultKey { targetKernelId, targetPublicKey }`
(`CredentialVaultKeySealed { seed }`, refused with `vault_locked` while that Vault is locked). The seed holds the
unlocked Vault key sealed to the target's relay key (the transferred-Vault sealing, bound to both kernel ids and
to the KDF parameters and salt of the Vault file) and those parameters; the target writes its own, empty Vault
under that key. The same passphrase therefore opens both Vaults, each kernel keeps its own file, and neither the
passphrase nor the key is sent in the clear. Both answer `CredentialVaultUnlocked { status, action: "created" }`
with the Vault open for the owner's lease and the critical-approval verifier pinned like an unlock. An existing
Vault is never replaced (`vault_exists`); a kernel that keeps its secrets outside a Chariox Vault refuses with
`vault_not_chariox_encrypted`. A seed sealed for another kernel creates nothing. A managed-machine launch sends
the seal to the kernel the Project is on and the create to the new kernel before the Project is sent, so the
Environment's Secrets and secret-looking Files are written into the new Vault. Focused checks:
`cargo test -p chariox-kernel --lib vault_creation` and `credential_vault_creation_973_shapes_are_pinned`.
A kernel always gets a Vault, and its owner can give it one from any client, so no state is "missing":
`GetCredentialVaultStatus` answers `awaiting_passphrase: true` (absent otherwise, only for a Chariox Vault) while
the kernel has no Vault file. A locked existing Vault answers `locked: {cause, since_ms}` (cause `manual_lock`,
`ttl_expired`, `single_use_consumed` or `kernel_restarted`; `since_ms` is when it locked, for an expiry the moment the
unlock ran out, and for a cold restart the kernel startup moment unless a prior lock or expiry was persisted in the
Vault's `.lock-state.json` companion); the field is absent while unlocked and while `awaiting_passphrase` is true
(local 1040). The owner's authenticated client on any surface (local socket, relay/web, remote
TUI) then sends `CreateCredentialVault`; an agent, a Metaagent and a session member get
`vault_unlock_owner_only`, and wrong passphrases stay in the shared rate limit. A client offers "Use the same
passphrase as <kernel>" when the owner has another kernel whose Vault is open, in this order: (1) read the new
kernel's `kernelId` and relay public key from the kernel list; (2) send `SealCredentialVaultKey { targetKernelId,
targetPublicKey }` to the open kernel (`vault_locked` asks the owner to unlock that one first); (3) send
`CreateCredentialVault { origin: { kind: "seed", seed } }` to the new kernel with the answered seed. The seed
travels only inside the end-to-end-encrypted relay traffic, and both requests need the owner's id. A kernel
that has an explicit `CHARIOX_HOME` and no config keeps its default Vault at `$CHARIOX_HOME/vault/vault.json`; without
one it stays `~/.chariox/vault/vault.json`. An agent or an App install that needs the Vault while the kernel has none
gets the answer a locked Vault gets (`vault_locked`; the unlock card for an agent run), never an instruction to go to
the machine. This is local 1003: the status field is optional on the wire and `vault_missing`
became `vault_awaiting_passphrase`. Focused checks: `cargo test -p chariox-kernel --lib vault_creation` and
`vault_path`.

### Vault unlock duration — local 984 / relay peer 425

Every Vault unlock names how long the Vault stays open. `UnlockCredentialVault { passphrase, duration }`
takes a required `duration`: `{"kind":"once"}` (the next operation, then the Vault closes; for the
owner's own client that is the 60 second single-use unlock), `{"kind":"minutes","minutes":N}`
(capped by `credential_vault.max_ttl_minutes`) or `{"kind":"until_kernel_stops"}`
(`VaultUnlockLease::KernelShutdown`). `GetCredentialVaultStatus` answers
`CredentialVaultStatus { status, unlock }` with `unlock = { durations, default }`: the durations a
client offers and the one it preselects. `credential_vault.unlock_policy` no longer decides a lease
or forces a prompt; it only picks `default` (`always` once, `ttl` its default minutes, `kernel_init`
until the kernel stops).

`UnlockCredentialVault` also names the `surface` the owner typed the passphrase in: `vault_window`,
`settings`, `sidebar` or `terminal` (`card` is the card's own answer and is refused on this request with
`vault_unlock_card_surface`). Whatever surface unlocks the Vault, with any duration, every open unlock card
of every Room is answered by the kernel as `answered` with `choice_id: "unlocked"` and the surface as
`reply`, which closes it at once on every client; the agent's blocked operation continues. The card offers
only the passphrase, the duration and Unlock, and Cancel.

The Unlock card an agent's Vault use raises (`Unlock Chariox Vault`) carries the same list as
choices: each duration is a choice with `vault_unlock` set to that duration, next to `cancel`. The
person answers with one duration choice and the passphrase as `custom_reply`; a duration choice
without a passphrase is refused, and the passphrase is never part of the recorded answer. Clients need
kernel protocol >=984 (`credentialVaultUnlockMinimumProtocolVersion` in the web). The managed-upgrade
list is [629, 636, 984]. Focused checks: `cargo test -p chariox-kernel --lib vault_unlock`.

A wrong passphrase typed in the card does not fail the agent's Vault operation: the kernel counts it against the
owner's wrong-answer budget (unchanged) and raises the same card again, its message led by `That is not the Vault
passphrase. Try again.` (or `Too many wrong passphrases. Try again in N seconds.`). Cancel or the deadline still ends
the operation.

`chariox.request_popup` cards always carry a `cancel` choice next to the agent's own (an agent's own
choice with id `cancel` is kept as it is). Answering it resolves the question with `status:
"cancelled"` and `choice_id: "cancel"` in the tool result and in the wake payload, so the agent never
reads a cancel as a timeout. No serialized shape changes: the card is an ordinary choice list.

### Person cards — local 984 / relay peer 425

`chariox.request_popup` takes two more optional arguments, and a `RuntimeInteraction` one more optional
field (additive; old clients ignore it):

- `until: { wake_id }` (with `wait:false`): the card follows a wake source the same agent armed. When the
  source occurs or ends, the kernel answers the card as `answered`, `choice_id: "condition_met"`, `reply`
  = a kernel-written sentence; every client drops the card and the agent reads it as its answer.
  `RuntimeInteraction.closes_with_wake` carries the wake id (stored with the question, so a kernel
  restart keeps it). Unknown, foreign or ended wakes refuse the call.
- `action: { request }`: one kernel request (the `chariox_kernel_request` shape) the person authorizes
  with the passkey. The card is a kernel decision (`PasskeyPromptKind::CriticalApproval`) titled
  "Approve one action" whose message the kernel writes from the request; the agent's `title` and `message`
  are ignored. Approve runs the request once as the owner and the call returns `{status, choice_id,
  ran, response | error}`; Cancel returns `status: "cancelled", ran: false`. The `/sudo` refused list
  applies (`sudo_request_forbidden`).

Focused checks: `cargo test -p chariox-kernel --lib async_popup card_action person_card`.

### Live browser person cards — local 988 / relay peer 427

MP-08 / MP-09 / MP-10 / MP-11: `request_popup` accepts
`view: { browser_region: { tab_id, ref } }`, where `ref` is a `node_ref` from a browser
snapshot observed by this agent for this Tab. This requires the agent's existing browser
grant; a card never grants browser access. Unknown, foreign and stale references refuse
registration. `action` and `view` are mutually exclusive.

The kernel projects `RuntimeInteraction.view.browser_region` with `tab_id`, `ref`,
`generation`, `document_id`, `origin`, `rect: { x, y, width, height }`, `viewport_width`,
and `viewport_height`. Coordinates are integer CSS pixels in the existing Tab display.
The element's viewport box has a 16 CSS pixel margin, clipped to the viewport; offscreen
content can produce an empty rectangle. `origin` is the browser-owned site origin and
never includes URL userinfo, path, query or fragment. The card attaches another viewer
to the existing protected Tab display, without a second image or video capture path.

A renderer geometry wait follows root element scroll, resize and movement, returning
only when geometry changes or its one-second idle timeout expires. Child-frame boxes
use the shared frame ownership walk and frame-owner affine transforms; their geometry
refresh is bounded to 100 ms. Only changed metadata publishes a new card projection.
The existing wake scheduler reattaches card watchers after recovery. A removed element,
replaced document or retired browser reference (a navigation of the card's own Tab or a kernel restart excepted,
see below) resolves the ordinary question once with
`choice_id: "condition_met"` and a kernel-written reason. The same condition reaches the
durable inbox for `wait:false` and the blocked tool for `wait:true`.
Revoked browser access instead resolves `status: "unavailable"`, no choice id, and
a kernel-written reason. Continuous observation failures retry with the last-known crop
for up to 15 seconds, then resolve the same definitive unavailable outcome. A successful
observation resets that failure budget; an offscreen box remains a live, empty crop.
Each live card pins its one element binding independently of the bounded snapshot-reference
cache. Watchers renew that controller lease and release it when the card closes. An abandoned
lease expires after 15 seconds; the controller refuses new anchors at its 1,024-card limit
instead of evicting a live anchor. Losing only registry state resolves unavailable, rather
than claiming an element disappeared. Geometry updates replace the view in place, preserving
card order even when questions share a request timestamp.

Local 1011 / relay peer 448 add the optional `done_text` (1 to 200 characters) to the request's
`browser_region` and to the projected region. The card resolves `condition_met` when that text
shows in the watched element. The host follows a same-document replacement of the element by its
unique id, as it does for a verification card. If the element is lost before the text shows
(removed, replaced without that id), the card resolves `status: "unavailable"`, never `condition_met`;
a navigation of the card's own Tab or a kernel restart is not that loss (see the next paragraph).
`browser-done-text-1011.json` pins the shape.

Rows 546 and 548 (no shape change): a person card on a browser region survives a navigation of its own
Tab and any kernel restart, hot or cold, whenever its Tab is restored. The kernel binds the same card (same
id, same request, same audience) to the page that came back; a card with `done_text` goes on waiting for its
text on that page (it completes if the text is already there), and a verification card stays pending without
its proof, which belonged to one document and is re-armed only if the agent raises or updates the card. The
card ends, with a plain reason, only when its Tab cannot be restored: the Tab closes, or the page cannot be
shown again within the 15 second observation budget ("Browser restarted and the page could not be shown
again; take a fresh snapshot and ask again"). The agent is then told `status: "unavailable"` with no choice
id, never `condition_met`. App confirmations are not person steps on a page and keep their own rules.

Row 655 (no shape change): an element the person cannot see has no visible area, and the card is the empty crop
`rect: {x:0, y:0, width:0, height:0}`, never a box sized as if it were on screen. This covers an element that is not
rendered, is hidden (visibility), sits in a frame its owner hides, or is clipped to nothing by the viewport
(a challenge frame parked above the page until its checkbox is ticked). At registration the host gives such an element
the existing geometry window (one second) to appear. If it is still not visible, the card is registered in the empty
crop, and the `wait:false` result carries `page_note`: a plain sentence telling the agent that the element is not
visible yet, that the card shows the whole page so the person can take the step that reveals it, and that the agent
must not tell the person it is open. Clients show the whole page while the crop is empty (never an empty box), and
move to the element when it gains area and back to the page when it loses it. A move or resize of a visible element
still never moves the card under the pointer. The card carries one Cancel: an agent choice labelled Cancel under
another id is the card's own Cancel (`choice_id: "cancel"`, status `cancelled`).

Row 655/666 (11-26 evening, no shape change): the region takes in the visible frames of the anchor's widget (direct
child frames of the page's own origin-separated widget: from the page's frame tree and from the renderers whose parent is
the page). An anchor hidden inside a widget (a closed challenge's Verify) shows the widget's visible part (its checkbox),
and the agent still gets `page_note`. One card per Tab: a plain browser card raised on a Tab where the same agent's plain
card is open replaces it. The older card ends `unavailable` ("Replaced by the agent's newer card on the same page")
and the new card's result (wait:false or waiting) names it as `replaced`. Hand-off, App confirmation, verification, page-text
and `until` cards are never replaced.

Row 666 (no shape change): an open card whose Tab closed (a sign-in popup closing itself when the person is done)
ends at once with reason `Browser tab closed`: a plain card as `condition_met`, a card waiting for page text or a proof
as `unavailable`. A card on a page shows the sign-in popup or new tab that page opens while it is open (also one already
in front when the card opens), and the person's input there needs no Take over while the card is pending.

Row 655 frame lifetime (no shape change): a card raised on an observed child document root is
bound to its iframe owner in the original top document. Reloading or replacing that child
document preserves the card and its crop. A card on a child element follows the same owner
if the child document or element disappears. The owner must come from the agent's observed
snapshot; a foreign reference still refuses. Losing the owner or navigating the top document
uses the ordinary person-card page rebind described above. A host restart preserves the observed iframe
identity in its Tab registry: only a unique iframe with the same origin, id, name and title on the same
page origin supplies the crop again, including when it appears after the page loads. Renderer node IDs
are never reused across the restart, and releasing the card removes this saved identity.

Rows 574/655 (additive, no shape change): a plain browser card (no `done_text`, no `verification`) has no condition
that ends it, so the kernel adds a `Done` choice (`choice_id: "done"`, primary) unless the agent offered one (by that
id or a choice labelled Done). The agent hears `status: "answered"`, `choice_id: "done"`: the person's word, which
the agent checks on the page. A card with `done_text` or a verification closes by itself and has no Done. A plain
card also outlives its element: when the element goes away in the same document (a sign-in replacing its email step
with the password step), the kernel binds the same card to the Tab's page, as after a navigation, instead of
resolving `condition_met`; it ends by Done, Cancel, the agent or its Tab closing.

Focused regression checks: `cargo test -p chariox-kernel --lib async_popup_browser_region row655`
and `node --test apps/kernel/slice-linux-docker/docker/kernel-browser-card-region.test.mjs`.

### Agent reach — local 974

Retired: Room agents no longer get `chariox-reach` (`docs/KERNEL_ACCESS.md`, agent reach); no wire shape changed. The record below is history.

A Room agent of the kernel owner reaches other rooms and kernels through a second runtime MCP server,
`chariox-reach` at `/mcp/reach` (tools `kernels`, `sessions`, `request`, `events_subscribe`, `events_wait`,
`events_ack`, `guide`; see `docs/KERNEL_ACCESS.md`). The identity is the agent's own live provider run
(`reach:<run>`), authorised as the owner by the rule of its own room: what a Room agent without `/sudo` may do at
home (read and list, history, create a room, message and steer agents, room terminals and files, the six event
requests, answering a routine decision of another room, `ControlPlane` machine requests) is allowed elsewhere, what
needs `/sudo` at home needs it elsewhere (`reach_requires_sudo`), and the human-only set is refused everywhere.
The wire changes are small:

- User config gains `agents.ask_before_acquiring_machines` (`GetUserConfigSchema` lists it; `SetUserConfigValue`
  takes `"true"`/`"false"`; owner-only, so a gateway or sudo caller is refused). It is on unless the owner turns it
  off: each `ControlPlane` acquire, start or start-from-saved-state by an agent raises one decision ("Let
  `<room>/<agent> (Chariox agent)` acquire a machine?", choices `accept`/`cancel`) in the agent's room, shown on
  every client; declining answers `acquisition_declined`.
- `on_behalf_of.harness` names `<room>/<agent> (Chariox agent)` in the target's audit and paired-clients list.
- The kernel sends the same name to the connected service with an agent's `acquire` (`requested_by`; the kernel
  fills it from its own record of the caller, a request cannot carry it), so the service lists the machine under it.
- The event requests and `RespondToInteraction` are room-level for a reach caller; an event request with a `kernel`
  is refused (`events_local_only`). The "Agent needs your action" decision (`work-blocked-…`) is answerable by a
  holder or reach driver, and its outside event carries `question`.
- `CreateSession` is room-level for the owner's agents on every kernel. A guest's agent never reaches.

Relay peer 415 is unchanged. A client that shows the setting needs kernel protocol >=974; development stage kernels
are re-provisioned. The managed-upgrade list is [629, 636, 974]. Focused checks:
`cargo test -p chariox-kernel --lib mcp_server::tests::reach`, `node scripts/drills/agent-reach.mjs` (two kernels)
and `node scripts/drills/agent-reach-machines.mjs` (a hosted validation stack and one real machine).

### Apps v2 — local 966 / relay peer 415

One allocation carries the whole Apps v2 Stage 1 line. Local requests: `BeginAppInstall` and
`BeginAppUpdate` take a `source` (`local_file`, `register`, `dev_push`; omitted means `local_file`),
`BeginAppDevPush` and `GetAppDevPush` start and poll a kernel-side build from the workspace
(`AppDevPushBuilding`, `AppDevPushFailed`), and `InspectAppView` reads an open Room App Tab
(`AppViewInspected`). Room App views take the versioned App-agent request and unprojected Room opens
over the existing Room browser controller command. Relay peer 415 admits the App-agent request and the
unprojected projection, and pairs the embedded local union with local 966. Clients carry no separate
minimum for these requests: a kernel older than 966 refuses an unknown variant, and development
stage kernels are re-provisioned. The managed-upgrade list is [629, 636, 966]. Focused checks:
`cargo test -p chariox-kernel --lib protocol_shapes` and `pnpm protocol:conformance`.

### Notification subscriptions — local 994 / relay peer 433

Each exit of a workflow is its own notification source. `RegisterWorkflowNotificationSource` takes an
`exit_node_id` (a node id or `exit-N`) and no `output_fields`; source summaries carry
`exit_node_id`, `exit_ordinal`, `name` and `display_name` (`<name>`, or `<name>-<ordinal>` when more
than one exit of the workflow notifies). `AttachWorkflowNotification` is `{session_id, source_id,
publication_ref}`: `events`, `filters`, `ttl_days`, `queue_ref` and `delivery_mode` are refused as unknown
fields, as is `delivery_mode` on `ConfigureAppAutomation`. `ListWorkflowNotifications` answers a room member and
a member's agent with this room's sources only. `AppInstallationSummary.events` lists the active
release's outgoing events (`name`, `label`). The envelope is `{source_id, display_name, occurrence_id,
output, ancestry, deadline_ms}`; there is no status, subject or fields. An agent subscribes itself with
`CreateAgentTrigger` and source `{kind:"notification", source:{workflow:{source_id}}}`: `busy_policy` is
now optional on the request (local 1012: a notification trigger takes `queue`, the default, or `steer` on create
and update, and `NotificationSubscriptionRow.mode`, `NotificationSubscriptionChange::Mode` and
`ReplacedListener.busy_policy` carry it; the prompt of an agent notification carries only a one-line notice
with the title, the source and the inbox position, and the agent's inbox, kind `notification`, holds the
occurrence payload, for every source), and the trigger summary is
`{kind:"notification", source, subscription_id, display_name}` (local 1003 adds `source_available`). Prompts of this kind carry
origin `notification`. Peer 433 renames `SubscribeWorkflowNotifications.source_workflow_ref` to `source_id`,
carries the exit fields in `ListWorkflowNotificationSources` and admits an agent `target_ref`. The
`UpdateQueuedWorkflowPrompt.retry_delivery` field and the inject delivery path are gone. Clients carry no
separate minimum: a kernel older than 994 refuses the unknown shapes, and development stage kernels are
re-provisioned. See `docs/EVENT_TRIGGER_PROTOCOL.md`. Focused checks:
`cargo test -p chariox-kernel --lib notification` and `node --test scripts/protocol-versions.test.mjs`.

### Opaque reimage provider id: local 924 / relay peer 375

The managed-environment reimage preflight carries `desiredRelease.providerId`. It was a
one-value enum; it is now an opaque string that Cloud defines (an identifier: lowercase letters,
digits and `._:-`, at most 128 characters). The kernel checks the identifier when it reads the
preflight and does not know any provider. The wire value Cloud sends is unchanged, so no client
changes behaviour; clients stop refusing ids they do not know, and Cloud refuses unsupported
providers. Relay peer 375 only pairs the embedded local response union with local 924. The
managed-upgrade list is [629, 636, 911, 923, 924]; 923 is the main release a
managed kernel can run today, so it upgrades to 924 and rolls back from it. Focused checks:
`cargo test -p chariox-kernel --lib -- protocol_shapes reimage` and
`node --test scripts/protocol-versions.test.mjs`.

The data-volume bounds of the managed bootstrap (10 to 10000 GB) are gone from the kernel: Cloud
validates the size against the provider's limits before it writes the envelope, and the kernel only
requires a positive size that matches the attached device. The persisted Cloud relay profile keeps
the relay URL Cloud issued; the old rewrite of a pinned staging address is deleted.

### MP-08 / MP-09 / MP-10 / MP-11: admission — local 927 / relay peer 378

`SessionProcess` gains `state`, set on a command's own process (what it started waits with
it): `{kind: "running"}`, `{kind: "held", reason, position, need_bytes, free_bytes,
command_line}` (stopped before it grew, in line for room for its expected peak; `position`
counts from 1 among commands waiting for the same reason, one per owner in turn) or
`{kind: "paused", reason, command_line}` (stopped while growing into a tight pool or past
the disk floor of max(5 %, 10 GiB)). `reason` is `memory` or `disk`. A waiting command
starts by itself once its room is free and is never failed; clients derive the pane's
queued-job row from `state` and stop it with `StopSessionProcesses`.
`StartSessionProcessNow { session_id, process_id }` starts a waiting command whatever the
room and answers `SessionProcessStartedNow { process_id }`; a command that is not waiting
is refused. The embedded local union changes, so the relay peer moves to 378.

Local protocol 928 and relay peer 379: the `interaction` outside event tells an outside agent the
question it may show the person. A `pending` record carries `question` `{ title?, message,
choices[{ id, label, style? }], text_reply?{ id, label, placeholder?, min_length, max_length? },
expires_at_ms?, default_on_timeout? }` exactly when the grant holder may answer the decision; it
has no choice reply texts, passkey flags or secret inputs, and the message is bounded to 8 KiB,
the choices to 8 and the labels to 120 characters. Every other decision (critical level, a choice
that needs the passkey, a passkey prompt, a secret input, provider login, credential, user-domain,
hand-off or kernel-operation decision) carries the section 8 `pointer` and the summary `owner
approval`; the event and the grant refusal read the same rule (`PendingInteraction::requires_terminal`),
so an event never offers a question the kernel then refuses. A `resolved` record carries
`resolution` `{ via: terminal | external_agent | timeout | cancelled, choice_id? }`, never reply
text. An answer to a decision that is no longer pending fails with the stable code
`interaction_closed` (a passkey prompt a terminal answered keeps `PASSKEY_ALREADY_ANSWERED`), and
each applied answer writes an `interaction.answered` audit event `{ session_id, choice_id,
connection_class, at_ms }` without the reply text. The managed-upgrade list is [629, 636, 911, 923, 928].
Focused checks: `cargo test -p chariox-kernel --lib choice_events` and `node --test dist/agent-command-table.test.js`.

### Vault value requests from an outside agent — local 929

`RequestVaultSecret { credential_id, label, hosts, overwrite }` (grant holders on the local socket only; not forwarded
to other kernels) answers `VaultSecretRequested { interaction_id, link, expires_at, credential_id }` at once and
raises a Critical kernel-wide decision on the `kernel-access` scope: a `PasskeyPrompt` with `kind` `vault_secret`
(`approve_choice_id` `secret`, `refuse_choice_id` `cancel`) that every owner terminal shows. The owner answers it with
`RespondToInteraction { session_id: "kernel-access", interaction_id, choice_id: "secret", custom_reply: <value> }`
(or `cancel`); a grant holder is refused for every choice, like any passkey prompt. The kernel stores the value in
the Vault under `credential_id` (a new handle gets an `Authorization: Bearer ${secret}` header over HTTP, bound to `hosts`: at least one
`host` or `host:port`, lowercase, no scheme, path or `*`, no IP literal but loopback, else `secret_request_invalid`; the
prompt names the label and the hosts; an existing one needs `overwrite` and the same hosts) and the agent reads only `GetVaultSecretStatus { interaction_id }` →
`VaultSecretStatusReported { interaction_id, credential_id, status }` with `status` one of `pending`, `stored`,
`cancelled`, `timed_out`. The value is never in a response, an event, the command cache, history or a log.
`link` is `<page>/s/<kernel_id>/<interaction_id>`, `<page>` being `secret_link.page_url` (HTTPS, set by the owner only)
or the origin of the enrolled Cloud; with neither the request fails with `secret_link_unavailable`. Other refusals:
`vault_locked`, `secret_request_exists`, `secret_request_invalid`, `secret_request_denied`, `secret_request_unknown`.
Focused checks: `cargo test -p chariox-kernel --lib vault_secret`.

### A leased child held for its provider's background call

A child on a worker whose turn ends while its provider call still runs in the background is not
finished: the home keeps its task Working (the same hold a local child gets) and keeps draining
the worker's run with no prompt active. The worker reports the end of the provider's own
follow-up turn as a completion record whose `message_id` starts with `notification-complete:`
and that names no home prompt; the home then settles the task, and the parent hears one
`child_finished` with that turn's answer. The home ends the held task failed, with the reason,
when the worker reports the run ended, no longer knows the agent or lease, or stays offline
past the lost-worker grace. No serialized shape changes.

### Acknowledged leased projection drain — local 934 / relay peer 383

A worker keeps a drained leased projection until the home kernel acknowledges it, so a lost
reply or a home restart cannot lose output. `drain_leased_runtime_projection` carries the
required `acknowledged_projection_sequence`; `leased_runtime_projection_drained` carries the
optional `projection_sequence` of the event it retains. Both kernels must speak peer 383. The
managed-upgrade list is [629, 636, 911, 923, 934]. Focused checks:
`cargo test -p chariox-kernel --lib protocol_shapes` and `pnpm protocol:conformance`.

Landing 3 carries local 934 to 937 / relay peer 383 to 386 on top of the Landing 2 release at
local 933 / peer 382, so the managed-upgrade list is [629, 636, 911, 923, 933, 936, 937].

MP-08 / MP-09 / MP-10 / MP-11, local protocol **938**, relay peer **387** (EXT-21 / EXT-24):
`RequestKernelAccess.holder_pid` is optional. Absent, the kernel resolves the holder from the
Unix peer's host ancestry (SO_PEERCRED / LOCAL_PEERPID): the first installed provider harness
in the kernel's own PID namespace, climbed to the outermost of a run of that same executable
(Codex's per-command sandbox helper), else the depth-two fallback for an unsandboxed peer. A
present pid must still be the requester or one of its OS ancestors. `no_wait: true` makes the
kernel record the pending request, raise the popup and answer `KernelAccessStatus` at once; the
owner's decision binds to the holder only, and a refusal, timeout or invalidation is remembered
by holder identity. The Unix-only `GetKernelAccessStatus { holder_pid? }` answers
`KernelAccessStatus { state: granted | pending | ended | not_requested, holder_pid,
holder_executable, holder_harness?, grant?, reason? }` for that one identity; a pid outside the
caller's chain is refused. The CLI's client-side holder discovery and detached `--no-wait`
waiter are removed. The managed-upgrade list is [629, 636, 911, 923, 933, 936, 937, 938].

MP-08 / MP-09 / MP-10 / MP-11, local 941 / peer 390: `KernelBrowser`
`paste_secret` lets an authenticated person fill the focused editable field of
`tab_id` / `generation` with `credential_id`. The kernel discovers the focused
node from a fresh snapshot, validates the document and credential host/use, and
uses the same registered Vault fill as the agent tool. It never submits. The
Vault must be unlocked. Agents keep the observed-node MCP fill; this command
is admitted only through the human terminal adapter. Responses contain only
`inserted: true`. Browser display audience comes from the home kernel; model
observations stay protected even when the owner's display is unmasked.

### MP-08 / MP-09 / MP-10 / MP-11: leased agent file copy — local 1003 / relay peer 442

The agent tool `chariox.file.copy { source, destination, overwrite?, expect_sha256? }` moves one
file byte for byte between the calling agent's workspace and the workspace of a leased agent of
its session. Each side is `{ agent?, path }`; exactly one side names the leased agent (alias,
agent ref or id), and both paths are relative to their workspace. The result is
`{ bytes, sha256, source, destination }`: the content never reaches the model, a tool result,
history or a trace. A commit travels as a `git bundle`, a folder as a tar.

The home kernel drives the copy over the execution-lease link; the worker never starts one. The
lease admission (`lease_resource` → the leased agent's caller binding) admits three peer requests
and nothing else is needed, so a private relay works:

- `read_leased_agent_file { leased_agent_id, path, offset }` →
  `file_slice_read { size_bytes, sha256?, revision, content }`: one slice of at most
  4 MiB (the Environment import's slice). The slice at offset 0 carries the whole file's SHA-256;
  every slice carries the file's `revision` (device, inode, size, mtime, ctime), and the home
  refuses a slice of another revision.
- `write_leased_agent_file { leased_agent_id, path, offset, total_size, sha256, overwrite,
  content }` → `leased_agent_file_written { received, sha256? }`: the worker stages the slice with
  the Kernel Files engine (a private `O_NOFOLLOW` file `.chariox-copy-<id>` beside `path`, where
  `<id>` is derived from the destination's name; no copy may name a `.chariox*` path, so the staging
  file never collides with a workspace file) and publishes the file only when the last byte lands
  with `sha256`. A slice that does not continue the staged bytes is not written; `received` names
  where the worker stands, so a home that lost an answer resumes from there. An answer lost after
  publishing returns the finished digest, also for a single-slice or empty file: a write without
  `overwrite` whose destination already holds exactly `sha256` counts as done; any other existing
  destination is refused.
- `discard_leased_agent_file { leased_agent_id, path }` → `leased_agent_file_discarded`: removes
  only the staging file of a copy to `path`, never a workspace file. When the link stays down, the
  home retries it for 30 s more and the failure names the leftover; the next copy to that path
  replaces it.

Refusals are `file_refused { reason }` (peer 444 renamed the 442 answers `leased_agent_file_read` and `leased_agent_file_refused`, which the machine file requests share), final and phrased for the model. A receiving
workspace refuses absolute paths, `..`, any link on the way, a final link or folder, any write
under `.git` (any case, any depth) or `.chariox*`, a plan-mode receiver, an existing file without
`overwrite`, more than 256 MiB, and more than the volume's free space. Reads refuse the same path
escapes but may read `.git`. A source that changes during the copy, or an assembled file whose
digest differs, ends the copy with nothing published. A dropped link is retried per slice for up
to 180 s, then the copy fails and the home discards what was staged. Unit checks:
`cargo test -p chariox-kernel --lib agent_file_copy file_copy_tool leased_agent_file`.

## MP-08 / MP-09 / MP-10 / MP-11 shared client protocol discovery (950/399)

`RelayStatus.status.local_daemon_protocol_version` is the answering kernel's
`LOCAL_DAEMON_PROTOCOL_VERSION`. Local IPC, direct and encrypted relay callers
read the same status projection. Hosted and self-hosted Web links read it before
becoming ready, including reconnects, instead of depending on a Cloud heartbeat.
The pairing-only link still joins before making any other request. This field
advertises support; every request retains its kernel-owned authorization checks.
The managed upgrade policy keeps current and previous releases 636 and 629 plus target 950.

MP-08 / MP-09 / MP-10 / MP-11: the Apps v2/Landing 3 union uses the
coordinator-assigned local 966 / relay peer 415. App execution is contract-2 WASM
only. The native worker ships beside the kernel, enters containment before its
identity handshake, and exposes only the versioned App WIT world through the
kernel capability broker. The replaced engine's launch, runtime enrollment and
privileged storage-helper paths are removed. Reinstall unsupported stored Apps.

### Disk held by a process and the disk-full stop — local 985 / relay peer 424

`SessionProcess` (the `ProcessSample` it carries) gains `disk_written_bytes` (bytes the process
wrote to storage, `null` when the OS cannot say), `deleted_open_bytes` (the size of deleted files it
still holds open; they take space until it lets go, and only a process that wrote 64 MiB or more is
looked at) and `outlived` (it kept running after the command that started it ended). The relay peer
is unchanged.

A writer is never paused for a full disk, because a paused writer keeps its space. Below half the
disk floor the kernel ends the agent's command that wrote the most among those still writing there
(a person's own command is never chosen) and writes the reason to that command's error stream:
how much was free, the floor, its write rate, what it wrote and what it held in deleted files. The
`process` outside event carries the same reason as `ended`. A command that is held before it starts
still waits for room in the one queue shared with memory.

Below the floor the kernel trims idle scratch harder (items nothing wrote for a minute) and, when that
frees nothing, logs one line per volume at most once a minute. It sends no agent a prompt about disk
space and deletes nothing but its own scratch.

Every agent's processes get `TMPDIR`, `TMP` and `TEMP` set to `<home>/t/<room>/<agent>` (eight
characters of each id, private, created at launch). An entry in it that nothing wrote for
`CHARIOX_TEMP_IDLE_SECONDS` (one hour) is removed once a minute, unless a process has it open, works
in it or maps it; a Room that ends clears its folder at once. Focused checks:
`cargo test -p chariox-kernel --lib -- agent_temp disk_scan disk_pressure disk_use process_resources`
and `node scripts/drills/process-admission-live.mjs --scenario temp|trim|runaway`.

### MP-08 / MP-09 / MP-10 / MP-11: current disk occupancy — local 991 / peer 430

The Machines resource carries `disk_usage` beside CPU, memory and cumulative
I/O process samples. Each allocation has
`id`, nullable `path`, nullable `used_bytes`, `sampled_at_ms`, nullable `owner`
and nullable `process_id`. Directory entries describe the Room worktree and
each agent's worktree, scratch and configured provider state directories.
Process entries describe allocated regular files currently held open; an
unlinked file retains its allocation identity with a null path. Shared file
identities and roots covered by another directory count once in parent totals.

The kernel measures metadata on one blocking worker, at a thirty-second
cadence. Each directory walk has an entry and time budget, follows no links
below its root, and counts hard links once. Unreadable or incomplete totals
remain null. Requests and subscriptions copy the last sample without walking
the filesystem; inactive Room samples expire. The Machines table presents one
Disk used column and labels the existing cumulative counter Disk I/O.

### DOM mirror v2 frame compat mode (local protocol 981)

A mirror v2 `document` record carries `compat: "quirks"` when its source document lays out in quirks mode
(`document.compatMode === "BackCompat"`); standards documents carry nothing. The viewer builds every nested frame
document in standards mode unless the record says quirks, because a frame's initial viewer document is in quirks mode and
percentage heights and table cells (an image grid's rows) lay out differently there. The relay peer protocol does not
change, and clients carry no new minimum: an older kernel names no quirks frames, so the viewer shows them in standards
mode. A quirks-mode top-level page is still shown in the viewer's standards-mode sandbox. Focused checks: the
`protocol 981` controller test in `kernel-browser-mirror2.browser-test.mjs`, the compat renderer test in
`browser-mirror2-renderer.browser-test.mjs` and the real-Chromium drill `browser-mirror2-lab.mjs` with
`browser-mirror2-captcha-scenarios.mjs`.

MP-08 / MP-09 / MP-10 / MP-11: parallel agents in one kernel browser (local 986 / relay peer 415). Agents never
change the Tab Chrome shows: an agent's new Tab opens behind the shown one, selecting a Tab with `slice_browser_tab`
`activate` is a no-op for the view, and a page an agent's click opened is put behind the shown Tab again. Only a
person does: `KernelBrowser.command={op:"show_tab",tab_id,generation}` makes Chrome itself show that Tab and answers
with the browser state; the host refuses it for an agent. A person's typing, click or scroll in a Tab holds an agent's
input to that same Tab until the person has been idle for two seconds; moving the pointer over the page with no
button held does not. Each agent's native tab group is titled with
its status dot, and with a spinner while the agent acts in one of its Tabs.

Rendering follows use, so a kernel browser nobody watches costs next to nothing. An agent's Tab behind the shown one
renders at full speed while the agent acts in it and for 30 seconds after its last action; then it stops scheduling
frames until the agent's next action wakes it before acting. The shown Tab is frozen (hidden: no frames, no page tasks)
once no viewer stream watches it and the host has had no request for 30 seconds; the next request wakes it before it
runs. A parked state read and the kernel's park of an unwatched display are not requests in this sense.


### Owner cancellation of retained work — local 987

`CancelAgentWork { session_id, attachment_id, work_id, revision }` (local 1023;
`CancelAgentTask { task_id }` before) lets the room owner cancel one exact piece of
agent work at the displayed revision, including when the agent has no active
provider turn or other work is running. The kernel cancels only that work's
retained resources and returns `AgentWorkUpdated { session_id, work }` (local 1023;
`AgentTaskUpdated { task }` before), the work row named by `work_id`. Stale revisions
and foreign room or attachment ownership are refused. A completed task cannot
be cancelled.

`CancelAgentWake { session_id, attachment_id, wake_id }` independently ends one
event a waiting task holds and returns `AgentWorkUpdated` for its owning work:
a wake (a timer, a watched process, any driver source) or the follow of another
agent, named by the id `liveness.waiting_events[].cancel_wake_id` carries. It
preserves the task and uses the normal source cancellation receipt to inform the
agent; a watched process settles on its physical exit. The shared shell exposes
these controls as `stop work <work-id> <revision>` and `stop timer <wake-id>`;
bare `stop` keeps its active-turn or focused-task behavior.

An unconditional, targetless `CancelActivePrompt` still stops an active turn;
when no turn is active it resolves the focused agent's parked task. A request
with `expected_prompt_id` remains an exact active-prompt cancellation and never
falls through to parked work. Owner task cancellation records a durable inbox
notice, included in the agent's next ordinary task context until it is handled.
It does not create a provider turn that revives stopped work. Relay frame shapes
are unchanged.

### MP-08 / MP-09 / MP-10 / MP-11: peer Browser snapshot encoding

Local 996 / peer 435 changes only the private `RoomBrowserControllerResult::Snapshot.snapshot`
wire field. A present snapshot is `{decoded_bytes, zlib_base64}`; an absent
snapshot remains null. The decoded JSON is the same complete structured Browser
observation. The sender compresses after observation scrubbing and before peer
encryption. The receiver authenticates/decrypts normally, checks the encoded and
decoded byte limits, expands at most the declared size plus one byte, requires
the exact declared size and complete zlib stream, and then applies the existing
Browser snapshot validation. Decoded data is capped at 32 MiB; compressed data
is capped at that size plus 64 KiB for framing overhead. There is no legacy
plain-snapshot decoding path and no change to the 15-second peer response bound.



### Environments — local 982 / relay peer 423

A Project has one Environment: a saved record (schema 2) with a Setup script, Variables (`.env` text),
Secret names and Files outside Git. Values never enter the record. Each kernel keeps a Secret's value in
its own Vault under the Project scope, so presence differs per machine and is computed on every read.

- `GetProjectEnvironment { projectId, checkoutPath? }` answers `ProjectEnvironment { environment }`:
  the record, each Secret as `present`, `missing` or `locked` (Vault locked), each file as `present` with
  its size or `missing`, the kernel's label and the Setup state of that checkout (`notRun`, `ok`, `failed`,
  `cancelled`, `running`; a changed script makes any earlier run `notRun`).
- `SaveProjectEnvironment` carries the revision the client read. A stale revision answers
  `ProjectEnvironmentConflict` with the current record and writes nothing.
- `SetProjectEnvironmentSecret { projectId, name, source }` is owner-only like `OwnerVault`, is never cached or
  logged with its value and writes the value to this kernel's Vault. `source` is `{ "value": "<typed>" }` or
  `{ "vaultEntry": "<credential id>" }`: the kernel then copies the value of that Vault entry into the
  Project's Secret inside the kernel (no value crosses the wire), through the entry's ordinary use check and
  audit. The entry must have been made for the environment variable of the same name
  (`command_environment` use). The kernel keeps the link, invisible to clients: a later Replace of the entry
  re-fills the Secret (so does a raw write of the entry's Vault key with `SetCredentialSecret`), a removed entry
  leaves the copy as a normal Secret, and a typed value ends the link. Another machine that copied a linked
  Secret by Update follows it: the source's peer `ProjectEnvironmentRead` names its `linked` Secrets (names
  only), and each later Update from that source brings their current value. A value typed on
  the other machine ends its link there and is never replaced; a Secret the source no longer links stays as a
  normal Secret.
  Agents do the same with the Room tool `chariox.environment.use_vault_entry { name, credential_id }`.
- `RunProjectEnvironmentSetup { projectId, operationId, checkoutPath? }` runs the script in the checkout with
  Variables and the present Secrets in its environment. `GetEnvironmentOperation` returns the state and the
  last 64 KiB of output with Secret values replaced by their names; `CancelEnvironmentOperation` ends the
  process tree by its exact PID. A run cut off by a kernel restart reads as failed with that reason.
  Setup never starts by itself.
- Variables and the present Secrets are environment variables of every provider run, shell capability and
  Room terminal the kernel starts for the Project. Files outside Git are copied into new worktrees of the
  Project and travel with moves and slices through the ignore rules.
- `ImportProjectEnvironmentEntries { projectId, operationId, sourceKernelId, entries?, checkoutPath? }`
  (Import here and Update) asks another kernel of the same authenticated owner for the record (adopted when
  its revision is newer), then for each Secret value and File this kernel lacks, one peer request each
  (`ReadProjectEnvironment`, `PullProjectEnvironmentSecret`, `PullProjectEnvironmentFile`; refusals answer
  `ProjectEnvironmentRefused`). Without `entries` it brings every missing one. The operation reads like a
  Setup run with `kind: "import"`, `entries` (pending, importing, imported, failed with a reason such as
  "Source offline" or "Not on <machine>") and `sourceLabel`; Stop keeps what landed. Values travel only inside
  the peer channel's end-to-end encryption, are never logged and never appear in a view. A File is at most
  64 MiB (128 MiB per operation), travels in 4 MiB slices (`PullProjectEnvironmentFile` carries the offset;
  a message is encoded twice on the way and must stay under the relay's bound) into a private temporary file
  that appears under its name only when complete, and lands with mode 0600. Every response
  includes the SHA-256 of its complete source byte stream; Import requires identical sizes and digests
  across chunks and checks the assembled digest before publication. A source change fails that row
  without publishing partial contents. Secret imports use an atomic insert-if-absent in the target
  Vault, preserving a value entered while a fetch was pending.
- `DraftProjectEnvironment { projectId, operationId }` runs an idle agent of the Project on this kernel
  on its own provider with no tools: the kernel sends the Project's manifest files and the names of the
  files Git ignores (never their contents), and the answer becomes revision 1 of a Project that has no
  Environment. The operation reads with `kind: "draft"`.
- `CheckProjectEnvironment { projectId, operationId, withAgent }` (kind `check`) always compares what the
  Project's files declare with the saved record in the kernel, with no model (MCP servers and skills the files
  declare that the record lacks, variable names that `.env.example` or `.mcp.json` refer to, entries whose
  declaring file no longer declares them: evidence `file missing` or `not in <file>`). With `withAgent` an idle
  agent of the Project on this kernel adds its own proposals on its provider with no tools. The kernel stores up
  to 20 proposals (`ProjectEnvironmentView.proposals`: field setup, variables, secret, file, mcp or skill; add or
  remove one line, name or path; evidence path and one line). A proposal the record cannot take is dropped.
  `ResolveEnvironmentProposal { projectId, proposalId, accept }` accepts one as an ordinary Save of the next
  revision (answering `ProjectEnvironmentSaved` or `ProjectEnvironmentConflict`) or dismisses it for good; a
  dismissed proposal is not stored by a later check. Nothing changes until a proposal is accepted.
- MCP servers and skills are rows of the record (`mcps`, `skills`: `{ name, source }`). `source` is
  `{ "kind": "file", "path": ... }`, the declaring project file (`.mcp.json`, `.codex/config.toml`, `opencode.json`,
  `.claude|.agents|.opencode/skills/<name>/SKILL.md`), or `{ "kind": "registration" }`, a Chariox registration
  (`~/.chariox/mcps`, `~/.chariox/skills`). Git carries files, so a file row is `present` while that file still declares
  it in the checkout; a registration row is `present` while this kernel holds the registration, else `missing`.
  `SaveProjectEnvironment` carries both lists. Draft fills them from the files and from the MCPs and skills granted to
  agents of the Project (registered here), not from the agent; the environment variables an MCP reads its keys from
  (`env_vars`, `credential_env`, bearer token and header variables) are added to the Secrets.
  Import and Update bring a missing registration: entries of kind `mcp` or `skill`, one peer request each
  (`PullProjectEnvironmentRegistration { projectId, entryKind, name }`, answered by
  `ProjectEnvironmentRegistrationPulled`; `ReadProjectEnvironment` also lists the registrations the source holds as
  `mcps` and `skills`). The MCP is written with its keys as environment variable names (a credential handle exists on
  one kernel only); a skill travels as its package (at most about 3 MiB). A room created in the Project is granted
  the registrations the saved record lists that this kernel holds.
- `EnvironmentOperationView.updates` counts every change of an operation. `GetEnvironmentOperation { operationId,
  waitAfterUpdates? }` with `waitAfterUpdates` holds the answer (at most 20 s) until the operation has more updates
  than that or has ended, so a state change reaches the reader within a round trip and nothing is polled.
- Room tools `chariox.environment.read` (names and states), `chariox.environment.setup` (runs the saved Setup
  in the room's checkout; returns the operation id) and `chariox.environment.check` (the kernel's own comparison).
  None returns a value. `chariox.environment.save` with `revision: 0` on a Project with no Environment is the owner's
  first `SaveProjectEnvironment` (revision 1, owner check and validation unchanged); `check` and `propose` work after it.
- `RunRemoteProjectEnvironmentSetup { projectId, operationId, targetKernelId, checkoutPath? }` runs Setup on
  another kernel of the same authenticated owner (a leased worker included), in the checkout that kernel
  holds for the Project; `RemoteEnvironmentOperation { operationId, targetKernelId, stop? }` reads or stops
  it there. The run, its output and its Stop belong to the target (peer requests
  `RunProjectEnvironmentSetup`, `GetProjectEnvironmentOperation`, `CancelProjectEnvironmentOperation` answer
  `ProjectEnvironmentOperation`); the sender keeps nothing.
- Removed: Detect, PreviewEnvironmentDiff, SaveProjectEnvironmentRevision, Plan, Apply, Check, Retry,
  Export, PreviewEnvironmentImport, CommitEnvironmentImport, GetProjectEnvironmentManifest,
  AdjustProjectEnvironment and the four Start/Get/Cancel/Retry `ProjectEnvironmentSetup` requests, the
  `ProjectEnvironmentSetup` agent utility, the Project's stored setup definition, the Move setup step and the
  relay peer `*LeasedProjectEnvironment*` requests. Schema 1 Project environments are deleted at start.
  The development layer of managed contexts and moves no longer carries a Project environment.


### Working agents in the managed activity report — carried by local 973 / relay peer 422

The signed managed activity report carries `workingAgentCount` (0–255) in place of the binary
`runningAgentCount`. An agent counts as working when it runs a turn, has a prompt, decision or owned
process in flight, or is idle but something it registered can wake it: an enabled agent trigger, an
armed wake (timer, watched process, terminal), a live completion subscription, a waiting task or a
task blocked on an owner decision. Zero means the machine has nothing to wait for, so Cloud's
auto-stop counts down only at zero. Work no agent owns (a terminal command, a workflow run) counts as
one. Kernels older than 970 are re-provisioned. The managed-upgrade list is [629, 636, 970]. Focused
checks: `cargo test -p chariox-kernel --lib managed_working_agents` and
`node --test scripts/protocol-versions.test.mjs`.

### Acquisition offer descriptor — local 988 / relay peer 427

MP-08 / MP-09 / MP-10 / MP-11: `ControlPlane` capabilities include the current
`machine_allocation.offer`: `machine_type`, `vcpu`, `ram_gb`, `disk_gb`, `location`,
and `terms: { amount, currency, period }` (`hour` or `month`). Cloud supplies these
provider-neutral values from its placement provider's catalogue at offer time.
The capability revision covers the descriptor. Before asking an agent to confirm
Acquire, the kernel verifies that revision and writes every offer fact in the
existing Accept/Cancel interaction. Cancel acquires nothing; Accept remains
subject to the same Cloud admission and revision checks.

### Machine options — local 1011

`ControlPlane` capabilities may carry `machine_allocation.offers`: every machine the
connected service offers the owner, each `{class_id, region, vcpu, ram_gb, disk_gb,
rate_per_minute: {amount_micros, currency}, available, note?}`. The service decides the
list, the rate in the account's currency, the stock and the optional display `note`; the kernel
only passes them on and never adds, ranks or rates an option. `Acquire` takes an optional
`class_id` and `region`: absent, the service's default offer is acquired as before; present,
exactly that option is acquired, or the call fails with a plain reason (not offered, region needed,
not available right now) and nothing is acquired in its place. The capability revision covers the
list, so a change of stock or rate needs a fresh decision. Agents use the same list through
`chariox.machines.options` and `chariox.machines.acquire {class_id, region, purpose}`; the owner's approval
card names the chosen option, and its title names the requesting agent and the one-line purpose it gave
(a kernel-local tool argument: no wire shape changes). The shape is pinned by the `machine_options_1011_shapes_and_hash` protocol test.

Logins on a rented machine (local 1052, row 1868): an order copies only the logins it names. `acquire` takes
`logins: [{provider, account_profile}]` (CLI: `--logins PROVIDER/ACCOUNT,...`); without them no login is copied. The
owner's card says which logins are copied and marks a full Claude login, `Acquired` repeats the list, a login this
kernel does not have is refused with the names it has, and a retry with the same `request_id` cannot change the list.
The selection `{"kind":"all"}` is read only from the records of machines rented before; nothing is copied for it.

### Vault capture with env — relay peer 453 (local 1016, Landing 15)

- relay peer 453 (local 1016): `CaptureForHomeVault` `Prepare` carries `env_uses`, the existing Vault entries the worker's `chariox.vault.capture_command` runs with (`origin` and `env`). The home checks each against its origin before it asks for an unlock, so an unknown entry or a wrong origin is refused at once.

### No-ask offload and rental budget — local 1015 (relay peer 452); budget only since local 1036

An owner's per-kernel no-ask budget decides when an agent's machine acquisition (`chariox.machines.acquire`, and the
machine `chariox.jobs.run` offloads to) proceeds without an approval card instead of asking every time. Its one limit is
the daily budget: any machine size, and any number of machines, goes ahead while the day's cost (with the new machine's
first minute) stays within it.

| key | value | unset |
|---|---|---|
| `agents.offload_without_asking` | `true` (`Within budget`) / `false` (`Ask every time`) | `Ask every time`: every acquisition asks the owner |
| `agents.offload_daily_cap_micros` | millionths of the account's currency per UTC day | the account's own daily limit is the budget; with no account limit either, every acquisition asks |

There is no list of allowed classes and no "at the same time" count (the keys `agents.offload_classes` and
`agents.offload_max_machines` are gone): the account's own limits, held by the connected service, still bound how many
machines run and what they cost. Settings (web) > Machines & kernels shows the **Offload and rent without asking**
choice (`Ask every time` vs `Within budget`) with a **Spending cap** row when `Within budget` is chosen. Both the CLI
(`chariox config agents-offload`) and TUI (`/config agents-offload`) use the same `[budget|ask|on|off | cap <amount>|none]`
syntax. Only the owner changes `agents.*` keys: every `agents.*` key is human-only for Room agents, access grants and
`/sudo`. `MachineAcquisition` `limits` answers `no_ask` as `{enabled, spend_per_day_micros,
effective_spend_per_day_micros, clamped}`; `set_limits` with `scope: no_ask` takes `spend_per_day_micros` only, and an
agent's raise needs the owner's `/sudo raise no-ask limits to <amount> <currency> a day`. Account-level machine limits
(`machinesAtOnce` and `spendPerDayMicros`, enforced by Cloud across all machines in the account) use a separate dedicated
limits path: agents may read and lower those account limits, while raising them requires the owner's `/sudo`.

An acquire names its machine: `acquire` without `class_id` is refused (`invalid_request`) when the service lists options,
and nothing is picked for the caller; a retry of a `request_id` may leave `class_id` out and keeps the option its first try
named. `options` takes optional filters (`query`, `region`, `min_vcpu`, `min_ram_gb`, `max_rate_per_minute_micros`); each
one that is set narrows the list.

The kernel decides in one place (`machine_acquisition/without_asking.rs`). When the budget is active (`Within budget`), a request
whose machine's first minute fits what is left of today's budget goes ahead with no card. Each one is recorded in the
kernel's ledger (class, rate per minute, start, end) and the agent's Room gets a notice when it starts
(class, rate, how many run, today's cost) and when it ends (minutes and cost, by started minute at the
service's rate). Each record moves along one state table, every step a compare-and-set:

| state | holds a place and costs | next |
|---|---|---|
| pending | yes, from the send | running when the service accepts an attempt. It counts the attempts still waiting for an answer: a retry sent adds one; an attempt refused, or never sent because the kernel no longer allows it, removes one, and the record is removed when that was the last. Uncertain when an attempt's answer is lost, or the kernel restarts while attempts wait. Removed when a job's cleanup confirms no machine exists. |
| uncertain | yes | running when a retry is accepted; removed only when a job's cleanup confirms no machine exists. Retries are counted as from pending, but a refused one never removes it. Every lost answer names the request_id, given or generated, to retry with. |
| running | yes | deleting when the service says so; ended when deletion is confirmed |
| deleting | yes | ended when the service confirms deletion, or a list sent while it was running no longer has it |
| ended | no | — |

Each attempt registers in one step, in the same transaction as the check it depends on: it is counted
in its request's pending or uncertain record, replays a settled one, or, when the request has no
record, creates it pending while fewer than the maximum are live and today's cost is below the cap. So a
refusal frees the place only when no attempt at the request is still in flight, and concurrent first
attempts never pass the maximum or the cap together.

The place is taken before the request reaches the service, so concurrent requests never exceed the
maximum. The request runs to the service's answer even when the agent's call is cancelled. A retry of a
request already recorded (same agent and request_id) takes no new place and raises no card: the
service replays its answer, which settles the same record. Only a settled outcome removes an uncertain
record, because a refusal or failure of one attempt says nothing about a machine an earlier attempt may
have created. Outside the limits, or with no class named,
the owner's ordinary card is raised and says why ("Asked because …").

A card that closes without the owner's answer (nobody answered within its deadline, or the kernel
withdrew it) refuses with `acquisition_unanswered`, names what closed it and says nothing was allocated
or charged; only the owner's Deny refuses with `acquisition_denied`.

### Machine events — local 1016 (peer 453)

A `ControlPlane` machine row may carry `reason`, a closed code the connected service gives when it
stopped or failed the machine without the owner asking: `copy_failed` (the managed copy of the
owner's context failed), `hard_stop` (the service's own time-limit stop) or `rental_failed` (the
machine failed). A machine the owner stopped carries none. The service sends a code, never text.
While one of the owner's machines can still report an event, the kernel reads the list (every 30 s)
and raises each reason in the person Inbox as one High notice written by the kernel: the card id
holds the machine, the reason and the moment it entered that state, so a restart raises nothing
twice, and the card leaves when the machine leaves that state. Every client and agent reads it with
`GetPersonInbox`. The shape is pinned by the `machine_event_reason_1016_shapes_and_hash` protocol test.

Protocol 993 (peer 432) adds optional task `owner_action: "browser_access"` and a kernel decision `related_agent_id`. Browser approval stays attached to the blocked task revision and grants access only after an owner answer. Task owner decisions have no automatic expiry; ordinary interaction deadlines are unchanged. Clients place these decisions with the referenced agent and remove them when the authoritative task leaves Blocked.

Local 994 / peer 433 also identifies kernel notification sources with
`kind: workflow_exit | owner_action`. The Room's **Agent needs your action**
source uses the same notification subscriptions, reduced envelope, receipt
admission and queued agent delivery as an exit source. One blocked revision emits
one locator-only occurrence; the existing owner interaction retains approval
authority. This does not add a Cloud push/email/webhook service.

Room agents use `chariox.notification_sources {}` to discover this Room's sources,
`chariox.notification_subscribe {source,prompt?}` to subscribe themselves and
`chariox.notification_unsubscribe {trigger_id}` to remove their own notification
trigger. No target agent or busy policy is accepted. App automation summaries
carry `target_kind: workflow_endpoint | agent`. App-target receipts revalidate the
current catalog, signer, automation revision and agent target before queueing.

### Event connection records in an owner-managed copy — local 1000 / relay peer 439

`StartManagedContextTransfer.ownerManaged.contextSelection` takes an optional
`eventConnections`: `{kind:"none"}` (the default, and left out of the serialized shape) or
`{kind:"selected", connectionIds:[…]}` naming 1 to 16 connections of the starting user, sorted and
without duplicates. The managed-context plan binding in `arm_managed_context_import` carries the same
field under the same rule, so the plan digest covers it; the Cloud ticket still binds only
`kernelContext` and `developmentSetup`. A record is `{generatorId, connectionId, eventOwnerId,
status}`: it holds no provider credential, so unlike provider accounts and Git credentials it is
allowed in an owner-managed copy. The event owner id is a bearer capability for the connection and
travels only inside the encrypted package; receipts list connection ids and whether the import created
each record, never the owner id. Before the transfer asks Cloud for authority the source refuses a
selection that names a connection it does not hold (`event_connection_not_found`) or that is not
`ready` (`event_connection_not_ready`). The target keeps a record it already holds when it is the same
connection and refuses a different one under the same connection id (`event_connection_conflict`),
changing nothing; a later import failure removes only the records this import created. The event
services validate the connection the first time the target refreshes or attaches it. Clients check
local >= 1000 and relay peer >= 439 before sending `eventConnections`.

Local daemon protocol 1000 adds `ListDescendants { session_id, agent_id }`, answered by
`AgentTree { tree }` (`root`, `rev`, `totals {live, running, needs_user}` and `nodes` in creation order). A node
carries `state` (starting|running|waiting|idle|ended|error|unreachable), `outcome` (how its latest turn ended, null
while it runs or before it ran) and `needs_user` (the user holds a pending decision of that node;
`totals.needs_user` counts them; `totals.live` counts the nodes starting, running, waiting or unreachable, so an idle node, finished or not started, is not live); no holder, path or card. A node also carries `execution_mode` (build|plan) and `permission_level` (required|yolo), the values its approvals really use after the limit of its parent chain, and `effort` (omitted when it has none); all three are omitted for a collaborator who may not view parameters. `rev` moves only when the read differs. The follow event
`agent_tree { root, rev }` is published once per change of the tree below `root`.
A child appears in the tree and, when placed across Rooms, in its destination Room.

### A Vault provider login travels with a new managed machine — local 1000 / relay peer 439

MP-08 / MP-09 / MP-10 / MP-11: a profile whose login is a Vault credential (a Claude setup token) is part of the
managed-context provider-account component (`providerAccounts` selection; the plan, its digest and the manifest do
not change). Each such profile travels as `{schema_version, profile, sealed, generated_at_ms, token_issued_at_ms}`
(the last optional, relay peer 481: when the token was issued, so its one-year end stays right on the copy):
`sealed` is an `EncryptedRelayPayload` from the source kernel's relay key to the new machine's, bound to the context,
both kernel ids, the provider and the profile id. The package, its digest and the receipt hold ciphertext and ids only.
The new machine opens the seal, runs the provider's own check, writes the value into its own Vault (local 973) under the
deterministic handle, then registers the profile authenticated; a profile of that id already there is a typed refusal and
the accounts installed before it roll back. `ProviderAccountProfile.context_transfer` is `available` (omitted) or
`unavailable`, which marks a login whose Vault is not a Chariox Vault and a Claude account without a setup token.
`ProviderAccountProfile.preferred_login_method` (optional, local 1080) names the sign-in method a client offers first;
a rented machine sets `setup_token` on Claude accounts, the owner's own computer `terminal` on those that are signed in
or hold a setup token. The other Claude method follows it; absent, a client offers the subscription only. An account copy
(`InstallProviderAccountCopy`, peer 481) carries the optional `token_issued_at_ms` beside the credential.
`PreflightProviderAccountPortability` accepts a Vault login and, with a Vault login selected, finds the Vault unlocked:
the existing unlock card appears in the launching session, an agent's included, and a caller without a session gets the
typed `vault_locked` refusal. That unlock is held, once and for a bounded time, for the export of the same launch.
Preflight and `StartManagedContextTransfer` both take an optional `launchId` (the client's own key for one launch,
omitted when absent; no protocol number of its own): an export whose start names a `launchId` takes only that launch's
held unlock and, when it has to ask again, shows the unlock card in the session that ran that launch's preflight, so
two launches in flight never ask in each other's room whichever machine is ready first. Without a `launchId` the hold is
found by the launching session, else the latest launch. Focused check:
`each_export_asks_in_the_room_of_its_launch_in_either_ready_order`. Local 1013: preflight also carries the launch's
required `kernelContext` (`empty`, `source_kernel` or `source_kernel_without_credentials`). A copy of this kernel
(`source_kernel`) exports its Vault even with no login selected, so its preflight finds the Vault unlocked and holds
that unlock for the export exactly as for a Vault login, and the export of a `source_kernel` package takes the hold.
Clients preflight every copy. Focused checks: `a_copy_of_this_kernel_holds_the_unlock_for_its_vault_export_without_a_login`
and `the_export_opens_the_vault_for_a_vault_login_or_a_copy_of_this_kernel_until_prepared`. A package that carries Vault logins and reaches a machine whose Vault is not open
is refused whole, before anything is imported, with `target_vault_locked` (unless the package installs that Vault
itself); the retry after the owner unlocks completes. The `omittedProviderAccounts` receipt (relay peer
`omitted_provider_accounts`, import `providerAccounts.omitted`) is retired with local 1002 / relay peer 441. Focused
checks: `cargo test -p chariox-kernel --lib vault_login`, `vault_login_1000_shapes_are_pinned` and
`the_closed_receiving_vault_reason_classes_are_wire_stable`.

### Remote notification follows fenced by generation at the source — relay peer 439

MP-08 / MP-10 / MP-11: `SubscribeWorkflowNotifications` and `UnsubscribeWorkflowNotifications` carry a required
`generation: u64`, the version of the follow the destination wants the source to hold (it starts at 1 and the
destination raises it on every attach, detach and restore). The source keeps the highest generation it has seen per
owner and subscription id, written in the same transaction as the subscription row and kept after a detach, and applies
a request only when its generation is at least that one. `WorkflowNotificationSubscribed` and
`WorkflowNotificationUnsubscribed` mean applied (the same generation asked again is applied again); the new
`WorkflowNotificationSuperseded { generation }` means the request was stale and ignored, and names the newest
generation the source has seen. `ListWorkflowNotificationSources`, `DeliverWorkflowNotification` and
`WorkflowNotificationAccepted` are unchanged. Focused check: `cargo test -p chariox-kernel --lib workflow_notification`.

### An installed App's events as a notification source — local 1000

MP-08 / MP-10: `NotificationSourceKind` gains `app_event`, in `ListNotificationSources` answers, in a
followed source of `GetEventSubscription` and as the `source_kind` of a `notification` event. One
`app_event` source exists per active inbox route of an installed App: `workflow_id` is the route,
`exit_node_id` is the App's event name, `exit_ordinal` is 0, `session_id` is the installation, and
`name` / `display_name` add the route's scope when it has one (`pull_request_updated@owner/repo`,
"Pull request updated (owner/repo)"). It stays available while the installation and the route exist, not while a Room is live.
Following it uses the same outside grant, subscription, receipt and acknowledgement as the other
kinds; the notification text is the event text. Snapshot: `protocol_shapes/outside-events.json`.
Focused check: `cargo test -p chariox-kernel --lib -- app_event outside_events_snapshot`.

### A watcher as a notification source — local 1012

NC-14 / NC-15 / NC-21: `NotificationSourceKind` gains `watcher`. A watcher is a script this kernel runs
for the owner; it has one source (`source_id` `watcher_<id>`, `workflow_id` the watcher id,
`exit_node_id` `event`, `name` / `display_name` the watcher's name, `session_id` the Room it was made in),
enabled while the watcher exists. `Watcher(WatcherRequest)` with `create {session_id, manifest, script}`,
`update {watcher_id, manifest, script}` (back to draft), `dry_run`, `activate`, `pause {paused}`,
`check_now`, `rename {watcher_id, name}` (keeps its dry run), `remove {watcher_id}` and `list {}` answers `Watcher {watcher}`, `WatcherDryRun {result}`,
`WatcherRemoved {watcher_id}` or `Watchers {watchers, followers}`. `followers` are the owner's
subscriptions to these watchers that this kernel holds, on any kernel and in any Room. A summary's `dry_run` is the last dry run of the
current revision (null after a change); activation requires it. A run's events, cursor, reading and health commit in one write; occurrence ids are
`<run>.<commit>:<n>`. Health is `ok | failing | gap | noisy` (30 events in 10 minutes, then one a minute);
entering a non-ok state wakes the creating agent once with a `watcher_health` inbox event. Agent tools:
`chariox.watcher.create|dry_run|activate|status|remove`. Focused check:
`cargo test -p chariox-kernel --lib watcher`.

### The kernel's presence as a notification source — local 1040

Row 682: `NotificationSourceKind` gains `kernel_presence`, in `ListNotificationSources` answers, in a
followed source of `GetEventSubscription` and as the `source_kind` of a `notification` event. Each kernel
has one such source for its owner ("Kernel presence": `name`, `session_id` and `workflow_id` are
`kernel_presence`, `exit_node_id` is `event`, `exit_ordinal` is 0), registered at the owner's first
listing and available while the kernel runs. It is the kernel's own view: it is not in the list another
kernel is given, and a caller who is not this kernel's owner is neither offered it nor may follow it.
It is followed with the same `SubscribeEvents{sources}` / `chariox.notification_subscribe`, receipt and
acknowledgement as the other kinds; Cloud takes no part. An occurrence's `output.message` is JSON:
`{title, event, kernel_id, kernel_name?, at_ms, since_ms}`. `event` is `offline | online | restarted`
(about another kernel of the owner) or `relay_link_lost | relay_link_restored | degraded | recovered`
(about the kernel that reports it); `at_ms` is when this kernel saw the change, `since_ms` since when the
state holds as far as it can tell. The occurrence id is `<kernel_id>:<event>:<since_ms>`, so a state seen
again is delivered once. An outside event's `summary` is the `title`. Snapshot:
`protocol_shapes/outside-events.json`. Focused check:
`cargo test -p chariox-kernel --lib -- kernel_presence outside_events_snapshot`.

`relay_link_lost` and `relay_link_restored` follow the relay client's own connection state: one record
per loss and one when the link is back; a kernel that has not connected since it started is not told to
have lost its link. A kernel that stops or reloads closes its link without telling a loss. While its link is down a kernel tells no other kernel `offline`: once its live list
was given up (its link dropped, or it just started), the lists it reads, over a socket of its own while
the link is down and the first one over the link once it is back, tell returns and restarts only, since a
relay that restarted lists each kernel as it registers again. A kernel those lists lack is told `offline`
by the next list over the link, `since_ms` being the last list that held it. `degraded` is written exactly when the kernel's
wedge watchdog (one look every two seconds) finds a wedge and nothing would start the kernel again: a
wedge is the app lock held by one holder, or one operation of the stall registry open past its own
limit, for longer than the lifetime (`exp - iat`) of the relay token the kernel holds, so a kernel
without a relay token is never degraded. Nothing would start it again when it runs under no systemd
unit with `Restart=on-failure`/`always` and no supervisor declared itself; a supervised kernel instead
reloads or exits, and the others see it `restarted` or `offline`. `since_ms` of `degraded` is when the
hold began. `recovered` is written at the first look after the hold ended, or when the kernel started
again. A failing token renewal, a Cloud or a network failure is not a wedge and writes nothing here.
The watchdog only hands the change to the presence follower, a task on the kernel's async runtime that
writes it: if that runtime itself cannot run, `degraded` lands when it runs again, possibly together
with `recovered`. To the other kernels a degraded kernel is only `offline` once it leaves the relay's
list. The changes about other kernels come from
refreshes of the machine list, at that list's own cadence: the kernel keeps the list fresh exactly while
the source has a follower. What the source last told (each kernel listed and whether it was told
offline, its own link lost, itself degraded) is kept durably and written in the same transaction as the
records it leads to, so a change is never lost to a failed write or a stop between seeing and recording
it, and the first list after this kernel starts again is compared with what was told before: a kernel told
`offline` that is listed again is told `online`, a lost link that is back is told `relay_link_restored`, and
a kernel told `degraded` that started again is told `recovered`. A kernel no earlier list held joins
silently. What is told is kept for the account the kernel is enrolled with: enrolled with another one,
it starts again from nothing, so the first account's kernels are never told to the second. A source
nobody follows gets no record; a list that still comes (a client watching the machine list, or a
standing notice below) is compared all the same, so a follow that begins later starts from the present. What it tells and has not
ended also stands in the owner's Person Inbox as a notice of the kernel (card type
`notify_person_notice_origin_agent`, origin kernel, id `kernel-presence:<occurrence id>`): another kernel
`offline`, this kernel's relay link lost, this kernel `degraded`. It is raised when the change is recorded
while somebody follows the source. A raised notice is kept current until it clears, also after the last
follower left: while one stands, the kernel keeps its machine list fresh as it does for a follower. It goes
when its end is recorded (`online` or `restarted`, `relay_link_restored`, `recovered`) or past the notice
retention. With no follower and no standing notice the kernel keeps no machine list fresh for presence
and raises no notice. Their words are the card type's
registered copy (`kernel_offline_*`, `kernel_relay_link_lost_*`, `kernel_degraded_*`).

The relay's `RelayKernelPresence` (its kernel list, and through it `RemoteMachineKernelsListed` and the
Room list's `remote_kernels`) gains optional `kernel_started_at_ms`: the start of the kernel's process,
copied from its registration and absent when the kernel did not say. A kernel that is still listed under
another start is told as one `restarted` (`since_ms` is the new start), never as `offline` and `online`.
Focused check: `cargo test -p chariox-relay --lib a_listed_kernel_carries_the_start_of_its_process`.

### The person's cards as a notification source — local 1041, peer 464

Row 1223: `NotificationSourceKind` gains `person_cards`, in `ListNotificationSources` answers, in a followed
source of `GetEventSubscription`, as the `source_kind` of a `notification` event and in the source list a
peer reads (relay peer 464). Each kernel has one such source for its owner ("Cards that need you": `name` and
`workflow_id` are `person_cards`, `session_id` is the kernel id, `exit_node_id` is `event`), registered at the
owner's first listing or first card. Unlike the presence source it is followed from the owner's other kernels
too: an outside agent follows it with `SubscribeEvents{sources}` on the kernel that holds the cards (through
the gateway's `kernel`), the owner's agents and workflows with `chariox.notification_subscribe` over the peer
subscription path. A caller who is not this kernel's owner is neither offered it nor may follow it.

It fires for exactly the cards that need the person, the needs-you cards of the person's Inbox (a decision
another agent holds does not), once when a card opens and once when it ends. The occurrence's
`output.data` is `{state, card_id, kernel_id, session_id, agent_id?, card_type, title, deadline_ms?,
choice_id?}`: `state` is `opened | answered | withdrawn | expired` (an answer from a terminal, an outside
agent or a parent agent is `answered`; a timeout `expired`; a card withdrawn by its asker or replaced
`withdrawn`), `deadline_ms` comes with `opened` when the card has a timeout, `choice_id` with `answered`.
The event never carries the card's message, its input or a Vault value; a follower reads the card itself
where it may (`RespondToInteraction` answers it). `output.message` is one sentence ("<title> needs you").
The source declares one option, `state`, so a follower may take only `opened`. The occurrence id is
`card:<card_id>:<state>`, so a card's change seen twice (a restart, a second path) is delivered once, and a
card's end is told only after its opening was. An outside event names the card's Room as `session_id`, its
agent as `agent_id` and the card as `refs.interaction_id`. Focused check:
`cargo test -p chariox-kernel --lib person_cards`.

### A tool call's picture count in the outline preview — local 1000

MP-08 / MP-10: a `ProviderTool` blob's `preview` in `SessionHistoryOutline` leaves the call's `images`
out and, when the stored call returned pictures, adds `imageCount` (the number of `images`). A client
reads the call's blob contents to show them. The field is optional and absent for a call without
pictures; no client minimum changes (the Web feature minimum 629 gates request size, not this field).
Codex MCP tool results carry their image blocks in `images` like the other tool results. Snapshot:
`protocol_shapes/session-outline-tool-image-count-1000.json`. Focused check:
`cargo test -p chariox-kernel --lib -- session_outline_tool_images tool_blob_preview`.

### A remote agent's worker folder in its binding — local 1000

MP-08 / MP-11: an agent's `remote_execution` binding gains `worker_worktree_id`, the folder the worker
kernel runs the remote child in (the spawn's `--dir`). The home kernel sends it again with every renewal
of the binding (the off-lock refresh, the authorized refresh and a refresh to a given worker), so a
child whose worker restarted keeps its folder; a slice keeps its own path first. The field is optional
and absent when the spawn named no folder; a stored binding without it reads as before. Peers are
unchanged: the worker gets the folder through the existing `SpawnLeasedAgent.worktree_id`, so relay
peer 439 stays, and no client minimum changes. Snapshot:
`protocol_shapes/remote-agent-binding-worktree-1000.json`. Focused check:
`cargo test -p chariox-kernel --lib -- remote_agent_binding_worktree lease_dir_after_restart`.

### Peers, the sub-agent tree event and the sub-agent access refusal — local 1001 / relay peer 440

Landing 6 carries one pair. Local daemon protocol 1001 adds peers across rooms of one owner (`agent
spawn --room`, messages, steer, cancel and follow of an ordinary agent of another room, the `peer_event`
inbox kind), the room clients' `agent_tree_changed` event and the typed `kernel_access_sub_agent`
refusal. Relay peer 440 carries the same peers across kernels of one owner, below. Managed upgrades
admit 1000 and 1001.

### Sub-agents in another Room

On the same kernel, `agent spawn --room <room>` creates a child in another
Room of the same owner. The persisted parent edge contains
`{"agent_id", "room_id", "started_by"}` for this placement. `started_by` is
the parent's name when it started the child. Only the owner sees the source
Room or its parent label in the destination Room. The child continues to
receive instructions from its parent and reports `child_finished` to the
parent's Room. `agent cancel`, `agent deadline` and `agent delete` accept
`--room <room>` to reach the child.

Row 405 (PA12): the owner's agents reach any of the owner's agents in another
Room of the same kernel by name with `--room`, sub-agents included
(`agent message`, `agent steer`, `agent cancel`, `agent deadline`,
`agent resume`, `agent delete`), within the peer permission comparison. A
guest of a Room reaches only that Room and is told so; another owner's Rooms
stay unavailable.

The destination Room's folders must be within the parent's permitted folder
scope. Permission and mode use the current authority of each ancestor in its
own Room. The parent-side `ListDescendants` tree reports children in other
Rooms with `room_id`, optional `room_alias` and `started_by`. The destination
Room also lists the child. Peers placed through another kernel use the existing
peer protocol.

### Workflow entry gates, held launch placement and the sub-agent node's settings — local 1002

Landing 7 carries local daemon protocol 1002 (temporary number). It adds the owner's `WorkflowGate`
control (`put_module`, `state`, `reset_state`, `entry`, `cancel`, `entries`) with gated entry
acceptance and typed event data, `exec_place` and `placeable_on` on a held launch (above), and the
optional `execution_mode`, `permission_level` and `effort` of an `AgentTreeNode`. Placement travels
over the owner's local API and the existing kernel gateway. Relay peer 441 (temporary number) is the
pair's peer number for chunked kernel uploads. Managed upgrades admit 1000 and 1001. Snapshots: `protocol_shapes/workflow-gate-1002.json`,
`fixtures/room-exec-protocol.json`, `fixtures/agent-tree-finished.json`. Focused check:
`cargo test -p chariox-kernel --lib -- workflow_gate exec_place placeable_on agent_tree protocol_shapes`.

Landing 9 sub-agent panes (part of local 1005 and relay peer 444, below) add the optional `account_profile`, `workspace_id`,
`worktree_id` and `worker_kernel_id` of an `AgentTreeNode` (omitted when the node has none, and for a
viewer who may not see parameters), so a client shows a sub-agent's machine, workspace, worktree, provider,
account, model, variant, mode and permissions without reading each agent. Local 1023 (row 816) adds the optional
`active_prompt_id` of an `AgentTreeNode`, the prompt the node runs now (omitted while it has none): a client's Stop of a
turn the person saw sends it as `CancelActivePrompt.expected_prompt_id`, so a turn that ended before the Stop reached the
kernel never cancels a successor or the sub-agent's parked work. An agent's wait is a row of its
own transcript: when a wait commits at the end of a turn the kernel writes a `provider_tool` row
`{"tool":"chariox.wait","id":"wait:<work>:<started_at_ms>","work_id","status":"running","input":{"reason","deadline_ms"},
"started_at_ms","finished_at_ms":null}` under the merge key `wait:<task>:<started_at_ms>`; when the agent wakes (or the
owner stops the task) the kernel rewrites that same row in place (same history sequence) as `"status":"completed"` with
`finished_at_ms` and `woken_by {kind, source_id}` (`kind` is the inbox event kind that woke it, or `cancelled`). Only a wake that
ends the wait closes the row: a message, or an event that steers another turn, leaves it running, and a wake the provider
refuses rewrites it back to running. Focused
check: `cargo test -p chariox-kernel --lib -- a_yield_writes_one_wait_row stopping_a_waiting_task a_node_reports protocol_shapes`.

Landing 8 carries local daemon protocol 1003 and relay peer 442. Local 1003: `HideAgent` /
`AgentHidden` and the agents' `hidden` flag replace the agent archive (`ArchiveAgent`,
`ListArchivedAgents` and `AgentArchived` are gone); machines carry no aliases and
`RenameRemoteMachine` is gone; a notification trigger's summary carries `source_available`; an agent's
activity carries `liveness` and the health report `silent_agents`; an App install that waits for its
owner is an `app_install` passkey prompt; App summaries carry `display_name` and `icon`; the Vault
reports `awaiting_passphrase`; a kernel may advertise `framed_plaintext_v1`. Relay peer 442: `CXR3`
request frames, `SetLeasedAgentDeadline`, `DeleteRoomPeer` and the leased agent file requests of
`chariox.file.copy`. Managed upgrades admit 1001 and 1002. The client drill reads
`fixtures/landing8-protocol.json` in the kernel (`protocol_shapes/landing8.rs`) and in the kernel
client (`landing8-protocol.test.ts`). Focused checks:
`cargo test -p chariox-kernel --lib -- landing8 protocol_shapes client_protocol_conformance` and
`node --test packages/kernel-client/dist/landing8-protocol.test.js`.

Landing 10 peek (local daemon protocol 1006, relay peer 445): `PeekAgentTranscript {session_id, agent_id, limit?, before?}`
answers `AgentTranscriptPeek {peek: {agent_id, entries, before?}}`: an agent's latest transcript rows (at most
50, 10 by default), oldest first, each `{entry_id, kind, title, status, at_ms, duration_ms?, chars}` with `kind`
one of `prompt`, `assistant`, `thinking`, `tool_call`, `wait`, `error`, `notice` and `status` one of `running`,
`completed`, `failed`, `cancelled`, `timed_out`; a running row's `duration_ms` is how long it has been running.
`before` pages back. `ReadAgentTranscriptEntry {session_id, agent_id, entry_id, offset, limit?}` answers
`AgentTranscriptEntryPage {page: {entry_id, kind, title, offset, text, total_chars, next_offset?}}` with at most
`limit` characters (4000 by default, at most 16000); a tool call reads as `input: <json>` and then its output.
Both read the outline the pane reads, under the history trace rule, and mask Vault values. Agents use
`chariox.peek_agent` and `chariox.read_agent_entry`. A wait (`chariox.events.yield`, a retained question) without
a deadline now gets `deadline_ms = now + 30 min`; the wait row it ends with names `woken_by.kind`
`deadline_reached`. Focused check: `cargo test -p chariox-kernel --lib -- session_outline::peek
a_wait_without_a_deadline protocol_shapes`.

Landing 9 carries local daemon protocol 1005 and relay peer 444. Local 1005: the sub-agent tree node fields and
the wait row of the sub-agent panes (above), Files on the owner's
machines (listings with `revision` and `mode`, `ListKernelDirectory.offset`, the file transfer jobs),
Room setup (`CreateSession.setup`, `RuntimeSession.room_setup`, `RetryRoomSetup`, `DismissRoomSetup`),
`SuggestSessionAlias` and `git_available` on the launch target, and an agent's `wait.deadline_ms` that
is `null` for a yield without a deadline (`protocol_shapes/agent_lifecycle.rs`). Relay peer 444 renames
the leased agent file answers. Managed upgrades admit 1002 and 1003.

Landing 10 carries local daemon protocol 1006 and relay peer 445, one number pair for all of its wire
changes: generic runtime identity observation and enrollment evidence (machine acquisition through the
kernel requires 1006), the kernel resource feed, owner wait cancel with the `waiting` state and
`system_prompt` turns, `asker_name` on person cards, transcript peek and the default 30-minute wait
deadline, the idle Stop result `NothingToStop`, CXT1 raw terminal bytes and Room view interests, agent
trigger options, owner room card commands across Rooms, the required nullable deadline edit, task
snapshots without idle-wake counters, machine resource protection settings and durable remote jobs. Each
is described in its own section. The managed-upgrade policy lives in Cloud.

The kernel resource feed is part of local daemon protocol 1006 (the relay forwards the subscription
scope unread). It adds the
`kernel_resources` subscription scope, `WatchKernelResources` / `KernelResourcesWatched` and the
`kernel_resource_changed` event (§4.1.1). Web clients require 1006. Focused check:
`cargo test -p chariox-kernel --lib -- kernel_resource`.

Person cards carry local daemon protocol 1006 and relay peer 445.
An active interaction carries `asker_name`, the asking agent's alias (else its ref), projected with
the session and never stored, so a client names who asks in the card's first paint. A sub-agent's
card is shown in its top parent's panel (`shown_in_agent_id`) whoever holds it (above). Focused check: `cargo test -p chariox-kernel --lib --
a_sub_agent_card_carries a_projected_card_names_its_asker the_user_answers_a_decision protocol_shapes`.

### Idle viewer traffic, ended subscriptions and Browser reply bytes (local 1011)

A viewer's relay subscriptions on one lane (the session lane, or the kernel-wide inventory and resource lane) share one
`heartbeat` per interval: the kernel sends the next one only when no other subscription of the same client key and lane sent
one in the last half interval. A client treats any event of its lane as proof the lane is alive and watches the lane, not each
subscription. Relay subscribers and their `heartbeat_interval_ms` are unchanged.

A subscription that dies alone is no longer noticed by a missing heartbeat, so when the kernel's task for a relay
subscription (a session, the waiting-room inventory or `kernel_resources`) ends while the connection stays up, the kernel
sends that subscription one `subscription_ended` event (`session_id` as `heartbeat` names it). It is never replayed on a
resume. A client resumes the lane the subscription travels on from its cursors; an unsubscribe ends no task this way, and
the event follows `session_unavailable` when that is why the task ended.

A `KernelBrowser` reply whose `result` holds a mirror packet (`packet_base64`, `resources[].data_base64`) or a screenshot's
picture (`data_base64`) travels as `CXT1` like a Room terminal reply: the header keeps the JSON with each such base64 string
replaced by `[offset, length]` into the raw bytes that follow, in the order body, resources, picture. A client restores the
base64 text before it reads the reply, except that a web viewer hands the deflated body to its mirror as bytes. A resource
slice that is not canonical base64 on its own stays text in the header. This removes the 33 % base64 expansion of every mirror
packet (a GitHub first paint's reset: 123 KB to about 93 KB) and of the page picture the viewer's view cache takes.

### APP-CONFIRM-01: the card for an App action — local 1063 / relay peer 477

An agent's call of an App action whose group stands on Ask runs only after the person answers one card. The card is an
agent interaction (`app-confirm-*`, kind `choice`, 300 s, default `cancel`) with the choices `confirm` (this call),
`always` (this call, and an exception for this agent and group) and `cancel`. A client reads:

- `app_confirmation`: `{installation_id, app_id, app_name, publisher_id, publisher_name, action_name, group_name, input}`
  and, when the release states any, `labels`, written by the kernel from the verified release and the call. A client
  puts the labels into its own fixed words (`docs/runtime-card-types.json`, `fact_*`). `input` is the exact input the
  kernel runs, formatted once by the kernel: sorted-key pretty JSON, secret-shaped values and secret-named fields masked
  as `[redacted:<kind>]`, and cut at 4096 bytes with a final `… N more bytes` line. A client never rebuilds it.
- `app_confirmation.preview`: the rows the App's backend answered for this input (`[{label, value}]`, at most 12, plain
  text). Without them a client shows `input`.

Only the person answers: no agent holder or owner agent, session approval or earlier answer to another question stands in
for it. A live `/sudo` task raises no card. Focused check: `cargo test -p chariox-kernel --lib -- view_agent
protocol_shapes::app_confirmation protocol_shapes::app_agent_rules`. Contracts: `docs/APPS_V2_CONTRACTS.md`.

### MP-08 / MP-09 / MP-10 / MP-11: Files on the owner's machines — local 1005 / relay peer 444

The Kernel files requests above are the owner's Files service on a machine. Local 1005 adds a
`revision` (device, inode, size, mtime, ctime) and the Unix `mode` to each entry and stat, and a
page `offset` to `ListKernelDirectory`. **The kernel's own state is never listed, read or written**:
its home (`CHARIOX_HOME`, `~/.chariox`), config, state and log folders and the Vault file (as
configured) answer `file_state_protected`; a listing omits them, links are resolved first, and
`..` cannot reach them. The same refusal holds for the peer requests and for the agent tools.

A file or folder is copied or moved between two machines of the owner by a kernel-owned transfer
job. The kernel that is to hold the copy (the destination) pulls from the source, over the relay;
the client or agent that asked carries no bytes and may go away:

- Local requests (owner only, like the file requests): `StartFileTransfer { source: { kernel?,
  path }, destination_folder, name?, conflict, move }` → `FileTransfer { job }`;
  `GetFileTransfer { job_id }` → `FileTransfer { job }`; `ListFileTransfers` → `FileTransfers
  { jobs }` (newest first; 64 finished jobs are kept); `CancelFileTransfer { job_id }`. `kernel`
  names a kernel of the same owner (id, name or machine name); absent means this machine.
  `conflict` is `fail` (default; the error names the choices), `replace`, `keep_both`
  (`name (2).ext`, `name (3).ext`, ...) or `skip` (done, nothing copied, `skipped` counts it).
  `move` deletes the source only after the destination holds the verified copy. A job reads
  `state` (`scanning`, `copying`, `finishing`, `done`, `failed`, `canceled`), `destination`,
  `bytes_done` / `bytes_total`, `files_done` / `files_total`, `skipped`, `current`, `sha256` (a
  single file), `error` and times. It survives the client and a kernel restart: each job is recorded in
  `<state>/file-transfers/`, and one the kernel stopped under continues from its staged bytes
  once the machine it reads from can be reached (15 minutes; then it ends as failed and says so).
  A move interrupted while the source was being deleted ends as failed with the copy kept, since
  repeating the deletes blindly could remove what was not copied.
- Peer requests between kernels of the same Cloud owner (the same admission as the peer agent
  requests: a key-bound identity of the same realm and user): `stat_machine_path { path }` →
  `machine_path_stat { stat }`; `list_machine_directory { path, offset }` → `machine_directory
  { entries, truncated }`; `read_machine_file { path, offset }` → `file_slice_read` (4 MiB slices; the
  slice at offset 0 carries the file's SHA-256); `delete_machine_path { path, expect_revision? }` →
  `machine_path_deleted` (a file only while its revision is still `expect_revision`; a folder only
  when empty); `start_file_transfer { request }`, `get_file_transfer { job_id }`,
  `cancel_file_transfer { job_id }` → `file_transfer { job }`. A refusal is `file_refused { reason }`.
- A file is read in 4 MiB slices, each bound to the source's revision, staged beside the destination
  in a hidden `.chariox-copy-*` file and published when the assembled file has the source's digest;
  its permissions are those of the source. A folder is copied file by file (four at once) into a
  hidden staging folder (private, named by source machine, path and destination) and renamed into
  place when whole, with the source's folder modes: a failed or canceled folder transfer publishes
  nothing and leaves no staging; a retry keeps only what the source still has; `replace` swaps an
  existing folder whole and is refused for a folder that holds the kernel's state; two transfers
  never write to one destination at the same time (`keep_both` takes the next free name). Links and
  special files are skipped and counted. A dropped link is waited out for 15 minutes; a copy that
  gave up for a link keeps its staged bytes, and the same transfer started again continues from them.
  There is no size cap.
- Agent tools (the owner's reach, like the peer agent tools): `chariox.files.list`,
  `chariox.files.read` (a page of at most 64 KiB), `chariox.files.copy { source: { machine?, path },
  destination: { machine?, folder, name? }, conflict?, move?, wait_seconds? }` and
  `chariox.files.transfer { job_id, machine?, cancel?, wait_seconds? }`. A copy result is the job
  without its start time; no file content ever reaches the model. `chariox.files.trash` and
  `chariox.files.restore` are described under "Move to Trash and Undo".

Peer 444 also renames the 442 answers `leased_agent_file_read` and `leased_agent_file_refused` to
`file_slice_read` and `file_refused`, since both file services use them. Managed upgrades admit
1002 and 1003. Focused checks: `cargo test -p chariox-kernel --lib -- machine_files kernel_files
agent_file_copy file_copy_tool machine_file_requests protocol_shapes::machine_files`.

### Files: Move to Trash and Undo — local 1012 / relay peer 449

`TrashKernelFiles { paths }` moves files and folders (absolute or `~/` paths, one or many) to the machine's own trash and
never deletes for good. The answer is `KernelFilesTrashed { trashed: [{ path, trash_path }], failed: [{ path, message }] }`:
`path` is where the item was, `trash_path` where it is now. Items the kernel could not move are in `failed` with a reason
the person can act on; when none could be moved the request itself fails (`file_not_found`, `file_state_protected`,
`file_path_invalid`, `file_trash_failed`). A path with a `..` part is refused (`file_path_invalid`): name the full
path. A folder and something inside it, named together, moves once; the inner item is reported in `trashed` only when it is
found in the moved folder (through real folders, not links), with its `trash_path` inside the folder's. One that is not there
is a `failed` entry ("does not exist"). The kernel's own state and Vault, a folder that holds them, the home folder and
anything already in the trash are refused.

`RestoreKernelTrash { items: [{ path, trash_path }] }` puts items back and answers `KernelTrashRestored { restored:
[path], failed }`. It creates missing parent folders and never overwrites: an item whose `path` is taken stays in the trash
and fails with `file_restore_conflict` ("... is taken, so the item stays in the Trash"); an item that is not in a trash
folder, is gone from it, or whose record names another path fails with `file_not_in_trash`. An item reported inside a moved
folder restores on its own: its place is the folder's recorded place plus the path inside it (Linux; macOS renames it from
its trash path). The kernel reads where an item is from its position, never from folder names below the trash folder:
the trash folder (the home trash, or `.Trash-$uid` / `.Trash/$uid` at the top of a filesystem; on macOS `~/.Trash` or
`.Trashes/$uid` at the mount point of the item's volume, wherever it is mounted), then `files/`, the entry with the record, and the path inside it, whose folders may
have any names (`files`, `info`, `.Trash-$uid`). A `trash_path` that is not absolute or has a `..` part, and the trash folder
itself, fail with `file_not_in_trash`; a folder of the user's own named `.Trash` or `.Trash-$uid` below the top of a
filesystem is not a trash.

Linux follows the freedesktop.org Trash specification: `$XDG_DATA_HOME/Trash` (`~/.local/share/Trash`) with `files/` and
`info/<name>.trashinfo` (`Path=` percent-encoded, `DeletionDate=`); a name that is taken gets `.1`, `.2`, ...; a name too
long for its record is cut in `files/` between characters (so `trash_path` names it exactly; a name that is not UTF-8
is cut by bytes) and keeps its full name in `Path=`. An item on
another filesystem than the home trash goes to that filesystem's `$topdir/.Trash/$uid` when the administrator made it
(sticky, not a link), else `$topdir/.Trash-$uid`, with `Path=` relative to `$topdir`; where neither can be made the move
fails with `file_trash_failed` and nothing moves. macOS moves the item with `NSFileManager trashItemAtURL` (run through
`osascript -l JavaScript`) and restores by renaming it back (`renamex_np` with `RENAME_EXCL`); Linux restores with
`renameat2(RENAME_NOREPLACE)`.

Agent tools, same rules: `chariox.files.trash { machine?, paths }` and `chariox.files.restore { machine?, items }`. Between
kernels of one owner (relay peer 449) they travel as `TrashMachineFiles { paths }` / `RestoreMachineTrash { items }` with the
answers `MachineFilesTrashed` and `MachineTrashRestored`. Shape pinned by `protocol_shapes/kernel_trash.rs`; behaviour by
`runtime::kernel_trash::tests`, `an_agent_moves_files_to_the_trash_here_and_on_another_machine_and_undoes_it_without_overwriting`.

### Files: what a link points to — local 1011 / relay peer 448

A listing entry for a link keeps `kind: "symlink"` (the transfer skips links by that kind) and adds `target_kind`
(`file`, `directory` or `other`), what the name resolves to; a link to nothing has none, and any other entry omits
it. A Files window opens a link as its `target_kind`. The same field travels in a remote folder listing between
kernels of one owner (relay peer 448). The shape is pinned by `link_entry` in
`protocol_shapes/machine_files.rs`; the behaviour by `a_link_lists_as_a_link_that_says_what_it_points_to` and
`a_folder_arrives_as_the_same_tree_published_all_at_once` (a link to a folder is still not copied).

### Source availability of a notification trigger — local 1003

The summary of an agent's notification
trigger is `{kind:"notification", source, subscription_id, display_name, source_available}`.
`source_available` is false while the source's kernel is not reachable or the source is gone; the kernel
recomputes it from the notification inventory each time the inventory refreshes, and a trigger that is off
keeps it too. Clients show an enabled trigger with `source_available: false` as "offline", the word the
workflow source picker and entry point list already use. The relay peer number is unchanged. Managed
upgrades admit 1001 and 1002. Snapshot: `agent_notification_trigger_shape_carries_source_availability`.
Focused check: `cargo test -p chariox-kernel --lib -- notification protocol_shapes`.

### Peers across kernels of one owner — relay peer 440

MP-08 / MP-10 / MP-11: an agent messages, steers, cancels, follows or spawns an ordinary agent in a
room of another kernel of the same owner (design: `docs/design/sub-agents.md` 7.5,
`docs/design/PEERS_P5.md`). Relay peer 440 adds six requests: `peer_agent_message` (`urgent` steers),
`peer_agent_cancel`, `subscribe_peer_agent`, `unsubscribe_peer_agent`, `spawn_room_peer` and
`deliver_peer_agent_outcome` (a followed peer's `event` or the `reply` to a message), and five
responses: `peer_agent_accepted`, `peer_agent_subscribed`, `room_peer_spawned`,
`peer_agent_outcome_ack` and `peer_agent_refused` with a typed `refusal` (`room_unavailable`,
`agent_unavailable`, `ambiguous`, `more_authority`, `sub_agent_caller`,
`attachments_local_only`). Each request is admitted only between kernels of one authenticated
Cloud owner, and its `sender` stamp must name the authenticated sending kernel. The caller's
`caller_authority` is lowered to the receiving kernel's record of the target room before the
authority rule (level and mode at least the target's) runs. A message is an inbox `message` event
with `sender_kernel_id`, never a prompt; one `request_id` of one kernel is one delivery. The client
minimums do not change. Snapshot: `fixtures/peer-agent-link-protocol.json`.
Focused check: `cargo test -p chariox-kernel --lib -- peer_rooms::kernels peer_agent_link_shapes peer_agent_stamp`.

Row 812 (relay peer 460): a followed peer's `event` outcome carries `public_answer`, the same final
answer (bounded excerpt, secrets redacted) that a follower on the peer's own kernel gets with its
`turn_ended` or `turn_failed`, so a parent following a child on another kernel learns what the child
reported, as a same-kernel parent does from `child_finished`. The followed kernel keeps the answer
in its outbox row until the follower takes it; `source_lost` carries none.

### Chunked kernel uploads and the measured window — relay peer 441

MP-08 / MP-09 / MP-10 / MP-11: a small or control frame waits about a round trip behind bulk on a
slow link, whatever the transfer size. A kernel offers the request header `x-chariox-upload:
chunks-v2` on its relay socket; a relay that reassembles kernel uploads answers with the same
header. The kernel then sends every message above 16 KiB in the existing chunks-v2 frames
(`transport_chunk`, or `CXB1` binary chunks) and the relay acknowledges each chunk with
`transport_ack`, written ahead of anything queued for the kernel. Each writer lane sends one message
at a time, and the priority lane passes event bulk between any two chunks. Without the answer (a
peer 440 relay) the kernel writes whole messages; the relay keeps reading whole messages from
kernels that do not offer (peer 440). Both writers (relay to any peer, kernel to relay) bound the
unacknowledged bulk by a window sized from the receipts: twice the measured delivery rate times
the lowest round trip, between 32 KiB and 1 MiB (`apps/relay/src/drain_window.rs`). The relay
writer also keeps one transfer slot free for small frames. No client minimum changes. Focused
checks: `cargo test -p chariox-relay -- upload slow_link_tests drain_window` and
`cargo test -p chariox-kernel --lib -- connector::upload connector::writer`.


### Requests as bytes, plaintext bytes as bytes and link-sized binary chunks — local 1003 / relay peer 442

MP-08 / MP-09 / MP-10 / MP-11 (relay8): a file chunk crossed the relay as base64 in the sealed
plaintext and as base64 again around its ciphertext, 1.78 times its size on a put and 1.33 times on
a get. Three additions bring both directions to the size of the bytes plus a few hundred bytes.

- **`CXR3` request frame.** A client or kernel that offers the request header
  `x-chariox-relay-requests: binary-v1` next to the binary events (`x-chariox-relay-protocol: 98`)
  is answered with the same header. Its `ClientRequest` may then be sent as `CXR3`, and a daemon that
  offered it is sent every `DaemonRequest` that way, whoever sent the request: four magic bytes, a
  big-endian u32 JSON header length, a strict header of at most 4 KiB, then raw ciphertext (at least
  the 16-byte tag). The header is the request's own routing: `kind` `client_request`
  (`request_id`, `target`) or `daemon_request` (`relay_request_id`, `caller_identity`), plus
  `sender_public_key` and the 16-character nonce. The frame is bounded and chunked like `CXR2`.
  A `CXR3` frame on a connection that did not negotiate it ends the connection. Web clients do not
  offer it and keep the JSON envelope.
- **`CXF1` plaintext.** A kernel that advertises the capability `framed_plaintext_v1` reads a sealed
  plaintext that starts with `CXF1`, a big-endian u32 header length, the JSON with every
  `data_base64` string (at most four levels deep) replaced by `"$bytes":[offset,length]`, then the
  raw bytes, contiguous and covering the payload exactly. A key of the request's own that is `$`s
  followed by `bytes` is written with one more `$` and read back with one fewer, so the segment key
  is the only plain `$bytes` and the JSON comes back unchanged. The kernel gateway frames every request to
  such a kernel; the kernel answers a framed request in a framed answer and a JSON request in JSON.
  The reply size ceilings apply to the JSON before it is framed.
- **Link-sized binary chunks.** To a peer that negotiated `CXR3`, binary `CXB1` chunks follow the
  measured link like text frames do: `DrainWindow::chunk_bytes`, between 4 KiB and 16 KiB, and the
  smallest until a rate is measured, so that the window's lowest round trip does not contain a
  16 KiB frame's drain time. A receiver takes a non-final chunk of at least 4,080 payload bytes. A
  peer that did not negotiate takes only full chunks, as before. A small frame therefore waits
  about 25 ms of bulk at the link's rate and not a 16 KiB frame (131 ms at 1 Mbit/s).

Client minimums do not change: no web or native client offers the header. Focused checks:
`cargo test -p chariox-relay --lib -- binary_request control_during_bulk a_small_reply_waits frame_transport`
and `cargo test -p chariox-kernel --lib -- framed_plaintext relay_upload kernel_gateway::link`;
the measurement is `node scripts/relay-load-proof/file-share.mjs` (see its README).

### Store install progress: measured bytes and steps — local 1057

`Store { action: "progress" }` -> `Store { result: { kind: "progress", installs } }` lists the
owner's running Store installs and those that ended in the last five minutes. The kernel answers
from its own memory and the durable install operation, never from the Store, so it also answers
while the Store is unreachable.

- `received_bytes` is what arrived. `total_bytes` is the package's signed length and appears once
  the Store has answered the download; before that it is absent, and a client shows no fraction.
- `step`: `downloading`, `checking`, `preparing`, `awaiting_approval`, `queued`, `starting`, then
  `installed`, `cancelled` or `failed` (with the error code in `failure`).
- An install runs apart from the request that started it: a client that disconnects or reloads
  during the download finds the same install again. A kernel restart ends a running download.

### App install approval: one prompt for the owner's terminals that waits — local 1003

An App install, update or reinstall that waits for its owner is now a prompt of the passkey feed
(`passkey_prompts_changed`), so every terminal of the owner shows it wherever it looks, not only the one
with the Room it was started in. `kind` is `app_install`: the approve choice is `approve`, the refuse choice
is `decline`, neither carries a passkey, and `expires_at_ms` is 9007199254740991 (`NEVER_EXPIRES_MS`): the
prompt stays until it is answered or cancelled, and a kernel restart asks a new question. The prompt carries
`app_install: { request_id, operation: install | update | reinstall, review }`; `review` is the kernel's
account of the verified package (`appId`, `version`, `publisherId`, `publisherName`, `keyId`,
`keyFingerprint`, `packageDigest`, `capabilitiesDigest`, `capabilities`, `authoritySet`, `actions`). A client
reads the outcome after the owner approves with `GetAppInstallOperation { request_id }`: phase `failed`
carries the `failure` code (for example `app_wasm_runtime`). The approval's interaction has no timeout either (`timeout_sec` absent; the kernel accepts that for an App install only). The decision itself keeps a 30 second limit that
starts at the owner's answer (it used to be the first five minutes from the prompt, which ended an approval
nobody had seen yet with `app_install_approval_expired`). The kernel-operation interaction is unchanged for
clients that show it in the Room (`install:<installation>`, its message still lists the review).
Focused checks: `cargo test -p chariox-kernel --lib app_install_control`, `app_install_prompt_shape_is_pinned`.

### Room setup and Room name suggestion — local 1005

`CreateSession` takes an optional `setup: { git_init?: bool, new_worktree?: bool, publish?: bool }`. The request still names the current checkout; the kernel creates the Room and its first agent at once, then runs the requested steps in the background, in this order: `git_init` (plain `git init` in the folder; refused when it is already a repository), `worktree` (a new worktree of the workspace, then the first agent's working directory moves to it the way `UpdateAgentConfig` moves it) and `publish` (the Room's own agent creates a private GitHub repository named after the folder with the machine's own CLI login, adds `origin` and pushes; its answer ends with `PUBLISHED <url>` or `FAILED <reason in plain words>`, and the last line is the verdict. It runs as a utility turn under the `RoomCommands` policy: its command approvals reach the person as one Room interaction, and the failure line never tells the person to run a command. There is no host-specific logic in Chariox). `setup` is refused with a `slice_ref` or `kernel_ref`.

Every client sees the progress in the session projection as `room_setup: { steps: [{ id: "git_init" | "worktree" | "publish", state: "pending" | "running" | "done" | "failed", message?: string }] }`. The field is absent when there is no setup or every step is done, and it is not stored: a restart drops a running setup. A failed step stays, with a short `message` that says what to do next, until `DismissRoomSetup` or (for `publish`) `RetryRoomSetup`; a failed `git_init` or `worktree` drops the steps after it.

While a step is pending or running, or `git_init` or `worktree` failed and was not dismissed, a `SubmitPrompt` to an agent of that Room is queued (`Queued`) and starts by itself when the hold lifts. A failed `publish` never holds prompts. `RetryRoomSetup { session_id }` runs a failed `publish` again (an error when nothing failed); `DismissRoomSetup { session_id }` clears the failed steps (for `worktree`: continue in the current checkout) and is a no-op when nothing failed. Both answer `RoomSetupUpdated { session }` and follow the authorization of `AliasSession`.

`SuggestSessionAlias { workspace_id }` answers `SessionAliasSuggested { workspace_id, alias }`: the name `CreateSession` would give a new Room in that workspace now. It changes nothing and any connected client may ask.

`RoomListLaunchTarget.git_available` (always serialized, `false` for readers that lack it) reports whether a `git` executable runs on the kernel's machine; a client offers "Initialize Git" only when it is true.

Focused checks: `cargo test -p chariox-kernel --test kernel_websocket_runtime_integration room_setup`, `cargo test -p chariox-kernel --lib room_setup`.

Landing 10 carries local daemon protocol 1006 and relay peer 445. An agent's wait
can be ended by its owner: `CancelAgentWait { session_id, attachment_id, work_id, started_at_ms }` (the room owner's terminal,
like `CancelAgentWork`) stops what the wait is on (its timers, watched processes and sources), ends the task and answers
`AgentWorkUpdated`. The agent is not woken: nothing is delivered to its inbox, and on its next turn it simply is no longer
registered for the wait. The wait's `provider_tool` row (which now also carries `task_id`) is rewritten in place as
`"status":"completed"` with `woken_by {kind:"cancelled"}`. A goal's wait is refused (stop the goal), and so is a task that has
other open work. `RoomListItemActivitySummary.waiting` and `AgentRuntimeActivity.waiting` (omitted when false) say that
an agent is registered for an event the kernel controls (a task in a wait, a scheduled, starting or running timer or source,
or a card it asked that waits on an answer); the Room summary carries the count as `waiting_agent_count`. In the Room list an
agent whose turn runs is `working` and never `waiting`: waiting is the time between turns. A `SessionHistoryOutlineTurn` the kernel started itself (an inbox wake of a
waiting agent, or a schedule, HTTP or notification trigger) carries `system_prompt: true`; the outline now keeps the text of a
wake prompt, which it used to blank. Focused check: `cargo test -p chariox-kernel --lib -- owner_wait system_prompt r16_ protocol_shapes`.

### Agent transcript peek (MP-08 / MP-09 / MP-10 / MP-11)

Local protocol 1006 / relay peer 445 adds `PeekAgentTranscript` and
`ReadAgentTranscriptEntry`. Both use the kernel-owned history outline read by
the pane, with its room membership, trace visibility and external-agent grant
checks. No separate transcript state is stored.

`PeekAgentTranscript` takes `session_id`, `agent_id`, optional `limit` (10 by
default, at most 50) and an opaque `before` cursor from a previous response.
It returns `AgentTranscriptPeek.peek`: the latest titled entries oldest first,
each with `entry_id`, `kind`, `title`, `status`, `at_ms`, optional `duration_ms`
and source `chars`. Running entries report elapsed duration; tool calls finish
with their final status and duration. A response's optional `before` retrieves
older rows.

`ReadAgentTranscriptEntry` takes that agent and `entry_id`, a character `offset`
(default 0) and optional character `limit` (4000 by default, at most 16000).
`AgentTranscriptEntryPage.page` contains `text`, `offset`, `total_chars` and
optional `next_offset`. A tool entry reads as its input followed by its output.
Registered Vault values are scrubbed before shortening titles or slicing pages;
offsets refer to the resulting protected text.

Agents use `chariox.peek_agent` (`agent`, optional `limit`, `before`) and
`chariox.read_agent_entry` (`agent`, `entry_id`, optional `offset`, `limit`).
The reference resolves within the calling room, like other agent-read tools.
External agents use the same kernel requests through their existing grants.


MP-08 / MP-09 / MP-10 / MP-11, local protocol 1006: CXT1 replies also
carry `RoomTerminal.result` variants `output` and `snapshot`. The header replaces
`output.data_base64`, or `snapshot.screen_ansi_base64`, `screen_text` and
`scrollback_text`, with contiguous `[offset, length]` ranges into the raw suffix,
in that order. ANSI/output fields are raw decoded base64 bytes; text fields are
UTF-8. Clients and gateways reconstruct the ordinary response before handing it
to their caller. Other Room Terminal result variants remain ordinary JSON.


The same 1006 subscription contract distinguishes view interests:
`session_terminal` carries terminal data without session projection samples;
`session_metadata` carries Room state and admission-wait changes without terminal
bytes or periodic process samples. Machines follows the `machine_room_resources`
kernel resource. Private provider-run changes do not repeat an unchanged public
projection. Activity timestamps accompany the next state or usage update instead
of resending the whole run on their own. Ordinary metadata sends only admission
waits, including on its initial projection; full process and disk samples stay on
Health. Admission holds, pauses and resumptions still reach ordinary views.


### Owner room cards through runtime commands — local 1006 / peer 445

`chariox.room.run_command` admits `room agents <room-id>` and `room cards <room-id>`
for rooms returned by `room list`. The first returns public agent identity, state, processing,
active prompt id and the latest task's id, prompt id and execution state. Sub-agents stay inside
their tree. The second returns pending card ids, complete question text, button ids and labels,
text input metadata, and `answerable` with a refusal reason under the caller's current authority.
No Vault value is returned.

`chariox.room.run_command` also admits `room card <card-id> [room-id]` (the room defaults to the
caller's own): why a pending card does not take the person's input. A card without a browser view
returns `browser: null`. A browser card returns `browser.bound` (the Tab, element ref, generation,
document id and origin it was raised on), `browser.tab` (what the kernel's browser model knows of
that Tab now: `tab_known`, its generation and document id, and `input_held_by`, the actors that hold
the Tab's input with kind and label), `browser.input` (`last_taken` and `last_refused`, each with
kind, time, age and the generation and document the input carried; a refusal adds its reason, a
policy refusal as its stable `user_domain_*` code with its meaning) and `browser.findings`, each a
`code` and a sentence (`tab_gone`, `generation_changed`, `document_changed`, `input_held`,
`last_input_refused`, `no_input_seen`, `browser_unreadable`). The kernel keeps the last input taken
and the last refused per Tab, by kind only: typed text and coordinates are never kept. It is read
only, needs no sudo, follows the same room authority as `room cards`, and changes no serialized
shape.

`agent answer <interaction> <choice-id|text> --room <room-id>` answers a non-secret card in
any room of the same owner on this kernel, including the caller's own room. It requires no
sudo beyond the authority needed at home. The kernel rechecks the live caller, the user who
started its turn, its current inherited permissions and mode, and the card under the interaction
lock. Secrets, Vault unlock, passkeys, payments and owner verification remain owner-only;
guests' agents never gain this reach. The ordinary holder path without `--room` and
`agent pass` still follow the child decision routing rule. Other kernels are outside this command.

The answer uses shared interaction resolution: every attached client sees the same card close,
only the first answer wins, and asynchronous questions wake their asking agent with the exact
reply and answering agent identity. The answer audit names `answered_by_agent` and
`answering_room_id`; it does not claim the peer is the asker's parent.

Focused regressions: `cargo test -p chariox-kernel --lib cross_room_cards`.
Real provider drill: `node apps/cli/scripts/live-cross-room-cards-drill.mjs` with isolated
`XROOM_STATE`, `XROOM_WORKSPACE`, `XROOM_EVIDENCE`, `XROOM_BIN`, `XROOM_BUN` and a product-linked `XROOM_CODEX_PROFILE`.

### Machine resource protection — local 1006 / relay peer 445

`UserConfig.config.kernel.resource_protection` contains independent boolean
`memory`, `disk` and `cpu` settings, all defaulting to `true`. Existing
`GetUserConfig`, `GetUserConfigSchema`, `SetUserConfigValue` and
`UnsetUserConfigValue` requests read and update these per-machine values. Setting
`kernel.resource_protection.<resource>` applies immediately and persists; unset
restores `true`. Disabling a resource releases its waits and prevents proactive
pauses/stops for it. Memory protection off also disables owner-set process caps
and clears the shared Linux workload cgroup's `runs/memory.max` to `max`
(re-enabling or unsetting restores the bounded workload memory ceiling).

Default memory intervention requires near-exhausted physical host or ancestor
cgroup headroom. A private accounting pool, a predicted peak or PSI alone cannot
hold, pause or stop healthy work. On Linux with delegated cgroups, the shared
`runs/` cgroup sets `memory.swap.max=0`, yields CPU with `cpu.weight=10` where
the CPU controller is delegated, leaves `memory.high` unset outside active
exhaustion throttling, and enforces the shared workload memory ceiling in
`runs/memory.max` while `kernel.resource_protection.memory` is `true`. Disk intervention requires the actual receiving volume to
approach its bounded 64–512 MiB reserve; predictions alone cannot hold work while
that volume is healthy. CPU permission is represented independently; no proactive
CPU pause/stop controller currently runs. OS OOM handling and explicit user Stop
commands retain their normal authority.

The shared configuration response crosses peer connections, so both version
numbers advance. `resource-protection-1006.json` and its SHA-256 test pin the shape.

### Native Files invalidations (local1054 / peer492)

`kernel_resources` also accepts one `file_changes` interest: `params:{paths:[absoluteOrHomePath],kernel?:kernelReference}`. A client may hold64 paths across its subscriptions. Each resource change carries a fresh epoch/sequence revision and a snapshot `{resync:true,error:null|string}`. The client refreshes existing directory/file data on every invalidation, including the initial snapshot; it does not replay invalidations or poll. A backend failure sends its reason and requires re-registration. Invalid/protected paths and excess interests are explicit `KernelResourcesWatched.refused` entries. Closing/replacing the subscription releases its native watches.

The implementation uses notify's native inotify/FSEvents backend, non-recursive directories and their parents, with a bounded one-slot queue and20ms coalescing. Parent watches cover atomic replacement and removal/recreation; overflow invalidates the whole interest set. A native backend failure never selects a polling backend.

For a remote machine the home kernel sends `WatchMachineFiles{subscription_id,paths}` over the authenticated same-owner encrypted peer link. The worker pushes `MachineFilesChanged{subscription_id}`; the home acknowledges with `MachineFilesWatched{created:false}` and forwards a resource invalidation to its client. Registration returns `created:true` after worker restart, forcing resync.30s lease renewals perform no filesystem reads;90s expiry bounds abandoned workers, and `UnwatchMachineFiles{subscription_id}` releases promptly. Each worker bounds clients per peer to16 and total clients to256, with64 paths each. Lost event acknowledgements retry; reconnect/native overflow resyncs complete interests.
### Skills v2 wire contract — MP-08 / MP-10 / MP-11

Local daemon **533**, relay peer **141** reserve the Skills v2 instruction
catalog contract; local **571** / peer **179** add the leased-worker native
inventory request below (no client-visible shape changed; the client minimum
stays 533/141). Local **581** / peer **189** add the `resolve_repository_update`
request and its `repository_update` result; local **586** / peer **192** add
`compaction_ids` to the leased-worker native inventory response (the IDs of native
compactions the worker's harness observed, which the home records once to reload
skills). A peer below 192 cannot report them, so the home refuses to dispatch to
that binding until it is rebound, instead of assuming its loads were retained; a kernel that supports them also
advertises the `skills_repository_update_v581` capability next to
`skills_v2_runtime`, and clients send the request only when both are present
(an older kernel gets the message "update the kernel", never a decode error).
`SkillsV2` wraps a tagged `action` request and a tagged `kind` result. The
canonical Rust shapes are `skill/v2.rs`; shared TypeScript and Swift
bindings mirror them. Skills are instructions, never Extension grants.

`catalog`, `get`, `native_inventory` and `loads` supply management projections.
`preview` and `mutate` take the same reviewed action batch, typed scope
(`chariox` or a kernel Project ID) and expected home-wide revision. A batch
publishes one revision or no change. A null state removes the override.
`list` and `load` are the model discovery/load surface; the kernel, rather than
caller-supplied flags, records explicit Manual selections. `submit` carries
source-bound selections alongside the ordinary prompt/attachment identities.
A native selection includes kernel entry ID, provider, account, execution place
and inventory revision; no client skill path or body is accepted.

`catalog` lists, besides the focused agent's run, the skills of every installed
provider for the Project with no run (local 1012): Claude's skill folders, and
Codex `skills/list` and OpenCode `/skill` on the managed account server, each
under the caller's default account of that provider. The provider's own home
on the machine holds the host owner's accounts: a Room member with no account of
their own there sees none of its skills. A focused agent's provider is left out
only when its run lists it. Their execution id is
`installed:<provider>:<kernel id>:<Project id>`, so `native_details` (its
`agent_id` is null then) and an `install` from that selection list the same
skills again. Only the focused run decides how a skill reaches a turn: the
`skills` rows resolve delivery from its inventory alone. Only the owner imports
them.

Local 1040 (relay peer unchanged) adds paged `native_details_batch`
(`SkillsV2 { action: "native_details_batch", project_id, agent_id, cursor?, limit? }` ->
`SkillsV2 { result: { kind: "native_details_batch", revision, details, next_cursor } }`)
to return `NativeSkillDetails` for every native skill of a Project (and optional
focused agent, matching `catalog` ordering and visibility) in one request or across
cursor-bound pages (default limit 100, max 200, soft 4 MiB page budget; per-skill read
errors are isolated in `unavailable_reason`; stale cursors after an inventory or catalog
change are rejected). Forwarded read-only `SkillsV2` actions (`catalog`, `get`,
`native_inventory`, `native_details`, `native_details_batch`, `loads`, `list`) skip the
gateway at-most-once ledger so multi-Project audits are fast and never truncated by
ledger receipt bounds.

`resolve_repository` (the home owner from Skills, or an agent through
`chariox.manage_skills` request action `resolve_repository`) fetches a public git
repository with the machine's `git` and answers its current commit and every
SKILL.md directory (`repository` response: `locator`, `revision`, `skills`,
`skipped`). Nothing is installed. The owner then reviews a batch of `install`
actions with `source.kind = "repository"` (`url`, full commit `revision`, member
`path`) plus one `create_package`. Each install is fetched at exactly that
commit, and the kernel itself records the commit as `source_revision` on every
member and on the package, with `upstream_members` mapping path to skill ID. A
revision is never accepted from a client label: a repository package refuses
members from another commit and cannot join a custom package. Credentials in
the URL and private or auth-required repositories are refused. An agent previews
and publishes the same batch through `manage_skills` (normal ask/yolo approval);
its repository URL must be a public `https` host that resolves only to public
addresses, the boundary of agent URL downloads, so an agent cannot reach a
local path or a private network host through the home kernel's `git`.

Every `chariox.manage_skills` call has an outer `origin_prompt_id` naming the
current turn and a `request` object containing `action` and its fields. For
example: `{"origin_prompt_id":"<current prompt_id>","request":{"action":"resolve_repository","url":"https://github.com/org/skills"}}`.
`preview` takes `request.mutation`; `publish` takes the identical mutation and
`request.review_receipt_id`. The two repository actions take `request.url` or
`request.package_id`. These four alternatives keep their field constraints
inside `request`, so the tool root is an ordinary object accepted by providers
that reject root schema composition. Extra fields and the former flat action
shape are rejected; owner, turn identity, review and approval checks are unchanged.

MP-08 / MP-10 / MP-11: the unpublished Skills allocation 571/179 also carries
`resolve_repository_update { package_id }` for the home owner (an agent:
`manage_skills` request action `resolve_repository_update`). Its
`repository_update` response contains the old and resolved commits, changed,
added, removed, unchanged and skipped members, plus one revision-bound mutation.
The owner reviews and confirms that mutation through the usual path; confirmation
uses staged bytes and never fetches again. Remaining source-package members must
advance together to one attested commit. Member IDs, state overrides and original
install times remain stable; members moved to custom packages and directories
left unselected at install are skipped. Invalid current members refuse the whole
update. Empty repositories and updates removing every remaining member require
explicit removal or ungrouping instead. The normal 512-action limit applies.
The TUI exposes `/skills repo-update <package>`; the Web update entry point is
not implemented by this addition.


Local **1014** adds `source: { kind: "recorded_folder" }` to the reviewed
`update` action. Use the installed skill ID, expected digest, and catalog
revision in the ordinary preview and publish requests. The home kernel reads
the folder already recorded for that skill and previews the added, removed,
and changed file manifests in `file_changes`. An unchanged folder reports
that the skill is already current and needs no publish. If the recorded
`SKILL.md` is unavailable, restore it at the reported path and preview again.
The same owner and approval rules apply. Publish uses the reviewed package
and the next turn can load its new digest.

`SkillProjection.delivery` distinguishes Chariox delivery, verified native
provision, content conflict and unverified native exposure. Equal complete
content and compatible exposure produce one Chariox picker row with
`also_in_provider`; clients omit that native row. Conflicting content retains
the Chariox revision for Chariox selection. Native availability is not a load
receipt. `skills_changed` is session-scoped and carries catalog revision
invalidation or acknowledged load records. Every dispatch must still compare
the durable catalog revision after a missed event.

`EnsureRemoteSkillPackages` requires a revision/Project/state/digest manifest.
Its receipt echoes the authenticated home/session/agent/lease context and exact
manifest. The sender must reject mismatched receipts. Payload files include
executable bits in their complete content identity. Old peers cannot omit the
manifest: they require an upgrade before a v2 transfer or skill-using turn.
For a leased worker the home builds the delivery at submit time from its own
catalog revision, awaits the verified receipt, and prepends hidden context that
names the worker's verified roots (Auto skills point to their SKILL.md there;
selected bodies are inline). The worker holds no catalog and never resolves
skills itself; Chariox list/load_skill/manage_skills and load receipts are
forwarded to and recorded on the home (see peer 179 below); a failed transfer
refuses the turn.
Peer 179 adds `ReadLeasedSkillNativeInventory` (home to its leased worker; the
authenticated lease home only) answered by `LeasedSkillNativeInventory`, which
carries the worker harness's native entries (and, on request, one entry's
Details). The home uses it for the Skills screen, the `$` picker, dispatch-time
dedupe and `list_skills`/`load_skill` of a leased agent; `inventory: null`
means the provider has not started on the worker. Its optional
`provider_run_id` names the worker run the lease has when the home reads it
before a turn; a run other than the one holding earlier loads (or none) makes
the home attach those loads again on that turn. Chariox `list_skills`,
`load_skill` and `manage_skills` of a leased agent are the existing
`ForwardCapabilityRuntimeTool` forwarding: the home keeps a per-turn authority
keyed by the lease (`leased:<leased_agent_id>`), `load_skill` names the root
the worker verified for that skill. Admission and returning a tool body never
record Loaded. After the official harness acknowledges prompt delivery or a
completed `load_skill` result, the worker forwards the internal
`_chariox_skill_delivery_ack` through the same authenticated
`ForwardCapabilityRuntimeTool` path. It is absent from the model/client tool
catalog. The home checks the current peer/session/agent/lease/provider-run and
exact home prompt binding, then commits only its pinned prompt-body records or
the acknowledged tool skill ID and full digest. A cancelled/held turn or lost
tool response cannot create load history. Provider completion settlement retains
failed acknowledgement work for retry; replay is idempotent. A skill the
worker's harness already exposes is neither listed twice nor transferred.
`SubmitLeasedPrompt.native_skill_selections` (peer 179, omitted when empty)
carries the source-bound `From <Provider>` selections the home validated against
that inventory, with the `catalog_revision` that inventory was read at (a
selection's identity includes the inventory binding). The worker applies its own harness invocation to them (Claude
`/name task`, a Codex skill input item with the worker-verified path, the
OpenCode skill tool instruction) when that prompt reaches the provider; a
selection that no longer matches the worker inventory refuses the turn, and no
native package is ever copied. The selections and their catalog revision live
in the worker prompt's private durable state from admission through queueing,
capacity holds and restart; public prompt JSON cannot supply them.
`EnsureRemoteSkillPackages.skill_names` (peer 179, omitted when no transferred
skill can be typed) is the home's name view for a `$name` typed in Claude's own
composer on that lease's worker: `{ catalog_revision, skills: [{ skill_id, name,
digest }] }`, one entry per effective Auto or Manual Chariox skill (Off and
harness-provided rows are absent; the first row of a name wins, as at home).
Auto and Manual packages are both transferred, and the view must name only
skills of the same manifest and revision, or the request is refused. Turn hidden
context still advertises Auto skills only. The worker keeps the newest view on
its leased agent (it is no catalog and grants nothing). The home sends it with
every leased turn and when a leased native provider launches, so a native
composer works before any dispatched turn.

MP-08 / MP-10 / MP-11: every typed Claude composer turn asks the owning home for
its current context through the private `_chariox_prepare_native_skill_turn`
operation on `ForwardCapabilityRuntimeTool`. It uses the authenticated lease and
live native run, without claiming an unrelated dispatched home prompt. The
request carries the prompt, execution-bound native inventory, verified cached
digests and whether the worker still holds its pre-compaction context. The home
uses its normal resolver, active-load history, metadata budget and native dedupe
rules; an ordinary `continue` therefore restores an updated active Manual body
and receives Auto discovery metadata. The reply carries only required package
bytes, the current name view and pinned body identities. The worker verifies and
materializes them in this lease's cache, reads the body there, and renders
metadata with worker paths. It never opens a worker catalog or calls back to the
worker while handling this preparation request.

Confirmed worker-native selections, including folded equal-content Chariox
rows, use the existing `/name task` adapter and its original turn identity. The
retry retains its delivery receipts until the real native invocation's hook
confirms consumption. After that acknowledgement the worker sends
`_chariox_skill_delivery_ack`: `typed` carries the prompt, Chariox ID, full digest
and load reason; `typed_native` carries the prompt and the confirmed native
entry. The home rechecks lease/run admission and current Chariox state/digest,
or the native entry's provider, execution and complete digest, before recording
Loaded. Native entries carry no execution-local paths or credential settings.
Unknown dollar prose remains ordinary text; a resolved delivery failure blocks
the hook visibly. The private preparation and receipt operations do not grant
ordinary forwarded-tool authority, which still needs the exact running home
turn. These unreleased operations use the reserved local 571 / peer 179 pair;
public client request/response shapes are unchanged by them.
Environment snapshots carry Project records, package membership, overrides and
only their required Chariox dependencies separately from Extension grants.

MP-08 / MP-10 / MP-11: clients require both local protocol >=533 and the
`skills_v2_runtime` capability in kernel status/relay discovery before routing
Skills actions to V2. The unreleased 533/141 foundation does not advertise that
capability: wire decoding alone is not a working list/load/dispatch runtime.

MP-08 / MP-10 / MP-11: owning kernel startup completes the durable reset,
exact product-owned legacy-copy cleanup and owned workflow artifact regeneration
before admitting runtime work. The home journal ownership pin also serializes
global cleanup with catalog publication. Other named kernel journals retire
their own replayable state after the home owner completes; they cannot rewrite
newly authored home artifacts. The overall checkpoint precedes the writer epoch
fence, so an interrupted startup resumes before launches and an old writer
connection cannot restore retired authority. Repo/native sources, other grants,
credentials, Vaults and keys are outside this cleanup. Immutable old publications
and archives needing legacy decoding require recreate/republish/re-export.

The wire foundation alone is not an implemented catalog, destructive reset,
provider delivery path or acceptance claim. Runtime rollout removes the old
skill-grant contracts without a compatibility decoder. Skills v2 clients gate
these operations at 533/141; unrelated clients need no minimum bump solely for
this feature.

### What a waiting agent waits on, and questions to the owner — local 1011

`agent_activity[agent].liveness.waiting_events` lists every event the agent's
waiting task would wake on, oldest first: `{id, kind, label, since_ms, work_id,
wait_started_at_ms, cancel_wake_id?}`. A live wake (timer, process, terminal) and
each other live registration (a sub-agent's end, a workflow run, another task)
is one entry; `label` is the kernel's plain words ("sub-agent sub-agent-1",
"timer check the build"). `liveness.waiting_on` keeps naming only the oldest.
The owner ends the whole wait with `CancelAgentWait{work_id, started_at_ms}`,
taken from any entry; `cancel_wake_id` is present for a wake and for the follow
of another agent, the events with an owner cancel of their own
(`CancelAgentWake`). A sub-agent's end and a workflow run end on their own or
with the whole wait.

The kernel no longer judges a wait by how long it made no progress:
`agent_tasks[].wait.long_wait_notified` is gone and no
"Waiting for 15 minutes without progress." notice is written. A wait ends by its
own sources and deadline, or by the owner.

A block the agent raises itself with `chariox.events.blocked` sets the task's
`owner_action` to `question` (see the blocked-task decision above).
`agent-waiting-events-1011.json` and its SHA-256 test pin these shapes.

### The Room list names — local 1011 / relay peer 448

The Room list is the kernel's list of Projects and Rooms that every client shows first. Its wire names no longer
say "waiting room": `GetRoomListSnapshot` answers `RoomListSnapshot`, `ListRoomListSessions` answers
`RoomListSessionsListed`, the subscription scope is `room_list` (sentinel id `__room_list__`), and the events are
`room_list_changed` and `room_list_rows_changed`; the terminal command catalog names the Room list surface `room_list`. The older full-inventory request `GetWaitingRoomInventory` and its
`WaitingRoomInventory` response are removed: no client used them. The old names are gone, not aliased; a client
speaking them is refused as an unknown request, and an unknown scope falls back to `session`.
`room-list-1011.json` and its SHA-256 test pin the shape.

### Who answers for a workflow — local 1011 / relay peer 448

Every workflow has a `responsible`: `{kind:"person"}` or `{kind:"agent", kernel_id,
room_id, agent_id, label}` (`label` is the agent's name when it took the workflow).
An agent-created workflow starts as that agent (a sub-agent's workflow starts as the
person); `responsible_notice` (`{kind:"agent_gone"|"machine_gone", label}`) is set when
the responsible agent was deleted or its kernel left the owner's account, the person
answers again, and the next choice clears it.

A run has a monotonic `number` per workflow (the first run is 1), an `outcome` and an
`attention` flag. `outcome` is `{kind:"failed", reason, detail}` for a failed run (the
first failure kind and its message, at most 200 characters, redacted) or
`{kind:"waiting", on, node_id}` while a node is held on `provider_profile_unavailable`,
`provider_profile_unverified`, `provider_profile_unauthenticated`,
`provider_profile_usage_exhausted` or `blocked_on_workspace_claim`. `attention` is true
while the run needs someone and nobody cleared that need (`ClearWorkflowRunAttention`,
or a newer run of the workflow starting); a terminal run stays in the Room's snapshot
while its attention is open. `WorkflowFailureKind::StepNeedsHelp` (`step_needs_help`)
ends a step whose agent could not go on: its task blocked, or it asked for a
permission, an answer or the browser. A workflow run never raises a card or a Blocked
row; the provider is refused at once and the run says why.
A failure event of a run that stopped because its Room was ended carries
`cause: "room_ended"` (local 1094); every other stop omits the field. Read it instead of
the message, which is a sentence for people and may change.

`SetWorkflowResponsible{session_id, workflow_ref, responsible}` answers
`WorkflowResponsibleSet{workflow, session}`; the person may always set, an agent may
take a workflow for itself and hand one over only as the current responsible or the
creator, the target is an ordinary top-level agent of the owner in a live Room, and a
guest cannot set. `ClearWorkflowRunAttention{session_id, run_ref}` answers
`WorkflowRunAttentionCleared{run, session}`.

The workflow's "run finished" source now also fires when a run enters waiting on a
named thing (once per run, node and thing), and its output carries `number`,
`workflow_name` and the typed `outcome`. The responsible agent receives one ordinary
prompt of its own Room, written by the kernel from those typed fields; no text a run
produced enters it. The person gets the one `OwnerAction` alert when attention opens.

Relay peer: `SetWorkflowResponsible{sender, room, workflow_ref, responsible?}` (an
agent's kernel reads or changes a workflow of a Room on another kernel) and
`ApplyWorkflowResponsible{action:"attach"|"detach", workflow, source, agent}` (the
workflow's kernel asks the agent's kernel to keep or drop the agent's trigger, which
subscribes through the existing notification path).

### Every agent has the kernel browser — local 1012 / relay peer 449

The kernel browser, the Computer and the owner's trusted Apps need no card: an
agent's `chariox.load_kernel_browser` grants and loads at once, in any turn and
at any depth. Task `owner_action` is only `"question"`; `"browser_access"`, the
`allow_browser` choice and `chariox.events.blocked` `owner_action` are gone.
`UserDomainGrant` and `AppCapabilityGrant` drop `prompt_id`. The
`user-domain-access-507.json` and `extension_apps` hashes pin the shapes.

### The person's Inbox and subscriptions — local 1012 / relay peer 449

`GetPersonInbox` answers `PersonInbox{cards, mutes}` (kernel resource `person_inbox`). A card is
`{card_id, session_id, snoozed_until_ms, body}`, and `body` is one of `needs_you{interaction}` (a pending
interaction of the Room, answered with the same `RespondToInteraction`), `notice{…}` (sent by an agent with
`chariox.notify_person`, `origin: agent`, a requested notification the Web shows as a pane card and in the badge until it is read; the kernel's own notices are `origin: kernel`: a sign-in request carries an `action` and is a person action that counts as needs-you, a refused workflow start is status; local 1015 adds `origin`), `workflow{workflow_id, workflow_name, run_id, run_number, outcome, at_ms}` (a failed
or waiting run of a workflow whose responsible is the person; it leaves when the person opens the run or a newer
run starts) or `flag{subscription_id, subscriber_name, source_name, health, at_ms}` (a subscription that stopped
delivering; it leaves when the subscription is fixed or removed). `SetInboxCardState{card_ids, change}` reads,
snoozes and wakes cards, and `SetInboxMute{origin:{session_id, agent_id}, muted}` mutes one agent's notices; needs-you cards cannot be muted.

Signing in another device with this phone (local 1084, row 1926): `Device{command:{op: "sign_ins", action}}` with
`status`, `show_code{code}`, `approve{code, pin}`, `refuse{code}`, `allow{pin}`, `disallow` and `sign_out{id}`. Only
the phone's own screen may send it; an agent and a client elsewhere are refused. The kernel checks the PIN itself and
never sends it on; codes and PINs stay out of every record. Every machine of the person tells one sign-in with the same
`card_id`, so a client shows one card. Its action `sign_out_device` is `SetInboxCardState` with `change: {sign_out: {}}`.

`ListNotificationSubscriptions` answers `NotificationSubscriptions{subscriptions, responsibilities}`: one row per
subscription whose subscriber lives on this kernel (`subscription`, `source` or null when it is gone,
`subscriber_name`, `prompt`, `options`, `once`, `paused`, `fired`, `last_fired_at_ms`, `loop_stopped_at_ms`,
`responsible_for`, `health`), and one row per workflow whose runs that need the person come to the Inbox.
`health` is `ok`, `paused`, `loop_stopped`, `options_changed`, `subscriber_gone` or `source_gone`.
`UpdateNotificationSubscription{subscription_id, change}` pauses (`paused{paused}`) or moves the subscription to
another agent of the same Room (`subscriber{agent_id}`), and `RemoveNotificationSubscription{subscription_id}`
removes it; both answer the new list. `TestNotificationSubscription{subscription_id}` is a dry run of the
source's latest occurrence, answered `NotificationSubscriptionTested{result}`: it names who would be woken,
sends nothing and moves no counter. `ReadNotificationTrace{subscription_id}` answers
`NotificationTrace{subscription_id, lines}`, one line per recent occurrence with its `outcome` (`delivered`,
`filtered`, `paused`, `options_changed`, `loop_stopped`), `title`, `detail` and the `turn` a delivery queued
(`{agent_id, prompt_id}`: the agent that took it, which stays when the subscription moves). An occurrence a pause
holds before its prompt is queued reads `paused` and waits for resume or expiry. An agent's listener on an App
event is a row too, keyed by its App automation, with its App installation as `source`; every operation acts on
it. A subscription that follows a workflow's responsible agent refuses a move and a removal: change who is
responsible instead. A move onto an agent that already listens to the same source is refused. Every trace line
moves the `person_inbox` revision.

A source may declare `options` (`{name, label, type, field}`, from an installed App event's `x-chariox-options`);
a subscription picks values for them (`{name, value}`) and only occurrences whose `data` carries exactly those
values wake the subscriber. A pick the source does not declare is refused when subscribing; when the source later
drops a picked option the subscription holds delivery with `options_changed`. `once` ends the subscription after
its first delivery. On one kernel a subscription to the subscriber's own source, or one that closes a cycle, is
refused; across kernels a delivery caused by the subscription itself is answered `LoopDropped` and flagged.
Relay peer 449 carries the source's `options` and the subscription's `options` and `once` between kernels.
`person-inbox-1012.json` and its SHA-256 test pin the shape.

### The Inbox as the Notification Center lists it — local 1049

`ListInboxCards {filter}` answers `InboxCards {kernel_id, machine, entries, mutes}`: this kernel's Inbox as the
Notification Center shows it, for the same callers as `GetPersonInbox` (the person's terminals, the owner's agents
and an outside agent with the owner's grant). `filter` narrows the list and refuses unknown fields: `origin`
(`room_agent`, `assistant`, `app`, `chariox`), `app_id`, `section` (`needs_you`, `apps`, `information`), `unread`
(needs-you cards and unread notices only), `card_ids` (these cards, snoozed or not) and `snoozed` (only the cards
snoozed now; otherwise snoozed cards are hidden until their time). Each `InboxCardEntry` is `{card, section, group?,
rank, actions}`. `group` is the Room, the App or "Machine access" the center groups it under. `rank` (`[i64; 3]`)
orders cards over every machine: Needs you, then Apps, then the rest; high priority first; newest first. Each
`InboxCardAction` is `{id, label, run}`, where `id` is `read`, `unread`, `dismiss` or a choice id, and `run` is either
`send {request, takes_reply?}` (the exact `RespondToInteraction` or `SetInboxCardState` to send to the card's
kernel; with `takes_reply` the typed answer goes in `custom_reply`) or `person_only {reason}` (only the person does
it, in Chariox). The reason comes from the same rule the answer path applies (`kernel_access_human_only`): secret
entry, Vault unlock, passkey choices, Vault card payments, App confirmations and critical cards stay the person's own,
so a listing never offers an action the kernel then refuses. `mutes` names the agents whose notices arrive read. A
client asks every owned machine through the gateway (`kernel: "all"`), merges by `rank` and names each machine as
its gateway does. Agents reach it through the `notifications` room command (`list_inbox`, `show`, `act`,
`clear_group`); outside agents through `chariox inbox` and the events MCP inbox tools. `inbox-cards-1049.json` and its
SHA-256 test pin the shape.

### Model names — local 1012

A model of a provider catalog (`GetProviderCatalog`, the `provider_catalog_changed` event) may list
`aliases`: the other names the provider's own tool accepts for it, as its catalog gives them (the Claude
picker's `sonnet`, a Codex picker id). The field is absent when a model has none. An agent spawn (single
or batch), a model change and a new Room's defaults take any of: the catalog id, the id behind a provider
qualifier of the account's family (`claude/…`, `claude-p/…`, `claude-headless/…`, `codex/…`), an alias, or
an OpenCode model id without its provider. They store the catalog id the name resolves to; a name that
resolves to none is refused with the models to use. `provider-catalog-aliases-1012.json` and its SHA-256
test pin the shape.

### What a grant follows, and taking over an earlier grant's targets — local 1012

A grant that has not subscribed follows nothing, and says so: `GetKernelAccessStatus` answers `follows`
(the count of targets and notification sources its event subscription follows, zero for a new grant,
absent without a grant), and `GetEventSubscription` answers an empty subscription instead of a refusal.
`WaitEvents` and `ListEvents` on a subscription that follows nothing and holds nothing unread are refused at
once with `events_refused` and the commands that fix it, rather than running out the timeout or answering
empty for ever; unread records are still read, and an ended subscription still answers with its ending. `SubscribeEvents { like: <grant id> }`, sent without `targets` or `sources`,
follows the targets an earlier live grant of the same owner follows. The follows are added to the grant's
own (a retry changes nothing); the earlier grant keeps its own, and ending it does not touch the new one.
An id that is unknown, ended, another owner's, the caller's own, or a grant that follows no targets is
refused with `events_refused` naming what to run instead. `event-follow-1012.json` and its SHA-256 test pin
the shapes.

### Remote jobs per project, Room and agent — local 1013

`GetRemoteJobPolicy` and `SetRemoteJobPolicy` take `{session_id, agent_id?, project?}`. `project: true` reads or writes the
setting of the Room's project (not with `agent_id`); an agent's own setting wins over its Room's, and the Room's over its
project's. The answer's `source` is `agent`, `session` or `project`; nothing set anywhere answers `project` with `off`.
`fixtures/remote-jobs-protocol.json` pins the shapes.

### Agent creation without count limits — local 1013 / relay peer 450

Room session state omits `max_agents`. Kernel user configuration omits
`workflow.session_default_max_agents`, and a remote peer spawn no longer
returns `room_full`. Spawn and placement preserve the parent's authority and
reject cycles.

### Provider turns waiting for memory — local 1013 / relay peer 450

A queued prompt can include `launch_wait`, the reason it is waiting to start.
The kernel persists this reason with the prompt and promotes a person's queued
turn ahead of queued automated turns when memory becomes available.

A worker under memory pressure records `waiting_for_memory` for the home prompt
and execution lease before reporting `provider_memory_wait` to the home kernel.
The receipt carries no worker provider run. The home kernel can recover a lost
response by querying this receipt, then return the same prompt to its queue.

A worker that is stopping for a restart answers the same way: `waiting_for_memory` and
`provider_memory_wait` then mean that nothing of the prompt ran and that it waits for
that machine. The home kernel keeps the prompt in its place and sends it again until the
restarted worker takes it. Once the worker accepts or rejects the prompt, the home kernel
clears `launch_wait` from the prompts behind it.

### Machine acquisition for the owner and their agents — local 1014 / relay peer 451

`MachineAcquisition { action }` is the owner's acquisition request, and the request an agent acting for the owner through an
access grant sends; an agent in a Room reaches the same operations through `chariox.machines.*`. One kernel path
serves all three, so the option choice, request-id handling, refusals and owner card are the same:

- `options` answers `{ options, default }`: every machine the connected service offers (class, region, size, rate,
  stock), narrowed by the optional filters `query`, `region`, `min_vcpu`, `min_ram_gb` and `max_rate_per_minute_micros`. A kernel with no connected machine service refuses with `capacity_unavailable`.
- `acquire { request_id?, class_id?, region? }` acquires the named class and region (nothing is picked for a caller that
  names none while the service lists options: see the no-ask budget section) and
  answers `{ allocation, option | offer, estimate }`. A repeated `request_id` returns the allocation its first try got and
  never acquires twice. A refusal names the option and whether the service closed the request (a closed request needs a new
  one). The owner's own connection needs no card; an agent holding a grant raises the owner's card unless the owner
  allows automatic acquisitions, outside any Room (answered with `AnswerUserDomainInteraction`), and the call waits for the
  answer for up to 300 s (`acquisition_denied` when refused or expired).
- `status { allocation_ref }` and `release { allocation_ref }` answer the allocation's `Machine` state; a release is
  confirmed when `status` reads `deleted`.
- `status {}` without `allocation_ref` (local 1017, provisional; the L15 landing renumbers) answers `Machine(Machines)`: every
  allocation of the owner that is not deleted, whoever made it, each row with `class_id`, `region`, `created_at` and
  `hard_stop_at` when the service lists them (the same optional fields a `ControlPlane` `list` machine row now carries);
  `saved_states` is empty. The agent tool is the same mode: `chariox.machines.status` with no `allocation_ref`. Release stays
  with the owner's authority. The shape is pinned by the `machine_list_1017_shapes_and_hash` protocol test.

`machine-acquire-1014.json` and its SHA-256 test pin the shapes. The CLI verbs are `chariox machine options | acquire |
status | release`.

### One card per secret request — local 1016

`chariox.request_credential_secret` returns at once inside a running turn: `{interaction_id, registration_id,
credential_id, status: "pending"}`. The agent yields on the `registration_id`; the person's answer wakes it with
`{status, choice_id, reply: null, credential_id, stored}`, never the secret. The kernel stores the typed value in the
Vault entry the card names, before the card closes; a store the Vault refuses leaves the card open.

- One card per room, agent and Vault entry: asking again while its card is open returns the same ids with
  `deduplicated: true`. Only a settled ask (answered, cancelled, withdrawn) makes the next ask a new card.
- The agent withdraws its open request with `chariox.events.cancel_wake` and `wake_id` = `interaction_id`; the card closes
  on every client.
- The card has no deadline unless `prompt.timeout_sec` is set; the entry spec is stored with the card, so a kernel reload
  keeps it and a late answer still stores.
- `RuntimeInteraction.secret_request { credential, overwrite }` (additive; old clients ignore it) names the entry the
  card's secret input fills. A person answers it; an agent answering on their behalf is refused.
- Outside a running turn the call keeps its earlier blocking form.

`secret_card.rs` pins the card shape.
### Privileged run — local 1040 / peer 463
`OwnerVault` takes `{action: "run_privileged", id, argv, machine?, timeout_seconds?}` and answers
`{result: {action: "privileged_run", id, outcome}}`. The kernel runs `argv` as root with `sudo -S` as its own user,
outside the agent sandbox, typing the sudo password from the Vault entry `id` on sudo's stdin; the entry must be a
`Machine login` entry bound to this kernel (`use_binding.target: {kind: "machine_login", kernel_id: "<kernel id>"}`). `outcome` is `{status
(exited, timed_out, lost), exit_code?, stdout, stderr, machine, ran_as, truncated}` with the password read
`[vault:<id>]`. Only the owner's own client may send it; an agent uses the runtime tool `chariox.privileged.run`
with the same fields. Refusals name the next step (`wrong_password`, `not_in_sudoers`, `command_not_allowed`,
`needs_terminal`, `kernel_cannot_elevate`, `sudo_missing`, `timeout_missing`, `machine_unknown`, `entry_wrong_machine`;
for a leased agent, whose entry is read from its home kernel's Vault, `entry_not_in_home_vault`).
`fixtures/owner-vault-protocol.json` and its SHA-256 test pin the shapes.

### The person document — local 1026

The person document (themes, appearance, layout) has one copy on every client and on every kernel the person
owns; every write is one entry, merged by the engine in `apps/kernel/src/person_doc` and
`packages/kernel-client` (`person-doc*.ts`), which share `fixtures/person-doc/merge-vectors.json`.

`SyncPersonDoc{after, entries}` is one exchange in both directions. The client sends the entries this kernel has
not had from it and the newest kernel sequence it saw (`after`, 0 the first time); the kernel checks every entry
with the engine, merges them into its copy (a table of its durable store) and answers
`PersonDocSynced{entries, sequence}`: its entries with a sequence after `after`, less the ones the request
brought, and its newest sequence, the client's next `after`. The kernel numbers an entry with its own sequence
when the entry first changes its copy; an entry it already holds changes nothing and takes no sequence. The
client keeps one cursor per kernel; the kernel keeps nothing about clients. One refused entry refuses the
request, `person_doc_entry_refused`, naming each refused entry by its index, path and refusal code (`shape`,
`stamp`, `by`, `path`, `seen`, `value`), and nothing is stored. Only the kernel's owner may sync; anyone else,
including a Room collaborator over the relay, is answered `not_owner`, and the client stops syncing with that
kernel for the session.

The `person_doc` kernel resource (no params) is `{sequence, preview}`. `sequence` moves when the kernel stores a
new entry, and the client then syncs. `preview` is null, or the appearance an owner's agent shows on this kernel's
open clients: `{tokens, seconds, ends_at_ms, by}`, token values by the name an override gives them, painted over
the active theme and never written to the document. The kernel sends the resource again when `ends_at_ms` passes
(the same lease wake an unlocked Vault's status uses), and a client also drops a preview `seconds` after it came.
Only one preview is shown per kernel; a new one replaces it. The revision is the data's hash, as for every other
resource. `person-doc-1026.json` and its SHA-256 test pin the shapes, the agent tools' input schemas included.
Local 1026 also removes the unwired user config key `ui.theme`.

The kernel owner's agents change this kernel's copy with the runtime tools `chariox.appearance_schema`,
`chariox.appearance_read`, `chariox.appearance_set`, `chariox.appearance_preview`, `chariox.appearance_undo` and
`chariox.appearance_reset` (listed and answered only for an agent whose owner is the kernel's; anyone else's is
refused `not_owner`). Their entries are written `by` the agent's name and stamped by this copy's own replica id,
made once when its store is created. Token names, types and values are checked against
`fixtures/appearance/registry.json`, the copy of Cloud's token registry that Cloud's
`scripts/generate-appearance-registry.mjs` writes; its `value_checks` hold Cloud's verdicts, which the kernel's check
must give too. `set` takes `{tokens?, theme?, layout?}`: `theme` becomes `appearance.active`, `tokens` are
`appearance.overrides.<active>.<token>` (null clears one), `layout` sets fields of `layout.desktop` or
`layout.phone`; nothing is written when one value is refused. `undo` writes back, as new entries, the values the
agent's last change replaced (the kernel keeps each agent's last change in its durable store), skipping a path
someone changed since. `reset` is Reset look: the built-in default for `base` (light or dark; the active theme's
when omitted) becomes active and its overrides are cleared; the person's own themes stay.

### Person assets — local 1031

A theme's files are named in the person document by their content: an asset reference is
`{sha256, size, type}`, the lowercase hex sha256 of the bytes, the size in bytes (at least one) and the media type
(`image/…` or `font/…`). They sit at `themes.<id>.assets.tiles.<app>` (a reference),
`themes.<id>.assets.cursors.<role>` (`{file, hotspot: [x, y]}`) and `themes.<id>.assets.fonts.<name>`
(`{family, file, weight?}`), newest wins per path like every theme field, and in image tokens: a token value that is
a JSON object (`background-image`, `<prefix>background-image`, as a theme token or an override) is a reference.
The engine refuses a malformed one (`value`); it never checks sizes, so a merge never fails. The shared vectors
list, per merge case, the files its document refers to (`assets`).

A kernel keeps the person's files in a content-addressed store beside its durable state,
`person-assets/blobs/<aa>/<bb>/<sha256>` (the blob store the operational artifacts use), immutable. The limits are
checked where a file enters, never in a merge: a file is at most 64 MiB (`person_asset_too_large`, naming its
size) and all of them together at most 2 GiB (`person_assets_full`, naming the total held and the total the file
would make).

`ReadPersonAsset{sha256, offset}` answers `PersonAssetChunk{sha256, offset, data_base64, size, eof}`: up to 512 KiB
from `offset` (`person_asset_not_found` when the kernel does not hold the file). `WritePersonAsset{sha256, size,
offset, data_base64}` sends one chunk of at most 512 KiB (`person_asset_chunk_too_large`) and answers
`PersonAssetWritten{sha256, received, complete}`. Chunks continue at the bytes the kernel has of the upload
(`person-assets/partial/<sha256>`); several may be in flight, and one ahead waits up to 10 s for those before it,
then fails `person_asset_offset_mismatch`, naming the offset to continue at. A chunk the kernel already has changes
nothing and answers `received`, so a client resumes an interrupted upload by sending its first chunk again. When the
last chunk lands the kernel hashes the bytes; a file that does not hash to `sha256` is refused,
`person_asset_hash_mismatch`, and nothing of it is kept. A file already held answers `complete` at once. Both are
owner only, as `SyncPersonDoc` (`not_owner`, also at the Room collaborator gate); one encoded 512 KiB chunk (~699 KB
base64 plus envelope) fits under both the relay's 768 KiB small-request bound and its 1 MiB reply ceiling. `PersonDocSynced` carries `missing`: the sorted hashes of the files the
kernel's live entries refer to that it does not hold, which a client uploads from its own cache or first reads from
another kernel it is linked to.

The kernel sweeps its files at start and every 6 hours: a file no live entry has referred to for 30 days is
deleted, and so is an upload nobody continued for 30 days. A kept file's modification time is the last sweep that
saw it referred to (at first, its arrival). `person-assets-1031.json` and its SHA-256 test pin the shapes, limits
and error codes.

### Provider CLI updates — local 1040 / relay peer 463

A kernel reports the provider CLI installs it launches from, one row per install on its machine, and one row for
itself, with the newest official release of each. Nothing installs unless the person, or an agent with the
owner's authority (the owner's agents and approved external agents, `docs/KERNEL_ACCESS.md`), asks for it.

- `ListComponentUpdates { check_now }` answers `ComponentUpdates { entries }` at once. `check_now: true` also asks for a
  release check; requests coalesce (one check at a time, and an install checked by any kernel of the machine within the
  last minute is not checked again) and the check's result arrives as `component_updates_changed`. The kernel also
  checks at start and every six hours plus up to 30 minutes of jitter, skipping an install checked within the hour.
- `SkipComponentUpdate { install_id, expected_available_version }` answers `ComponentUpdates { entries }`. It hides that
  release of that install for every kernel serving it; a newer release shows again. An `expected_available_version` that
  is no longer the offered one answers the current rows unchanged; an `install_id` this kernel does not launch from
  fails with `component_install_not_served`.
- `ApplyComponentUpdate { install_id, expected_available_version }` answers `ComponentUpdates { entries }` at once, the
  row `applying`, and installs the release with the installer that owns the install; the outcome arrives as
  `component_updates_changed`. One update runs per install across the kernels of the machine: an Apply while one runs,
  an `expected_available_version` that is no longer the offered one, and a row without Update (`current`, `manual`)
  answer the current rows unchanged; an unknown `install_id` fails with `component_install_not_served`. "Update all" is
  one Apply per `available` or `failed` row.
- An entry is `{ install_id, machine_id, component_id, serving_kernel_ids, installed_version, available_version,
  install_method, status, manual_instruction, failure, last_checked_at_ms, revision }`. `component_id` is `chariox`
  (the kernel itself), `claude`, `codex`, `opencode` or `antigravity`; `install_method` is `npm`, `homebrew`,
  `standalone` or `unknown`. `status`:
  - `current`: nothing newer, including a skipped release, an unknown install and an install whose release is not newer
    (`available_version: null`);
  - `available`: Update is offered;
  - `manual`: a newer release only the person can install, so no Update; `manual_instruction` is what to run when one is
    known (`brew upgrade opencode`, `brew upgrade --cask codex`, `npm install -g @openai/codex@0.177.1` for an npm prefix
    another user owns), else null;
  - `applying`: the kernel is installing `available_version`;
  - `failed`: the last update did not install `available_version`; `failure` says why in one sentence for the person
    (`The update to 0.177.1 did not finish: Codex is on 0.170.0.`), never an installer log or a path. Update retries.
    The failure clears when the installed version changes.
  `failure` is null in every other status. `install_id` is an opaque digest of the machine and the install root (for
  `chariox`, of the machine and the kernel), never a path. `last_checked_at_ms` is the last successful release check; a
  failed check keeps it and the last answer and shows nothing. `revision` rises with every change of the install's
  shared record: a client that hears from several kernels of one machine keeps, per `machine_id` and `install_id`, the
  row with the highest revision.
- `component_updates_changed { entries }` carries this kernel's rows after a check, skip, list or update changed the
  records the kernels of the machine share. Only subscriptions of the kernel owner get it (local terminals and relay
  clients acting for the owner, in Room and Room list scope); a client lists once and then follows the event.

All three requests are the owner's: a Room collaborator's relay client, an access grant, a reach grant and an agent's
`chariox_kernel_request` (`/sudo`) are refused. Installs are found from files only: Homebrew `Cellar/<formula>/<version>`
or `Caskroom/<cask>/<version>` paths, the official npm package (`@anthropic-ai/claude-code`, `@openai/codex`,
`@opencode/cli`) that holds the launched executable or its platform package, and Claude's native
`claude/versions/<version>`; anything else is `unknown`. Releases come from the npm `latest` dist-tag (also for Claude's
native installer, whose default channel it is) and the Homebrew formula and cask API. Managed kernels report only their
own row: their release pins the provider versions.

Update runs the installer that owns the install, as a process of the kernel with the kernel user's `HOME`, a small
environment allow list (`PATH`, locale, `XDG_*`, proxy and CA variables; no provider credential), that `HOME` as
working directory and a 10-minute limit; its output goes to the kernel log only (redacted, last 4 KiB per stream):

- npm installs (global layout `<prefix>/lib/node_modules/<package>`, prefix owned by the kernel's user): `npm install
  --global --prefix <prefix> <package>@<version>`, with the npm beside the install (`<prefix>/bin/npm`) when there is
  one. Codex's own `codex update` is not used: it installs `latest` with whichever npm is first on `PATH`, which need not
  be the prefix the kernel launches from. A project-local npm layout is `manual` without a command.
- Claude's native installer: `<versions>/<installed> install <version>`, which installs the release the person saw;
  `claude update` would follow the channel in Claude's settings instead.
- Homebrew installs, OpenCode's and Antigravity's own installers and the kernel itself have no Update.

Afterwards the kernel reads the installed version from the install's files: at or above the expected release the row is
`current` (or `available` for a still newer one), otherwise `failed`. An update whose kernel stopped before recording its
end is settled the same way by the next operation of any kernel once 11 minutes have passed. Nothing restarts: running
agents and helpers keep the process they started (their files are replaced on disk), and new launches use the new
release.

`chariox` row: `installed_version` is the kernel's own version (the release it was built as), `install_method`
`unknown`, `status` `current`. No source of Chariox releases exists for a kernel to read, so it is never offered one; a
Setup-installed kernel is updated with `chariox-setup --upgrade --release-version <version>` outside the kernel.

## Assistants (local 1041, rows 1134 and 1162)

`docs/ASSISTANTS.md` is the design. One request keeps the person's assistants on a machine:
`Assistants { action: list | create | ensure_default | set_default | rename | delete, ... }`, answered by
`Assistants { result: { kind: listed | created | ensured | updated | deleted, ... } }`. Only the machine's owner, or an
agent acting as the owner (an assistant included, itself too), may send it (`assistant_refused` otherwise).
`ensure_default` is atomic: it returns the machine's default assistant, or makes one with the given choices and makes it
the default, so two clients sending a first prompt at once get the same assistant.

`AssistantView` names the assistant, its provider, model, account and effort, whether it is this machine's default and
since when (`default_since_ms`; the person's default is the newest across machines), the machine's name, its activity
(`idle | working | waiting`) and its `thread { session_id, agent_id }`. The thread is a hidden Room: prompt it and read
it with the Room requests (`AttachToSession`, `SubmitPrompt`, history). It never appears in Room lists; owner clients
see the machine's assistants in `RoomListSnapshot.assistants`, and a change to one changes the snapshot's versions, so
every client following the Room list hears of it. In that Room `SpawnAgent` and workflow creation are refused.

### Managed machine billed cost — local 1041

`ControlPlaneResponse::Machine` and `ControlPlaneMachineRow` carry optional `billed_cost`:
`{amount_micros, currency, measurement, final}` (`MachineBilledCost`, strict `deny_unknown_fields`), reporting what a
managed machine rental has cost so far (`final: false`) or its final settled cost (`final: true`) in the account's
currency (millionths), matching Spend per day (`accountUsage`). `chariox.machines.status` and `chariox machine status`
preserve `billed_cost` for both live and released (`state: "deleted"`) allocations.

Minimum-client decision: no client minimum-version bump is required. `billed_cost` is optional and Cloud gates it on
`relayTargetLocalDaemonProtocolVersion >= 1041` (`kernelReadsBilledCost`), so kernels below 1041 (`deny_unknown_fields`)
never receive the field. `machine-billed-cost-1041.json` and its SHA-256 test pin the shapes.

### Covered kernels in access status — local 1041 / relay peer 464

When `GetKernelAccessStatus` (or a `--no-wait` `RequestKernelAccess`) answers `state: "granted"`,
`KernelAccessStatus.kernels` lists the kernels this grant or owner-agent reach already covers:
`{ kernel_id, name, reason, via?, status? }` for this local kernel plus every active owner, rented or paired kernel
currently reachable through the kernel gateway (omitting duplicate entries for this kernel and excluding revoked
`unpaired` pairings). When `state` is
`not_requested`, `pending` or `ended`, `kernels` is omitted so uncovered callers learn nothing about kernel
inventory. Sending `RequestKernelAccess` from an already-covered grant or owner-agent reach—whether locally
(`kernel` absent) or naming a covered kernel (`kernel` matching this kernel or a non-`unpaired` gateway kernel by
`kernel_id`, `name` or `machine_alias`)—returns `kernel_access_already_granted` without raising an approval card.

### Headless Archived Rooms — local 1041

Local 1041 adds headless archived Room listing and restoration (row 1144):

- `ListArchivedSessions` (`{"ListArchivedSessions": null}`) → `ArchivedSessionsListed { sessions: ArchivedSessionSummary[] }`:
  lists the caller's ended, non-hidden Rooms whose Project is not archived, newest archive first (`id`, optional `alias`,
  `project_id`, optional `archived_at_ms`).
- `RestoreSession { session_id }` → `SessionRestored { session }`: restores an ended Room owned by the caller with its
  saved agents when its Project is not archived (a Room of an archived Project comes back with `RestoreProject` instead).
- Kernel resource `archived_rooms` (`params: {}`) pushes `{"rooms": ArchivedSessionSummary[]}` whenever a Room or Project
  is ended, archived, restored, or deleted.
- Room command `archived-rooms list|restore ['{"session_id":…,"machine":…}']`, found through `chariox.commands.search`/`docs`
  and run with `chariox.room.run_command` (not a listed tool), executes `ListArchivedSessions` and `RestoreSession`
  through the same owner-agent request path.
- `archived-rooms-1041.json` pins the request and summary shapes (`archived_rooms_1041_snapshot_and_hash`).
### Local protocol 1041: `ExecOutcome::TimedOut.phase`

Local protocol 1041 adds an optional `phase` field (`admission_wait`, `spawning`, `running`, `output_drain`, `cleanup`)
to `RunCommand` `exec_output` outcomes of kind `timed_out` so callers see which execution phase the command was stuck in
when its deadline elapsed. Client minimum version is unchanged: older clients ignore the additive field and newer
clients fall back when talking to kernels below 1041. `exec-timeout-phase-1041.json` and `exec_timeout_phase.rs` pin
the populated wire shape.

### A video below the page on the phone's own screen — local 1067, row 1363

A phone that shows its own Browser decodes and paints every picture of a video twice: Chromium in the Browser, then the
page that mirrors it. With this request the page gives one video region's pictures away: Chariox hands them straight to
the screen program, which draws them *below* the page and leaves out the page's pixels of one agreed colour (`#020102`)
inside that place. The page paints that colour over the video (the hole) and decodes nothing meanwhile.

- `KernelBrowser` `{op: "display_film", subscription_id, generation, spot?}` for a `region` display of the caller.
  `spot` is `{place: [left, top, width, height], view: [width, height]}`: the hole in CSS px of the whole page of the
  window, and that page's size. The page must fill the screen; Chariox rounds the place outwards.
- With `spot`: `{film: true}` once the film's first picture is on its way to the screen, so the page opens its hole over a
  film that is there. Again with a `spot` it moves the film, or with the same one only asks; the answer adds `pictures`,
  how many it showed since. `{film: false, refused}` is an answer, not an error: `not_this_screen` (another device, a
  locked phone, no single screen program), `no_native_region`, `unsupported` (the screen program cannot do it),
  `not_now` (a protected field, a page that is not still, a covered Tab) or what the screen said.
- A picture is copied once inside Chariox: the Browser's X server writes it straight into the memory the screen program
  shows (MIT-SHM 1.2, `libX11-xcb.so.1` and `libxcb-shm.so.0`). Where that is missing the picture worker copies it, as it
  does for the short time in which the encoded stream still runs beside the film.
- One picture waits in reserve while the screen still draws the one before, so two pictures within one turn of the screen
  take two turns instead of one being lost. A picture is at most one turn later for it, and a waiting one is dropped with
  the film.
- Without `spot`: the page wants its own pictures. The first one starts the encoded stream again and leaves the film for
  at most 2.5 s; the page closes its hole over its first own picture and sends the second one, which ends the film.
- While the film shows, the display's encoded stream rests and still counts as watched. Whatever ends the film starts the
  stream again. An encoded picture that reaches the page while its hole is open therefore says that the film ended.
- The client never names the screen. Chariox does, only for a request from the page on this device's own unlocked
  screen, and takes every film off the screen when it locks. The film lies on the lowest layer: the lock screen, an
  incoming call, menus and every card of Chariox lie above it whatever the page does. It shows only while the Browser's
  host renews its permission (300 ms), under the rules of a direct display lease: a protected field, a navigation or a
  scroll takes it away before the next picture. When the host
  is only late, the last permitted picture stands still for at most 0.7 s more and nothing new is shown.
- Kernels that can do this advertise the capability `display_film_v1`. Agents and guests cannot send the request.

Focused checks: `cargo test -p chariox-kernel --lib row1363`, `cargo test -p chariox-kernel-display --features
native-display below`, `kernel-browser-film-below.test.mjs`, `browser-mirror2-film-below.test.ts` and
`browser-mirror2-film-hole.browser-test.mjs`, and `native-capture-film.test.mjs` for the one copy.


### Agent file-request cards and OpenCode forms (protocol 1112 / relay peer 483)

- `RuntimeInteraction` gains optional `file_request: { multiple?: boolean, accept?: string[] }` for agent `request_popup` cards asking the person for one or more files. Each `accept` entry is validated when the agent asks and must be `*/*`, a file extension (`.ext`), a MIME wildcard (`type/*`), or a MIME type (`type/subtype`).
- `RespondToInteraction` gains optional `files: [{ name, contents_base64, mime_type? }]` (valid only with `choice_id: "files"` on an active card with `file_request`). The kernel enforces file count (`1..=8`, or `1` when `!multiple`), safe filenames (`1..=255` bytes, no `.`, `..`, `/`, `\`, or control chars), optional `accept` matching, base64 decoding, and `512 KiB` per-file/total caps, then writes `0600` private copies inside per-delivery `0700` subdirectories of the agent's inline attachment root and returns `files: [{ name, path, bytes, mime_type? }]` to the agent.
- `RelayPeerResponse::NativeInteractionResolved` (`ProviderNativeInteractionResolution`) gains optional `files: InteractionFileReply[]` (peer protocol 483) so a home kernel carries validated file payloads back over the encrypted peer link and the worker kernel running a leased agent materializes the private `0600` copies locally.
- OpenCode v2 `form.created` events bridge into kernel `Question` cards (or `card_action` when `custom: false` with preset choices), routing native window `POST /api/session/:id/form/:formId/reply` through `RespondToInteraction` and withdrawing the card cleanly if OpenCode settles or cancels the form elsewhere.
