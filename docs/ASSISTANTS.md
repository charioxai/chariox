<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Assistants

Rows 1134 (machine software), 1135 (desktop web), 1136 (phone). Landing 21. Design: Miguel, 2026-12-14.

An assistant is a long-lived helper the person talks to instead of watching agents. It sits above Rooms: it reaches every
machine, Room and agent of the person, prompts any agent, creates Rooms and agents, and uses the person's Apps, browser
and services. It is hosted on one machine and works like a Chariox client, with the authority the person's own agents
already have as external agents. This note fixes the shape the kernel, the desktop web and the phone build on.

## The entity

`Assistant` is a kernel record on the machine that hosts it:

| Field | Meaning |
| --- | --- |
| `assistant_id` | `assistant-<32 hex>`, stable across restarts |
| `name` | the person's name for it (default "Assistant", then "Assistant 2", ...) |
| `provider`, `model`, `account_profile`, `effort` | the composer choices it was created with; everything else is default |
| `is_default`, `default_since_ms` | whether it is this machine's default, and since when |
| `thread` | `{ session_id, agent_id }` of its thread, see Hosting |
| `created_at_ms` | |

The person's default assistant is the one with the newest `default_since_ms` among the machines a client sees that is
strictly newer than the newest `assistant_default_cleared_at_ms` across those machines; while the machine holding the
newest decision (either a chosen default or a clear) is away for a short time (`DEFAULT_ASSISTANT_AWAY_GRACE_MS`, 5 min),
the client keeps that decision instead of jumping to an older mark on another machine. Making an assistant the default
stamps it on its own machine (strictly past any newer clear or default timestamp the client saw, via `after_ms`) and clears
the flag of the person's other assistants there; clearing the default (`clear_default`) removes the mark without promoting
another assistant and durably records a per-person `assistant_default_cleared_at_ms` on that machine (independent of any
assistant Room, so deleting the cleared assistant keeps the clear). When two machines are seen together by a client after a
clear, the client propagates the clear timestamp (`sync_cleared_at_ms`) to the older machine so it no longer depends on the
clearing machine staying online. If a cleared machine stays away past the grace window without ever being seen alongside an
offline machine that still holds an older mark, a client seeing only that older machine sees its older mark until the two
are seen together; nothing is written to other machines by a kernel, so no machine depends on another (AGENTS.md rule 8).
When a machine's account changes, each person keeps a default of their own: one whose thread they can prompt. The list
names every assistant of the machine and marks only the caller's default. Creating an assistant alone never moves that
mark. When the marked assistant is deleted, the first remaining visible assistant fills in with time zero (or one past an
earlier local clear) so an explicit choice on another machine wins. Hiding the default preserves its mark so that showing
it again restores that choice.

## Hosting: one machine, one hidden thread

An assistant's thread is a hidden Room of kind `assistant` with exactly one root agent. The hidden Room is the host, not a
Room the person sees: it never appears in Room lists, and it reuses what a Room agent already has: provider launch,
transcript and history, prompt queue, attachments for clients, restart recovery, durable wakes and the provider's
conversation resume.

- Working folder: `$CHARIOX_HOME/assistants/<assistant_id>/`, its own, outside the kernel's secret folders
  (ARCHITECTURE.md 3.6.2 applies unchanged: it is confined like every agent process).
- Provider permission prompts are off: permission `yolo`, mode `build`.
- It can start helpers with `chariox.agents.run` and collect their answers in the same call. Helpers share the hidden
  Room. Only the root gets assistant instructions and authority. The Room refuses additional roots, workflows,
  worktree/slice placement, App bindings and invites.
- To adopt an existing lane, use `SetAgentParent` with the lane's Room and agent IDs and the assistant's thread agent
  ID as parent. The lane stays visible in its Room and keeps its running turn. Its answers reach the assistant through
  `child_finished`. Set the parent to null to release the lane.
- It survives a machine restart because its Room, agent and prompt state are durable like any Room's.
- Its thread's agent goes by the assistant's name (kept in step on rename), so whatever names an agent (the on-screen
  pointer, "<name> is using your screen", cards) names the assistant.

## Authority: the external-agent path, nothing parallel

An assistant acts as the person through the same path the person's own agents use as external agents
(KERNEL_ACCESS.md "The owner's agents act as the owner", row 405: `reach:<run>`, `chariox_kernel_request`, the `chariox`
CLI in its shell, `--kernel` through the gateway):

- Allowed: everything the person's own client can do, on every machine and Room (row 1162, row 1628 / tracker #388). An
  assistant works above Rooms, so the Room confinement of Room agents (room admission, `authorize_room_agent_request`,
  and the workflow control guard) does not apply to its thread's agent; the person-only refusals below still apply. A
  rule the person's own client meets (deleting a Room, moving the default) meets the assistant the same way, itself
  included. Specifically, an assistant may approve a machine or device sign-in to the person's account as a request
  (`ApproveCloudRelayLogin` / `chariox.kernels.enroll`, without a browser page), approve or create pairings (except
  accepting an external agent), and generate and use Vault passwords for one stated purpose through the Vault tools
  (never exposing the value to the model, logs or history). Every such approval records the assistant as its origin so
  the person can inspect it (`ListCloudRelayLoginApprovals`, `ListPairedClients`, `ListTerminals`,
  `ListGatewayKernels`, `ListCredentials`) and revoke or remove it.
- Other assistants: it lists the person's assistants on each machine (`Assistants { action: list }`), talks to one with
  `chariox.send_agent_message` (its thread's agent and Room, with `kernel` on another machine), and creates, renames,
  re-defaults and deletes assistants as the person would.
- Refused (person-only): ONLY payments (including spend/rental auto-approval toggles and payment cards), accepting an
  external agent (`RequestKernelAccess`, `CoverKernelAccessProcess`, `CoverKernelAccessJob`, `/sudo` and external-agent
  access cards), and unlocking or revealing the Vault (passphrase entry, raw credential/secret reads and Vault-unlock
  cards) stay with the person. Everything else an assistant may do as the person.
- The Assistant can manage App permissions and rules, change location settings, use voice, dictation and notes, and
  link an existing Vault entry to a Project secret by its handle. It can set automatic replies to ordinary numbers.
  A contact exception for a number that may cost extra still requires the person.
- The Assistant lists and answers decisions in other Rooms through `ListOwnerInteractions` and
  `RespondToInteraction`. It can decide another agent's native provider permission, such as a file edit, even when
  marked critical. The same check applies when listing and answering. The Assistant cannot approve its own critical
  permission, extend its own deadline, supply a passkey or answer a protected decision.
- Events: it registers for any agent's events with the Room agent tools (`chariox.events.subscribe` with `room` and
  `kernel`, `chariox.events.yield`) and wakes when they fire, exactly as an agent does.

## Default selection

A prompt goes to the agent or assistant the person focused. Closing the window keeps that focus. Sending the
next prompt opens the same conversation again. Focus also survives switching to another App or the Browser,
minimizing, going Home, locking, reloading the page and restarting the kernel. The prompt bar, Power and “Hey phone”
use that focus, even when the agent runs on another machine. A person can switch by focusing another agent
or assistant. If its machine is offline or too old to accept spoken prompts, the phone keeps the name and
explains why it cannot send. It never redirects the prompt to a local assistant.

With no focus, including after the agent is deleted or its Room archived, the prompt goes to the default assistant.
When none is marked, the first available assistant of that person becomes the default. If there are no assistants,
`EnsureDefaultAssistant` creates one and makes it the default before sending the prompt. Concurrent first
prompts share that choice. A person can create more assistants and change the default. A remote default
follows the same mark as the bar. Restoring it on a phone does not make it an explicit selection.

For remote speech (local 1124, peer 486), the phone records, checks the speaker and reads the reply.
The agent's machine asks the phone about each protected action. While the phone is open it answers
automatically. When locked with a PIN, the phone asks for the PIN locally. Only the decision for that
action crosses the link. Stop ends playback and cancels outstanding questions. A message already
accepted stays in the conversation. If delivery is uncertain, check the conversation before sending again.

## Protocol (local protocol bump; relay peer unchanged)

One request, `Assistants { action, ... }` (owner clients and the owner's agents, assistants included), answered by
`Assistants { result }`:

| `action` | fields | `result` |
| --- | --- | --- |
| `list` | | `listed { assistants: [AssistantView] }` |
| `create` | `name?`, `provider`, `model?`, `account_profile?`, `effort?`, `make_default` | `created { assistant }` |
| `ensure_default` | `provider`, `model?`, `account_profile?`, `effort?` | `ensured { assistant, created }` |
| `set_default` | `assistant_id` | `updated { assistant }` |
| `clear_default` | `assistant_id` | `updated { assistant }` |
| `rename` | `assistant_id`, `name` | `updated { assistant }` |
| `delete` | `assistant_id` | `deleted { assistant_id }` (ends its thread and removes its folder) |

`AssistantView` carries the table above plus `machine_alias` and the thread's activity
(`idle | working | waiting`) so the menu row and the phone edge tab show status without opening the thread.

Prompting and reading the thread reuse the Room requests on `thread.session_id` / `thread.agent_id`: `AttachToSession`,
`SubmitPrompt`, `CancelActivePrompt`, history and transcript reads. Clients render it with the Room panel.

Every client learns about assistants like Rooms: `RoomListSnapshot.assistants` and an `assistants` row kind in the room
list's change events, so desktop, phone and any machine see them appear, change and go.

CLI: `chariox assistant list | new [--machine NAME] [--provider P --model M --account A] [--default] | default [ID | --clear [ID]] |
rename ID NAME | delete ID | prompt [ID] -- TEXT` (no ID: the default). Agents use the same requests through
`chariox_kernel_request`.

## Cells (live, exact head)

1. First prompt with nothing focused on a machine with no assistant creates one, makes it the default, and it answers.
2. A second assistant; changing the default moves the next unfocused prompt to it.
3. An assistant prompts a Room agent on another machine and creates a Room there.
4. An assistant registered to an agent's events wakes when that agent finishes.
5. An approval card is answered by the assistant; payment and Vault-passphrase actions are refused to it.
6. It shows on two clients at once; it survives a machine restart with its thread and default intact.
