<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Sudo windows (protocol 974)

Row 405: the owner's agents no longer need `/sudo`. They act with the owner's authority on all the
owner's kernels, except payments and secrets (`docs/KERNEL_ACCESS.md`, "The owner's agents act as
the owner"). A window below still binds an agent's work and attribution; it adds no authority beyond
the owner's, and it never covers payments or secrets.

MP-08 / MP-10 / MP-11 A04. In a Chariox terminal, focus a local regular agent
and enter `/sudo <prompt>`. Every connected host terminal receives one passkey
popup naming the agent, the full prompt, its attachments (a note shows its
text) and the window; guests cannot answer it. Press Tab to choose 1 hour (default), 2, 4 or 8 hours, then enter the
passkey. The critical-approval remember window never satisfies sudo. Never type
a passkey into an agent transcript, provider prompt or shell command.

The window starts at that fresh verification and covers only the work the
owner authorized. This is the prompt's durable
task: the agent keeps `chariox_kernel_request` across its yields, waits and
kernel-correlated continuations (delegate, workflow or watcher results, owner
resume, corrections, the expiry re-evaluation). Without durable tasks the
window covers the first turn only. Each privileged call still needs a running
turn of that work bound to the live window; the kernel rechecks before effects.

While the work is open the agent is held for it (the causal fence). Unrelated
prompts, peer messages and other inbox events never steer or enter the
elevated context: they stay queued with a visible "Deferred" notice and run as
distinct regular turns once the work ends, the window expires or it is revoked.
Spawned, forked and workflow agents never inherit the window.

If a warm provider must relaunch to discover the sudo tool, it has 60 seconds
from reload to become ready, including its launch delay. A failed or stalled
relaunch returns a typed kernel-access error saying "provider relaunch failed",
ends the window as `refused_or_cancelled` and releases the held work. Retry
`/sudo` after the provider is available; the failed request leaves no elevation.

A native provider may be idle while its catalog operation lane is still busy.
The first sudo turn waits for the refresh to complete, keeping its work hold.
The 60-second budget counts only idle refresh attempts, including deferred
retries. Ordinary work resets it. A locked Chariox vault is unlocked before
the budget starts, so its passphrase and duration popups never count; they
keep their own expiry, and a window revoked meanwhile closes them. Each retry
re-checks the vault, so a relock between retries prompts again and pauses
the budget until answered. Budget
exhaustion, a refresh failure or an unanswered vault popup returns a typed
kernel-access error saying "provider catalog refresh failed", ends the window
as `refused_or_cancelled` and releases the held work.

MP-08 / MP-10 / MP-11 S02: the initial owner sheet authorizes routine work
inside the task's session for the chosen window: session state, agent inventory,
session naming and directly-created agent naming/removal; public provider catalogs
and its current provider run; reading and committing/pushing changes in the
session workspace. These operations
reuse task consent, including changed parameters, with no additional popup.
Every use still checks the live task, run, creator rules and original deadline.
`FocusAgent` and `CycleAgentFocus` need no sudo: an agent of the owner changes the
focus unless a guest wrote in its turn (`docs/KERNEL_ACCESS.md`), under sudo too.
Watched commands, provider command/file/tool permission gates and workspace
live-sync mutations reuse this task consent, including Required-mode runs.
The provider sandbox and live-sync filesystem fences still apply. A worker
checks its exact leased prompt against the home window on every watched-command
admission and again before launch; its cached fence alone grants nothing.
Provider permissions allow only that operation once, never a provider-wide
session grant. Startup workspace trust is never reused: the kernel trusts the
agent's own workspace before Claude starts, and any other folder asks the owner.
Global extension registration reuses consent only for source inside this
workspace; outside source roots still ask, and App sandboxing stays in force.
A live window covers every typed kernel request the owner has not reserved for
themselves (see the refused list below), in any session or workspace of this
kernel, with no further passkey. The window ends at the earlier of its monotonic
deadline and the expiry clients display, so a host that slept past the expiry
does not extend it. Extend renews only time. Destructive agent/workflow operations retain the immutable direct-creator
fences even under sudo. Raw credential values and full kernel configuration
are unavailable to this bridge.

Every attached terminal shows a sudo row with the remaining time, the absolute
expiry and `[Extend]` / `[Revoke]`; the row reads the kernel's deadline from the
session snapshot, so reconnecting terminals show the same window. The terminal
runs with the mouse off by default, so `F9` (fn+F9 on Mac) moves the keyboard
into the row: Left/Right pick Extend or Revoke, Up/Down pick the window, Enter
runs it and Esc gives the keyboard back.

- `/sudo status` lists live windows; `/sudo extend [sudo:<id>]` opens one fresh
  passkey popup for the same work and sets the expiry to the verification time plus the chosen
  duration (never banked time); `/sudo revoke [sudo:<id>]` ends it and
  interrupts its running turn. `/kernel access list|revoke` still work.
- At 10 minutes left the kernel warns every terminal once per window revision;
  an extension resets the warning.
- On expiry the window ends, its running turn continues as regular work, a
  waiting task receives a regular re-evaluation event through the wake inbox,
  and the deferred work runs. Enter `/sudo` again to re-elevate.
- Restart, passkey rotation, revoke, session end, agent removal or a placement
  change end the window (fail closed). After a restart a notice says so and
  open work continues regularly until the owner reauthorizes.

Each window's timer proves it is live: the scheduled task records its own
revision, and the kernel pump (the dead-man) enforces any warning or expiry the
timer misses and alerts every terminal instead of staying silent. Failed warning receipts and waiting-work expiry wakes are retried; restart replay restores an undelivered expiry wake without restoring elevation. Authority
never depends on a timer: every use compares the monotonic deadline, so neither
a late timer nor a wall-clock change can extend a window.

Sudo never answers arbitrary interactions: `RespondToInteraction` is refused to
`chariox_kernel_request` and to every kernel-agent caller, and the legacy
`chariox.meta.resolve_runtime_interaction` tool is removed. Covered provider tool permission gates consume task consent before registering
an interaction. Owners answer approvals in their terminal. Sudo also cannot mint access or sudo, answer
credential-entry prompts, export secret values, change the passkey or
configure kernel access, pairing or relay identity. Like any agent of the owner, it can
sign the device in to or out of Cloud.

`chariox access list` prints a JSON object with `grants` and `sudo_turns`
arrays (each sudo entry is a window). `kernel_access.sudo` records requested,
authorized, started, timer_armed, warning, extension_requested, extended and the
end reason (expired, work_ended, explicit_revoke, restart_dropped, …). Receipts
contain no passkey.

Provider discovery advertises `chariox_kernel_request` before the first turn so
official harnesses can cache its interface; each call still needs live authority.
Its `request` argument is one serialized
`LocalDaemonRequest`, for example:

```json
{"request":{"ListSessions":null}}
```

A `/sudo` window never reaches another kernel, a subtree or a peer: the agent reach passthrough
is retired (`docs/KERNEL_ACCESS.md`, agent reach).

External agents holding a process-bound local-kernel grant can request a window
over that kernel's Unix socket. That window is one turn on that kernel: it does
not reach other machines, and a request with `--kernel` is refused:

```sh
chariox sudo request --agent <agent-id> --prompt "<full prompt>" [--socket /absolute/kernel.sock]
```

The host's popup names the grant holder's OS executable and PID, the target
agent and session, and the full requester-supplied prompt. Only the host's
terminals can answer it; the external client never sends or receives the
passkey. TCP, relay, ungranted peers are refused, and the window ends when the requester's grant ends. Shell CLI
calls use the tracked provider's OS process tree. For a spawn launcher, the
kernel also records the unique OS-verified endpoint server in that tree before
prompt dispatch. Only descendants born after the current elevated turn binds
are admitted below that server; other pre-turn children receive no exemption.
A descendant retained from an
earlier turn has no authority in a later turn. Sudo Unix terminal subscriptions are
limited to the window session and owner attachments; ordinary external grants
can subscribe across their local kernel. Leased sudo execution
remains a separate leg.

A leased agent (running on a worker kernel) is elevated by its home kernel only
(MP-08/MP-09/MP-10/MP-11 A10). The window is bound to the agent's execution
lease; any other placement ends it. Before each elevated leased turn, and on
Extend and at the end, the home sends the worker `UpdateLeasedSudo` (relay
peer protocol) naming the exact leased home prompt, the window revision and
the time left. The worker lists `chariox_kernel_request` only for that turn
and forwards every call home, where the same window, turn and lease are checked
again before any effect; the worker fence can only narrow authority. Other
leased agents on the worker, including ones the elevated agent delegates to,
never see the tool. The fence lives in worker memory: a worker restart drops it,
and the next renewal for that window ends it at home (`worker_restarted`).
A worker that cannot take `UpdateLeasedSudo` is refused, `/sudo` entered on a worker
for a leased backing agent is refused, and shell CLI elevation stays local-only.

Forgetting a machine (`/machine forget`) revokes its trust (G06). Every leased
agent on it loses its window with outcome `machine_forgotten`, its running turn
ends failed with the reason (the task waits for the owner to resume or cancel
it), a notice tells every terminal, and the worker is told to release the lease.
Later forwarded calls and prompt dispatches through that lease are refused with
the same reason ("machine ... was forgotten by the owner"); approving the machine
again and rebinding the agent is the way back.

## Vault generation and protected login (A06)

MP-08 / MP-10 / MP-11 A06. During a live window the agent also sees
`chariox.vault.generate`: it supplies a `request_id`, the site `origin`
(`https`, or `http` on loopback) and an optional description, length (16-128,
default 24) and symbol choice. The kernel CSPRNG creates a password and writes
it straight into the owner's Vault, bound to that site's `host[:port]` and to
browser input only. The result is `{credential_id, origin, created}`; the value
never enters the tool call, result, transcript, events or logs. Retrying the same
`request_id` returns the same committed handle (`created: false`), never a new
value, and cannot rebind it to another site. With `trigger_id` the stored value is
the local address of that HTTP trigger with a new key, for an agent that enters it
elsewhere without seeing it; the old address stops working. Ordinary agents cannot generate
credentials; the former `chariox.create_generated_credential` tool is removed.

To log in, the elevated agent uses `chariox.kernel_browser_paste_secret` on a
tab of its retained browser grant without needing focus, then clicks the
observed submit button with ordinary input. The kernel fills the field; the
model never types a password. Before inserting, the kernel rechecks after
the Vault unlock wait: the same window is still live, the target document and
password field are unchanged, the credential is allowed for the document's
host, a generated handle belongs to this session, and the observation
protection did not change meanwhile. An elevated fill also requires a
credential bound to its site. Ending the window withdraws a pending unlock
prompt. Focused (human-approved) fills keep working without sudo.

## Vault capture and use by command and file (VAUDIT S2, S4)

MP-08 / MP-09 / MP-10 / MP-11. Ordinary live agents have two command tools; no sudo or mandate is required.
Both run argv (no shell) in the agent's workspace on the watched-process
launch path (managed isolation, the agent's resource domain, its own process
session, settled at kernel shutdown) and wait for the command, 120 s by
default and at most 240 s, after which it is stopped.

- `chariox.vault.capture_command {request_id, argv, cwd?, host, origin?, env?: {NAME: credential_id}, use_binding, label?,
  extract?, timeout_seconds?}` stores a secret the command prints into the
  owner's Vault: the whole trimmed stdout, a JSON Pointer into stdout JSON, or
  a regex group. The required typed binding declares one environment name plus origin,
  stdin origin, or canonical absolute workspace file path, and records `created_by_kind = vault_capture` with the session,
  agent and provider run. The result is `{credential_id, label, host, length,
  created}`; stdout never leaves the kernel, and a failure says what went
  wrong ("nothing was stored") with at most a sanitized stderr tail. `origin` and `env` run the
  command with existing Vault entries (an API token a setup command needs), checked as in
  `use_env` before anything is unlocked or run; their values are masked in that stderr tail, so a
  command that needs a token and prints a new secret is captured in one step with no file. The same
  `request_id` returns the committed handle without running the command again.
- `chariox.vault.use_env {argv, origin, cwd?, env?: {NAME: credential_id}, stdin?,
  timeout_seconds?}` injects `env` credentials into the command's environment
  (added after isolation, never as arguments) and/or writes one to its stdin.
  It returns `{status, exit_code, stdout, stderr, truncated}`; in this
  command's output every injected value reads `[vault:<credential_id>]`. Later
  reads elsewhere are not scrubbed: what the agent does with the command's
  effects is its own action. Uses depend on the declared destination, not the
  creating session.

- `chariox.privileged.run {argv, credential_id, machine?, timeout_seconds?}` is not a sudo window: the
  kernel runs one command as root with `sudo -S -k -p '' -- sh -c 'exec "$@" </dev/null' sh <timeout> -k 3 <seconds> <argv>` as its own user, outside
  the agent's sandbox (the sandbox's no-new-privileges flag stops sudo for every agent command, and stays),
  and types the sudo password from the Vault entry `credential_id` on sudo's stdin only: never argv,
  environment or a file. The entry is the owner's: a `Machine login` entry (`{kind: "machine_login", kernel_id}`)
  bound to this kernel's id (a refusal names `Machine login` and this kernel id), so a password only
  works for sudo on its own machine and is refused by `use_env`, HTTP, browser, `write_file` and `copy_for_use`; each use is a Vault Activity line. The owner's agents may use it by default;
  the entry is the person-held part. It returns `{status, exit_code, stdout, stderr, machine, ran_as,
  truncated}` with the password read `[vault:<credential_id>]`; sudo's own refusals come back as
  `wrong_password`, `not_in_sudoers`, `command_not_allowed`, `needs_terminal`, `kernel_cannot_elevate`,
  `sudo_missing`, `timeout_missing` (no `timeout`, or `gtimeout` of Homebrew coreutils, found before the password is read), `machine_unknown`, `entry_wrong_machine` or `entry_not_in_home_vault`, each with the next step. The owner runs the
  same command with `OwnerVault` `run_privileged {id, argv, machine?, timeout_seconds?}`
  (`chariox request`). A program that runs as root can still read the kernel's own memory: the
  guarantee is that no Chariox surface shows the password to the model.
  A leased agent runs the command on its worker machine, and its Vault is its home kernel's: the
  entry is one the owner makes in the home Vault with the worker's origin, read through the home
  for each run. The worker's own Vault is never searched for a leased agent. An entry the home
  Vault lacks is refused with `entry_not_in_home_vault` before sudo starts: it names the home
  kernel, the origin for that entry and, when the worker homes Rooms, a Room homed there, whose
  agents use the worker's own Vault. It does not say what the worker's Vault holds.

The same operation is available from an agent shell or the owner's CLI:

```sh
chariox privileged run --entry "sudo of this machine" -- whoami
```

`--entry` accepts an exact Vault id or a unique entry name. Optional `--machine`
selects `this` or this kernel's id; another kernel is refused. `--timeout` is
1–240 seconds (120 by default). Arguments after `--` are passed unchanged,
without a shell. The command prints the masked outcome as JSON and returns the
command's exit code. A shell of a live provider run keeps that agent's Vault
checks and Activity attribution; an owner's local client keeps owner attribution.
It never accepts a password argument. Other Vault menu operations remain
owner-only. An uncertain result is never retried automatically; check the
command's effects before deciding whether to run it again.

Two file tools complete the set:

- `chariox.vault.capture_file {request_id, path, host, use_binding, label?, extract?,
  replace_with_handle?}` stores a secret a tool already wrote into a workspace
  file (`.env.local`, a downloaded key; at most 1 MiB) with the same
  extraction (`whole`, JSON Pointer, regex group). With `replace_with_handle`
  the value in the file becomes `${chariox:<credential_id>}`.
- `chariox.vault.write_file {path, template, values: {NAME: credential_id},
  mode?}` writes a workspace file (atomically, mode `600` by default) with
  every `{{NAME}}` replaced by its Vault value and returns only the path, size
  and placeholder names. The agent's own later read of that file is its own
  action and is not scrubbed.
- `chariox.vault.copy_for_use {request_id, from, use_binding, label?}` copies the value of
  one entry into a NEW entry for one other declared use, inside the Vault, and returns only
  the new `credential_id`. `use_binding.target` may also be `{kind: "site", origin}` (an
  `https` origin): the copy then sends `Authorization: Bearer <value>` to exactly that
  origin, for `chariox.http_request_with_credential` and for an App account (see
  `APPS_V2_CONTRACTS.md` §10). Payment cards, TOTP seeds, backup codes and Machine login entries cannot be
  copied. A retry with the same `request_id` returns the same entry.
- `vault uses <add|remove> '{"credential_id":"...","target":{...}}'` via `chariox.room.run_command` (discoverable through `chariox.commands.docs`) adds or removes one
  bound use on an existing ordinary Vault secret in place (`site` for browser fill,
  `http_header` `{origin, name?, value?}` defaulting to `Authorization: Bearer ${secret}` for
  `chariox.http_request_with_credential` and App accounts, `command_environment`,
  `command_stdin`, or canonical workspace `file`), so a key is saved once and rotated in one
  place instead of copied into a second entry. Each use stays bound to its own channel and
  destination; payment cards, TOTP seeds, backup codes and WebAuthn entries cannot list
  additional uses, and an entry keeps at least one use. Never returns the value; records
  encrypted Vault Activity. The owner performs the same in-place updates through
  `OwnerVault` (`add_use`, `remove_use`, or `extra_targets` on `create`/`generate`/`update`).
- `chariox.vault.remove_capture {credential_id}` removes a capture the same agent made in
  the same session (for example a label captured by mistake) and stops masking its value
  in observations. The result names the removed entry (`credential_id`, `label`, `length`);
  the value is never returned and no person approves it. Entries of the owner, of another
  agent and generated entries are refused. A person removes any entry in the Vault window.

Capture source does not determine destination: each entry grants only the use
and injection selected by its binding. A retry must preserve that binding.
Unbound entries are refused; capture them again for an exact destination.
Payment cards retain one owner interaction per payment, including under sudo.
Its Allow always needs the typed Vault passphrase (the Chariox passkey) from a
Chariox terminal: a remember window, an unlocked Vault or a sudo window never
stands in for it, and a payment answer never starts a remember window. The
decision is a card in the asking agent's pane and a passkey popup on every
terminal of the Room's owner, both for as long as the card waits (24 hours at
most); the agent's fill returns at once and the agent keeps working until the
answer reaches its inbox. What a card approves lives only in kernel memory, so
a card still waiting when the kernel restarts is withdrawn and the agent's
inbox says to fill again to ask again.
Browser captures similarly declare at most one exact destination origin, and
issuer-free auth.md credentials bind to the issued resource origin.

Run `scripts/kernel-access-sudo-drill.sh` on the Linux builder for the source
regression drill; real acceptance uses the built TUI, kernel and an official
provider (see the lane evidence).

MP-08 / MP-10 / MP-11: the shared router also filters every response to a
local grant or sudo MCP caller. Credential read and mutation replies redact
literal injection values. Raw MCP/connector configuration, native login
output/codes, pairing/Cloud admission credentials and enrollment callbacks
are withheld; inspect those through the host terminal. An operation can complete
while its reply is withheld; check host-terminal state before retrying. An executor
failure keeps its code, retry flag and the kernel's own words, so the caller and the owner
can act on the reason; only secret-shaped text is cut out of the message.
This preserves normal workspace/history authority and is not a file sandbox.

## MP-08 / MP-10 / MP-11: remembered proof across clients

The kernel owns the critical-approval remember window for an owner. A new web
client or TUI may approve an ordinary critical decision without retyping a
passkey while that window is live. The client sends the owner's chosen answer
without proof first. Only a kernel `PASSKEY_REQUIRED` response opens trusted
passkey entry. An empty field in an already-open ordinary approval popup also
asks the kernel to check its window; no client-local timer decides permission.
New sudo windows, access grants, lifetime extensions and every card payment
still need fresh proof.
Remembering proof never chooses an action or grants a new sudo task.

Required live drill `kernel-access-meta/KA-REMEMBER-WEB-TUI`: use a lane-owned
identity, the real hosted web and TUI, and an ordinary critical action. Open a
five-minute remember window in web, approve another action in a fresh TUI with
no extra passkey entry, then repeat with TUI opening the window and a fresh web
client approving. Cover web DPR1 and DPR2. Verify that expiry or passkey rotation
makes the next proof-free answer require trusted entry and leaves the decision
pending. Verify fresh sudo and access/extension decisions still need proof.
Record baseline failure, fixed behavior, recordings and exact source identities.
Source and component tests alone do not accept this row.

## MP-08 / MP-10 / MP-11: legacy sudo disclosure

Required scenario `kernel-sudo/LEGACY-DISCLOSURE`: before approval, a browser
that consumes only the popup title and message must still display the target
agent, session and complete task. The message is a compatibility fallback;
structured clients also receive `sudo_request`. The full task must survive
beyond the structured summary's 160-character limit. Verify both DPR1 and DPR2
through the hosted relay, refuse the request and confirm no task runs. The
baseline must show the missing disclosure with approval still enabled.

## MP-08 / MP-10 / MP-11: task consent drill (S02)

Required live scenario `kernel-sudo/S02`: use a lane-created identity, the real
built web and TUI, hosted WSS and an official provider. Approve one `/sudo`
task to rename its own session three times. All three exact typed operations,
including their different alias parameters, must complete with zero additional
permission prompts. A rename of another session must also complete without a
prompt. Capture both clients at
DPR1 and DPR2 and record source/binary identities, the resolved provider model,
all consent counts and cleanup. The baseline must show the repeated prompt.
This session-resource drill does not establish unclassified host-operation,
provider-native tool approval, managed-worker, or full MP-11 acceptance.

MP-08 / MP-10 / MP-11 S02 room-admission regression: run the session-resource
scenario with room agent tools enabled. The consent sheet must not promise
provider-controlled focus. Through the authenticated `chariox_kernel_request`
path, both `FocusAgent` and `CycleAgentFocus` must fail promptly without a
popup or a focus change; all three covered session renames must still succeed.

## MP-08 / MP-10 / MP-11: task operation acceptance (S02, S08–S18)

Each row needs a fail-first drill against the base and the final built kernel,
real clients and official provider harness. Source regressions supplement it.

- S02: one approved task, three changed workspace-query parameters and provider
  metadata operations; no added sheet, in the task's session or any other.
- S08: Required-mode watched command runs under the approved task without
  changing permanent permissions; no-sudo still refuses or asks.
- S09: Claude and native harness watched commands reuse task consent, while
  process ownership, argv/cwd and current-prompt checks remain enforced.
- S10: the same watched command on a leased worker asks no extra permission;
  revoke, expiry, replacement prompt/lease and lost home proof prevent launch.
- S11: Codex v2 and legacy command/file approval replies accept once, with no
  second interaction, only for the same task origin. Read-only denial remains.
- S13: OpenCode permission reuses consent; unfenced live-sync writes still deny.
- S14: Claude print-mode permission_prompt reuses consent for the same task.
- S15: Claude native hook and rendered permission selectors do the same.
- S16: Claude startup workspace trust for a folder other than the agent's own
  asks the owner, sudo window or not.
- S17: Required-mode live-sync mutations reuse consent; identity, path and
  filesystem fences remain. Explicit denial and an ended task grant nothing.
- S18: workspace-sourced extension registration reuses consent; another source
  root or unspecified inline source still needs the ordinary registration sheet.

For each of Codex gpt-6-luna low, OpenCode opencode/glm-5.3-flash and Claude
claude-haiku-5-5, preapprove one task with /sudo, run a watched command and a
native provider tool approval, and require zero further prompts and real
outputs. A control without /sudo must still ask. Record the resolved model,
turn count, screenshots/video at DPR1/DPR2, prompt count and exact source/binary
identities. No provider-wide approval cache or automatic interaction-answer API
is introduced. Missing actual passwords, passkeys/codes, first account linking,
identity choice, takeover, expiry/revoke and once-only effects keep
their normal boundaries.
