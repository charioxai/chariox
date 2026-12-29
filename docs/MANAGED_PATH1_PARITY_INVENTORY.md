<!-- SPDX-FileCopyrightText: Chariox contributors -->
<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Managed Path-1 parity inventory (MP-11)

## MP-08 / MP-09 / MP-10 / MP-11 notification source Room removal (2026-11-12)

Ending or deleting a source Room recomputes and durably publishes the availability
of notification triggers in other local Rooms. The subscriptions remain attached;
an unavailable source is not a detached listener. Refresh errors are reported after
the source Room's process cleanup. Both lifecycle paths use the same ordinary and
managed kernel implementation. The change adds no activity lease, shutdown-policy
branch or protocol shape. Focused regressions exercise both source Room operations;
they do not establish the full hosted, App-source or managed acceptance matrix.

## MP-08 / MP-09 / MP-10 / MP-11 individual process signals (2026-11-12)

Linux individual cleanup signals carry the retained process birth to the signal
boundary, open a pidfd, and recheck that birth after opening it. Signals use the
handle so exit and numeric PID reuse after verification cannot redirect them.
The same pinning and sending helpers serve the existing retained process handles.
Missing or exited processes need no signal; inspection and pinning failures
remain explicit errors. Ordinary and managed kernels use this shared path.

The focused regression exercises individual signaling, child termination and
tree cleanup on real children from a disposable thread whose seccomp policy
rejects numeric `kill`. Cleanup and reaping run outside that thread. A separate
KVM process fixture cancels a Room command with a detached child while allowing
group kills and process-handle signals. These checks cover this signal seam;
they do not close the complete MP-10 matrix or the MP-11 security-anchor review.

## MP-08 / MP-09 / MP-10 / MP-11 disk maintenance isolation (2026-11-05)

Disk maintenance runs separately from the shared wake ticks. One paced pass
owns scanning, trimming and notification admission, including cold provider
launches that need the owner's Vault unlock. Filesystem jobs are awaited
serially, prompt admission has a bounded wait, and scheduler shutdown cancels
the maintenance task. No pacing lock spans a scan or a prompt interaction.
The regression leaves a real encrypted-Vault cold-launch interaction unanswered
while another Room's timer fires, checks that another maintenance pass does not
start, and verifies cancellation removes the pending unlock. This focused proof
does not close the broader ordinary/managed parity matrix.

## MP-08 / MP-09 / MP-10 / MP-11 remembered output volumes (2026-11-05)

Ordinary and managed admission remember a sampled writer's resolved output
directory and receiving device, rather than its process descriptor path. Hold,
resume and reservations verify that device through the nearest surviving path;
a destination that cannot be resolved or whose device changed remains unknown.
The real-writer regression samples growth, exits, removes the output, reloads
saved peaks and reruns the same command. No client wire shape changes.

## MP-08 / MP-09 / MP-10 / MP-11 Room membership read isolation (2026-11-05)

Ordinary and managed kernels use the same default-agent creation path. It releases
the agent roster lock before awaiting the outside membership event's durable
result. Membership operations remain ordered, publication stays synchronous, and
publication errors still reach the caller. Unrelated roster reads can proceed
while that event commits. The real-writer regression is
`a_membership_commit_does_not_block_another_rooms_session_state`; it holds SQLite's
writer while another Room reads through GetSessionState. This changes no wire
shape and does not establish the KR-06 quiet-host latency or stability gates.

## MP-08 / MP-09 / MP-10 / MP-11 relay renewal recovery (2026-11-04)

Ordinary and managed kernels use the issuer's signed runtime-token expiry for
renewal rather than assuming the requested lifetime was granted. Token
rejections invalidate the refused token, and bounded socket writes release the
connector for its existing retry/backoff path. Reauthentication queued on a
socket is not evidence that the relay received it. These changes add no runtime
authority to Cloud or the relay and change no serialized protocol shape.

Graceful kernel shutdown waits for the serialized Cloud presence publisher to
send its final OFFLINE intent, within a bounded deadline. Otherwise a stopped
kernel stays advertised as ONLINE until heartbeat expiry, causing later browser
clients to attempt stale targets and eventually receive bootstrap failures.
Connection status also checks the selected relay URL during transport changes.

Web briefly retains events that precede subscription binding, preserves ingress
order across binding, and quietly expires unknown or retired subscriptions.
The shared directory bounds simultaneous registration waits. Real Web/TUI Room
traffic across renewals, forced expiry/rejection and stalled-write recovery are
separate acceptance cells in the end-to-end plan; focused regressions alone do
not close the broader MP-10 matrix or the MP-11 security-anchor review.


## MP-08 / MP-09 / MP-10 / MP-11 agent resume and parked work (2026-11-04)

The shared Codex adapter resumes with the official app-server `excludeTurns`
option. Native conversation history stays in Codex; recovery reads bounded
summary pages instead of falling back to an unbounded `thread/read`. Failure
to prepare a resumed thread settles prompt dispatch directly, including when
the failed connection cannot carry another output poll.

The runtime MCP response boundary bounds large tool output before Codex, Claude
or OpenCode can retain it in native history. Truncated output is identified in
both text and structured content; ordinary screenshots retain their image
blocks. Claude resumes through its official CLI event stream. OpenCode baseline
and reconciliation requests explicitly select the latest 100 messages through
its native session API. Its HTTP reader rejects bodies over 32 MiB, including
aggregate chunked bodies, without retrying or replacing the saved session.

Local993 / peer432 keeps oversized workspace artifacts retrievable through
`chariox.read_artifact`. Ordinary and forwarded reads share bounded pages:
`offset_bytes` selects the next page, `max_bytes` defaults to 8192 (range
4–8192), and `next_offset_bytes` is null at EOF. Text and structured pages keep
UTF-8 boundaries; opaque pages carry independently decodable base64. Every page
retains its artifact version and snapshot metadata. Restart at offset 0 if the
version changes between pages. This preserves the shared MCP history bound
without discarding the remainder of a file.

Local987 adds owner cancellation of an exact retained task or timer. The
ordinary Stop route also resolves parked work when no prompt is active. Task
cancellation retains its reason, settles owned sources and informs the agent
on its next wake; cancelling one timer preserves its task. These operations
use the same durable authority on ordinary and managed kernels. Peer framing,
relay authority and managed automatic shutdown policy are unchanged (MP-09).
Focused regressions and the live resume drill cover this seam; they do not
close the wider MP-10 matrix or MP-11 security-anchor review.

Required regression scenarios for this seam are:

| Acceptance ID | Required evidence |
| --- | --- |
| `apps-agent-model/ARTIFACT-PAGING` | A real Codex agent, prompted through the built TUI on the real kernel, retrieves text and opaque pages near the end of the project protocol document. The same drill fails on the pre-fix kernel because range arguments return truncated prefixes. MCP entry-point regressions reconstruct entire oversized text, structured and opaque artifacts under the response limit, including escaped control characters and UTF-8 boundaries. |
| `apps-agent-model/RESUME-64MIB` | A real Codex agent accumulates more than 64 MiB of native tool history on the base, fails to resume after restart, then completes a turn through the built CLI on the fixed kernel with the same agent and native thread. MCP regressions prove large output is bounded before native persistence and startup failures settle. Audit Claude and OpenCode and run their native restart paths. A provider usage limit must settle definitively and preserve its reason for the person; an exhausted account blocks that provider's restart leg. |
| `apps-agent-model/PARKED-OWNER-CANCEL` | The built CLI cancels parked tasks and independent timers without an active prompt. A real provider receives the cancellation reason on its next wake. Entry-point regressions cover unrelated active work, stale revisions, foreign owners, removed completion subscriptions, idempotency and acknowledgement. |

These are ordinary-kernel regression scenarios. Managed placement, hosted
transport, browser sites and the wider parity matrix retain their separate
acceptance rows.

## MP-08 / MP-09 / MP-10 / MP-11 bounded peer Browser observations

Local 996 / peer 435 transports the private Browser snapshot field as lossless
zlib data inside the existing authenticated encryption. Home retains document
validation, element-reference authority and status/text/accessibility projection.
Both placements preserve the complete bounded observation; no node reduction,
new display dependency or longer relay deadline is introduced. The receiver
rejects oversized declared output before decoding, stops expansion at the
declared length plus one byte (32 MiB hard cap), and rejects corrupt, truncated
or trailing data. The existing snapshot validation still runs after decoding.
Real signed A3 baseline timeouts and candidate transport/placement results are
recorded separately; this source change does not close the MP parity matrix.

## MP-08 / MP-09 / MP-10 / MP-11 binary pre-spawn admission (995/434)

Ordinary and managed kernels use the same immutable binary launch intent and
shared resource pool before a user program is spawned. A queued launch owns its
existing stdin/output offsets and reader lease without a PID. Local Start now
and cancel keep that exec identity. Dispatch rechecks the original authority
and Room ownership. Gateway exec retains the existing renewable requester lease
and a memory-only gateway admission generation. Original grant end, lease expiry
and target revocation end queued authority; re-pairing cannot revive it. The
changed admission anchors are `state/gateway_requester.rs`, gateway
`requester_watch.rs` and `origins.rs`. Already-observed held/paused processes retain
their current process controls. Queued work participates in the existing managed activity
fence. No shutdown trigger, Cloud authority or provider launch path changes.

A binary's reservation covers its entire process domain. For each resource,
reserved growth is the prediction minus observed consumption, counted once per
domain. The domain reserves the larger of the remaining binary prediction and
its descendants' remaining predictions, independently for memory and each disk
volume. Descendant growth beyond the binary prediction still counts. Admission,
enforcement and resumption all let a descendant use its domain's unused
reservation; learning and pressure controls stay active. Ordinary commands and
binary launches account for each other's remaining predictions.

Pressure is judged only on actual headroom; unused predictions gate admission.
A paused descendant that fits its domain's reserved capacity resumes when
actual pressure clears, even while its parent retains a near-capacity launch
reservation and waits for that descendant. The enforcement regressions exercise
both growing descendants and actual pressure followed by resumption.

Memory admission and enforcement use the same observation snapshot; cgroup
credit comes from that domain's charge and is bounded by the pool's sampled
charge. Disk reservations decrease by observed cumulative writes, retaining the
high-water mark when a writer exits. Write consumption is fixed before reading
filesystem free space; reservation checking and insertion remain atomic.
Completion saves observed binary peaks through the ordinary cache writer in the
blocking cleanup task, before publishing the final outcome. Queue-only agent
owners have no process-only Kill all menu; their queued commands retain Start
now and Cancel.

Focused regressions are `room_exec::queue_tests` and the real native-client drill
`scripts/e2e-stack/room-exec/pre-spawn.mjs`. They do not close selected-kernel or
paid-VM placement, verified context transfer, durable remote result recovery,
hosted Web DPR1/2 or the broader MP parity matrix. Those requirements remain
unfinished; no old direct-exec S3 result is relabeled as queue placement proof.
`scripts/e2e-stack/room-exec/reservation-peaks.mjs` additionally checks native
concurrent admission and actual binary learning, cache reload and automatic
admission after reservation pressure clears. `reservation-domains.mjs` covers
a learned parent and child alongside another native binary, plus actual output
on an isolated filesystem while its writer remains alive. Focused regressions
also cover ordinary/binary disk predictions in both admission directions.
Its `--liveness` memory case requires two heavy growing descendants to finish
under a near-capacity parent prediction without waiting for that parent to exit.
## MP-08 / MP-09 / MP-10 / MP-11 client App view feasibility (AV1)

The shared renderer candidate in `packages/app-view-host` is pinned into Cloud's
built web assets. AV1's 2026-11-05 acceptance contract explicitly includes the
owner-authorized `chromium-network-service-ipv6-route-probe` exemption: only
Network Service `connect()` on an attributed `AF_INET6 SOCK_DGRAM` socket to
`[2001:4860:4860::8888]:443`, no sends/writes on that socket, complete trace and
zero strict receiver/probe wire packets. Every other operation retains the
strict gate, including DNS, TCP, other destinations and other processes.

The shared final assessment used by the real built-Cloud browser drill records
each exempted PID/TID, destination, result and source trace. Raw non-loopback
findings remain visible. Both pinned Chrome155 engines passed the complete
DPR1/2 matrix: each has 72/72 frame/policy checks, 72/72 controls, 4/4 references
and 81/81 strict captures. AV1 is accepted WITH this named exemption. The .39
and .79 runs audit 129 and 123 exempt connects respectively, with zero strict
receiver/probe wire packets or capture drops. Tested OSS 8b93dfb54b and Cloud
e52b13392a; exact source/artifact/capture identity is in the r6 evidence linked
from the AV1 document. This is not a zero-sockets claim. Round 4's rejected
namespace/feature attempts and original gate results remain historical evidence.
See [`APP_VIEW_HOST_AV1.md`](APP_VIEW_HOST_AV1.md) for the exact five conditions,
source research, fail-first regressions and browser evidence.

Round7 closes the filtered-matrix acceptance finding: the shared assessment
requires the complete case/DPR set, rejecting subsets, empty filters and duplicate
rows. Both complete Chrome155.39/.79 reruns pass; actual fetch-only and unmatched
runs exit1 with `complete-attack-matrix`. The30 named route-probe tests remain.
Evidence is pinned in `appview/r7/AV1_IDENTITY.json` under the same evidence root.

The signed-entry verifier, parent/source-bound host lifecycle, opaque iframe,
pre-script bootstrap, inherited policy, dedicated restricted browser/profile
and Cloud static response remain the security anchors. Ordinary Web tabs cannot
apply the required launch settings. There is no App-open cutover, new protocol,
managed activity lease or shutdown-policy change. Real ordinary/managed
Room/backend/provider/Web/TUI/relay opens require AV2–AV5 and remain deferred;
AV1 does not close the wider MP parity matrix.

## MP-08 / MP-09 / MP-10 / MP-11 signed App asset transport (AV2 first slice)

Local999 / peer438 adds owner-scoped descriptor, bounded entry chunks and a
60second immutable-release delivery lease. The production Web adapter verifies
signed controls and file hashes and uses a scoped256MiB memory cache; every cache
hit still needs a fresh authorized descriptor. Ordinary and managed placements
share this service; idle delivery registrations hold no managed activity fence.

The first real hosted WSS exit passes signed Excalidraw asset delivery at DPR1/2:
7,788,348 bytes in119 chunks per cold read,64KiB maximum, fresh cache admission
and rejected reads after Close. The base rejects the request at both DPRs and
fails the normal workflow at feature admission. This is a transport slice only:
reference execution, normal App-open/Room UI, live-page revocation/update staging,
TUI, managed parity, performance and soaks remain unproven. The test page's normal
room-list shell remains Connecting. See `APP_VIEW_DELIVERY_AV2.md` and the r7
identity/cleanup receipts. No broader MP item or full AV2 acceptance is closed.
## MP-08 / MP-09 / MP-10 / MP-11 exited terminal activity

A terminal owner remembers its observed PTY exit, which is permanent for that
owner. Rendering, pumping or persistence of its retained output cannot turn lock
contention into a new busy/idle activity cycle and renew last-work shutdown.
A live terminal with a busy owner still counts conservatively as work; its
managed admission fence is unchanged. Ordinary and managed terminals use the
same owner. Real-PTY regressions cover both states through the terminal service.
This adds no serialized shape and does not establish production-signed or paid
shutdown acceptance by itself.

## MP-08 / MP-09 / MP-10 / MP-11 transfer-aware shutdown admission

Kernel-file requests and managed-context import disk tasks hold activity until the
actual blocking task finishes, including after their requesting future is cancelled.
They acquire the existing managed stop admission fence before starting; a stop
reservation refuses new file work. Managed-context capabilities also count as
pending work between chunks until completion/failure or their existing expiry.
Publication and its Cloud receipt remain work across async gaps. The existing
signed activity count and quiescence contract carry these observations unchanged;
no public serialized shape or protocol number changes. General file reads/writes
remain ordinary resumable chunk requests; a home agent should select manual or a
time limit for a sequence of calls with long gaps. Focused regressions and isolated
live drills are separate evidence; this entry does not close the three-hour or
production-signed paid acceptance rows.

## MP-08 / MP-09 / MP-10 / MP-11 admission intent and activity persistence

Environment admission publishes one counted provisional owner before releasing the
stop fence and operation registry. Intent reads and atomic durable writes run
outside those mutexes; duplicates wait for that owner's publication, and failed
publication retracts it. Polling rechecks the registry generation after disk reads.
Activity mutations capture ordered transition identities and timestamps under the
mutation boundary, then drain the journal and SQLite outside it. Stop rejects
unacknowledged activity, so a delayed idle write cannot replace newer busy work.
The pending journal still precedes database appends and acknowledges committed
sequences on restart. These focused source regressions do not replace the final
head's isolated shutdown-policy drill or production-signed paid validation.

## MP-08 / MP-09 / MP-10 / MP-11 process disk telemetry (2026-11-02)

Local954 / peer403 adds nullable `disk_io_bytes` to the existing session process
sample. It is the cumulative storage reads plus writes of each active process,
read from Linux process I/O or macOS process rusage. Unavailable counters remain
null. Ordinary and managed kernels use the same launch-owned sampling and
session feed; process ownership, admission, Start now and stop authority are
unchanged. Machines sums these counters upward and keeps unknown totals unknown.
The focused real-write regression is
`runtime::process_resources::tests::disk_io_sample_reports_real_owned_process_writes`.
Hosted UI acceptance is recorded separately by the machinesui lane.

## MP-08 / MP-09 / MP-10 / MP-11 provider account references (2026-10-28)

Local 770 / peer 320 projects account identity, authentication state and configured
services through the existing owner-scoped provider usage request. Ordinary and
managed kernels use the same registry, native-provider observations and reference
projection. Unobserved native defaults are omitted; explicit profiles retain
truthful status. Identity uses provider-reported email or the native scope and
machine, never secret values. This does not change account admission, copying,
provider execution, relay authority or mandatory managed shutdown.
## MP-08 / MP-09 / MP-10 / MP-11 semantic session activity

Local 780 / peer 330 adds the persisted kernel-owned `last_activity_at_ms` and public snapshot schema 14. Ordinary and managed sessions use the same prompt, turn, message, interaction, durable replay and projection paths. Presence and connection updates cannot change this stamp. Clients consume it without deriving activity from last-used or arrival order. This source change alone does not establish hosted acceptance.


## MP-08 / MP-09 / MP-10 / MP-11 retired Room upgrades (2026-10-28)

Before restoring live state, the kernel backfills retired Rooms from persisted
checkpoints and lifecycle events in sequence, including later restores and
deletes. The owner-scoped index and its one-time receipt commit atomically;
subsequent boots use the maintained index. Ended checkpoint Rooms and their
agents stay outside live projections. Replaying an end also removes that Room's
agent runtime projections, so restart does not retain one entry per ended agent.
Reattachment resolves through canonical
indexed state rather than treating absence from a live projection as deletion.
Default Project cleanup retains a project backed by a visible retired Room and
propagates index errors before removing any project. Both placements use this
same path; no protocol shape or managed stop-policy change is introduced.

## MP-08 / MP-09 / MP-10 / MP-11 independent Room terminal parsing (2026-10-28)

`room_terminal/owner.rs` gives each Room terminal its own PTY, parser, screen,
output log, watches and waiting readers. `service/pump_task.rs` schedules each
terminal independently and runs parsing and scrollback rendering outside Tokio's
transport workers. The service registry only looks up or detaches owners; input
on one terminal no longer pumps or renders every other terminal.

Ordinary and managed kernels use the same owners and scheduling. Managed command
admission still holds the quiescence guard through the input write or command
open commit. A managed work check treats an owner whose lock is busy as working,
so parsing cannot block the check or permit a premature stop. Creation is ordered
with Room end and kernel shutdown; final saves are queued under the owner's lock
before a later close can delete the record. Removed owners reject outstanding
requests and stop their pumps. There is no protocol shape, provider, relay or
Cloud shutdown-policy change.

The focused terminal regressions pause one parser or renderer and require another
terminal's resize, snapshot and input echo to finish before that work resumes.
The live responsiveness drill is `scripts/drills/kernel-responsiveness.mjs`;
source regressions alone do not close the MP parity matrix.

## MP-08 / MP-09 / MP-10 / MP-11 binary Room exec (2026-10-27)

`RoomTerminal` binary exec operations enter the same owner/Room-agent checks in
`runtime/state/room_terminal_runtime_state.rs` and the same worker-lease bridge
as terminal open. `room_exec/` owns argv, stdin offsets, bounded stdout/stderr
pages, cancellation and reaping identically on ordinary and managed kernels.
The relay adds no execution authority or payload inspection. Byte pages bypass
transport caches and the gateway ledger; command open retains its existing
at-most-once receipt. The shared file-transfer chunk bound applies.

The existing `room_terminal/managed_work.rs` admission fence also gates exec;
`runtime/state/managed_activity_runtime_state.rs` counts running exec work until
process reaping and pipe settlement. Room end and kernel shutdown cancel that
work. Room-scoped `exec_list` exposes IDs, state, age and retained bytes for
recovery. Five minutes without an output read expires any record and cancels
its process tree; listing and stdin writes do not renew it. Expiry releases
managed work only after reaping and pipe settlement. The CLI handles SIGHUP
alongside SIGINT/SIGTERM. Canceled, unfinished pipes report an incomplete stream,
distinguishing cancellation, lease expiry and actual pipe read errors. While
local output writes are pending, the CLI renews the lease at its last consumed
cursor; SIGKILL still abandons the reader and permits expiry. Transport loss
retains normalized failure codes and resume cursors. This is the existing mandatory-shutdown exception: no new placement rule,
provider adapter, history format, credential path or Cloud stop policy is added.
Use `RunCommand` for binary command execution. Kernels advertise it as `run_command_v1`.
See `docs/PROTOCOL.md` (Binary Room exec) and the executable scenarios in
`scripts/e2e-stack/room-exec/README.md`; they do not close the whole MP matrix.

## MP-08 / MP-10 / MP-11 bounded display registration recovery (2026-10-27)

The shared display presenter keeps its eight-frame / 8 MiB registration window
when an authenticated relay registration flushes a burst. If the burst loses its
decode base, it drops the incomplete chain and uses the running stream's existing
independent-frame recovery and lost acknowledgement instead of failing the
attachment. Dependent frames cannot paint until an independent frame arrives.
The binding, geometry, payload and observation checks are unchanged, as are the
ordinary and managed paths. Focused regressions cover both count and byte pressure
and recovery on the same subscription. This changes no serialized shape or
managed shutdown policy; source regressions do not establish live acceptance.



## MP-08 / MP-09 / MP-10 / MP-11 bounded prompt attachments (2026-10-26)

The shared relay request preparation admits prompt submissions, batches and active
steering with attachments up to 12 MiB of encrypted data, including the AES-GCM
tag. An inline 5 MiB file uses about 6.7 MiB after base64; this bound leaves room
for prompt text and metadata while staying below the relay's 64 MiB message cap.
All other request kinds retain their 768 KiB bound. Because the request kind is
encrypted, the kernel checks the hard outer bound before base64 decoding or
cryptography and checks the smaller kind-specific bound after decryption.

A 64 MiB aggregate budget for retained encoded ciphertext is reserved before
decoding and held through asynchronous dispatch across all connections. A new
connection cannot bypass it. Oversized requests receive a clear non-retryable
`request_too_large`; budget exhaustion receives retryable `request_busy`.
The same-machine browser carrier shares the relay's 64 MiB message and frame cap,
re-exported through `request_limits`, so a realistic oversized request reaches the
common length-only refusal. A 4.8 MB inline attachment reaches shared dispatch
directly; a 14.7 MB attachment receives `request_too_large` without closing the
carrier, and a following request succeeds on the same socket. Authentication
retains its 16 KiB handshake bound. Abusive declared frame lengths are rejected
before reading their body. This changes no serialized shape.
The relay remains an opaque transport. Existing 256 KiB machine file chunks and
512 KiB App package chunks (128 MiB archives) keep their existing protocols.

Protocol 627 / peer 230 adds optional `size_bytes` to shared prompt attachment
history. The kernel derives it from inline bytes or a local file's metadata;
ordinary and managed placement use the same history path. The Web consumes this
metadata instead of setting every historical attachment size to zero. Existing
history without this field remains readable. No managed shutdown policy changes.
## MP-08 / MP-09 / MP-10 / MP-11 root Claude YOLO compatibility (2026-10-25)

Ordinary root kernels now apply the same Claude compatibility marker already
used inside managed bubblewrap: `IS_SANDBOX=1`. The ordinary override is scoped
to effective UID 0 and YOLO Claude agents, including permission changes that
restart a running provider. Required mode removes the shim from that run's
explicit environment; inherited operator settings remain the operator's choice.
Non-root launches and other adapters receive no override. The managed namespace
policy remains unchanged.

The shared provider failure classifier maps Claude's recorded root refusal to
an actionable error through the existing failure pane. There is no protocol
shape or shutdown-policy change. See [the self-hosting guide and offline
version-bump drill](RUNNING_LOCAL.md#claude-yolo-when-self-hosting-as-root).
The drill and focused real root-kernel comparison establish this compatibility
case; they do not close the full ordinary/managed MP-10 matrix or replace
independent review of this MP-11 provider-launch change.

## MP-08 / MP-09 / MP-10 / MP-11: unprojected Room App Tabs (A3)

The ordinary App-view path opens one background Tab per installation in the
acting agent's Room. The catalog uses the installation ID as a stable view
handle; after idle retirement it resolves to a fresh Tab on the active release.
Human clients open a separate user-domain view with `OpenUserAppView`.

Security anchors: `state/tool_dispatch/app/view_agent.rs` checks the current
agent/App binding before opening and after asynchronous admission;
view resolution also fences the binding owner and verifies stable installation
handles through a read-only registrations check before reuse, including the
retirement/poll gap. Live agent calls preserve page panel requests and avoid
resending the release bundle; only missing or controller-retired bindings Open
once, with the existing post-Open authority recheck.
`browser_controller_app_view.rs` carries a typed human/agent projection;
`state/room_browser_controller.rs` authenticates peer support before sending it.
`browser-controller-apps.mjs` attributes background startup calls to the opening
agent and preserves the running handler's actor during adoption. The existing
Room backend actor/grant/turn checks and observation protection still apply.
Local 933 / peer 381 carry it; clients need no higher minimum to use
an existing human open.

`browser-controller-app-idle.mjs` uses a ten-minute default, configurable with
`CHARIOX_APP_VIEW_IDLE_TIMEOUT_MS` for bounded drills. The existing kernel drain
retires idle Room Tabs. Active page handlers (including handlers beyond their
action deadline), pending backend replies and live Room display leases retain
the Tab. User-domain instances keep their existing separate lifetime. Browser
loss cancels old document authority; unprojected views carry no human restore
intent and the stable handle can open again. Closing a display lease leaves
accepted work running. No managed-placement branch or shutdown trigger changed.

Focused source/Chromium checks and cost samples do not close S1-05, managed
parity, hosted continuity or independent security-anchor review. The lane's
external handoff records exact heads and which live cells were actually run.
## MP-08 / MP-10 / MP-11 Skills catalog owner identity (2026-10-26)

Client Skills operations retain their authenticated caller kind, source, user
and realm through catalog review and publication. Owner checks reuse the Cloud
authority check, including its local transport rule and remote principal/realm
pin. Kernel-owned agent and attachment identities retain their existing internal
authorization path. A matching user ID from another realm or a relay peer cannot
authorize catalog mutations. This is shared kernel behavior with no placement
branch or protocol change. Router regressions cover those identities and unchanged
catalog state; they do not close hosted collaborator acceptance or the broader
MP-10 matrix. The authorization anchor needs current independent semantic review.

## MP-08 / MP-10 / MP-11 owned preloaded observation world (2026-10-16)

The real WHATWG navigation timed out repeatedly creating a world that Chromium
had already created from the kernel's registered preload. A source diagnostic
that reused that world produced native preview; full handover remains pending.
The current CDP owner now records only the named isolated, non-default context
with a unique identifier, matching the live connection, session, committed main
frame and loader. A new unique context gets a fresh owner even if its numeric
ID is reused; installation state never carries across that replacement. Navigation, context destruction and context clearing retire
it. A queued event from a retired connection is ignored. An observed context
also releases a concurrent redundant creation without waiting for its renderer
reply, preserving the same cached owner object used by capture restoration.
Default/unregistered/child/stale contexts are refused. Existing document,
protection and screenshot presentation proofs still gate publication and input.
Focused fail-first checks cover ownership and races; a diagnostic preview is
not matching-built, full-DPR, quiet-host or stability acceptance.

## MP-08 / MP-10 / MP-11 typed font opt-in (2026-10-16)

The native-font snapshot drill caught the missing Rust command field before a
matching binary was produced (242 protocol checks passed; the new round-trip
failed on the unknown field). The typed request now carries the optional font
opt-in through the existing mirror dispatcher; omission preserves prior request
bytes. New viewers retry once without that opt-in only when an older typed
kernel explicitly rejects that field before dispatch. Other errors, including
permissions and other unknown fields, propagate. Positive font requirements
still need the kernel acknowledgement; a retry retains conservative legacy
checks. Client fail-first and a real older-kernel UI rejection are recorded;
matching-built and legacy real UI validation remain required.

## MP-08 / MP-10 / MP-11 standalone canvas fidelity (2026-10-16)

Real BBC source-versus-viewer screenshots show a white native canvas becoming
viewer-theme gray through the transparent outer sandbox. Give only that outer
iframe a white backing, preserving author backgrounds and the source document's
own dark color scheme. Child iframe transparency and the script-free sandbox do
not change. A real-Chromium pixel regression fails for the transparent canvas on
the base and passes for transparent, dark and author-colored documents after.
This is supplementary evidence; fresh real-site/full-DPR handover and recordings
remain required before acceptance.

## MP-08 / MP-10 / MP-11 stale mirror credit retirement (2026-10-16)

A navigation can retire a pending observer drain before it returns an eviction.
The old credit must refuse before resnapshotting, resource work or another
renderer identity query; the ordered document event already proves retirement.
The next credit takes the existing native-preview/new-document path. Unknown
document state retains the fresh renderer check. This tightens the existing
observation fence and adds no wire or input authority. Supplementary fail-first
races cover evicted, ordinary and rejected drains; real hosted handover remains
an acceptance obligation.

## MP-08 / MP-10 / MP-11 native document font requirements (2026-10-16)

The real BBC article can have an extra failed viewer fallback that the native
page never used. [FontFaceSet.check](https://drafts.csswg.org/css-font-loading-3/) tests a family
list rather than proving which fallback painted. The kernel now emits document-scoped loaded-font requirements
as the explicitly negotiated `fonts` operation (`mirror_subscribe.font_requirements`),
within mirror's authorized additive unreleased539/147
allocation (union540/148). Shared and Cloud renderers load the required native
faces, refuse missing/pending requirements, and retire them on frame removal or
reset. Same-origin and cross-origin documents use the ordinary observer and
rebased operation path. Bounds and an applied-packet fence prevent incomplete
or stale certificates. Existing font-failure metadata remains the conservative
compatibility path. Font resources, sandbox, Vault masks, native pixel proof,
permissions and input dispatch keep their existing authorities. Source checks
and a source-override BBC completion do not establish exact-built, fullDPR,
quiet-host or multi-hour acceptance.

## MP-08 / MP-10 / MP-11 native font failures (2026-10-16)

The real BBC diagnostic finds font failures in the source browser itself; all
six font resources it fetched are available to mirroring. A source-native failed
face legitimately uses fallback. The existing header now certifies those failures
as bounded descriptor hashes, under mirror's authorized unreleased 539/147
extension (union 540/148). Every matching native face must have failed; an
unconfirmed visible client failure still holds native video. Shared and Cloud
renderers validate, inherit and clear the metadata identically. Protocol
snapshots/hash, real-Chromium failure/wake and ambiguous-face cases, compact
inheritance and renderer admission checks accompany the change. No font names,
URLs, credential, permission, pixel or resource-fetch authority are added.
Source checks do not establish acceptance; the exact built hosted candidate must
pass the same real cookie/article/capture and complete window/DPR matrix.

## MP-08 / MP-10 / MP-11 rendered-font handover readiness (2026-10-16)

A completed page waits for fonts needed by its visible text, controls and
`::before`/`::after` content. Chromium resolves the actual family, weight and
unicode range through `FontFaceSet.check`; unused font variants no longer hold
handover merely because another face failed. Missing visible fonts still keep
the admitted native view. This uses the existing font and resource contracts,
with matching shared and Cloud behavior and no new resource-fetch authority.
A real hosted BBC baseline reached a settled 35-face set (six loaded, two failed,
27 unused) but remained in video at the global font gate. Focused real-Chromium
regressions distinguish unused declarations from missing visible text, control
and generated-content fonts. Those checks do not establish live acceptance;
the complete site/window/DPR, transition, timing and stability drills still apply.

## MP-08 / MP-10 / MP-11 held mirror continuation layout (2026-10-16)

The shared renderer continues to apply records and resources while native video
owns presentation. Until `snapshot_complete`, it queues the latest scroller
positions and defers visibility checks for that held DOM. Completion applies
those positions before the existing readiness and input-drain handover. Ordinary
progressive mirrors retain their existing presentation behavior. The shared OSS
and Cloud navigation modules use the same rule; sandbox, masks, native admission
and serialized fields are unchanged. A real-Chromium regression reduces a batch
of ten held continuations from nine forced layouts to at most two, while checking
that prior paint remains and final content and scroll survive. This is a focused
regression, not hosted usability, quiet timing or full MP-item acceptance. Handover
diagnostics report only fixed blocker names (content, resource slices, visible
image, font, CSS image, decode or retired document), with numeric timings. An
unchanged blocker emits once, without node, URL, text or resource identity.



## MP-08 / MP-10 / MP-11 capture restoration retries (2026-10-16)

Browser and Computer native sources share the capture presentation fence. Every
readback intersecting a screenshot or its compositor restoration remains
inadmissible. A rejected readback now registers one cancellable retry after
successful restoration, instead of immediately forcing another readback while
the same fence is active. Overlapping captures must all restore; a failed
restoration keeps the fence closed. A later source start may repeat the original
restoration proof; only its success closes that failed interval, and old pixels
remain excluded. Closing either source cancels its pending readback retry. A warm screenshot
restoration reuses the existing CDP owner's live connection/session/loader and
isolated focus world. The same two-animation-frame proof still runs; replacement
of either the frame reference or world keeps the fence closed. A retry resolves
the current owner again. A first preview may create its isolated world through that same known frame
owner before the mirror observer starts; owner replacement during creation
also keeps the fence closed. Unknown or mismatched frame bindings retain fresh discovery;
there is no parallel document cache or relaxation of the pixel predicate.
World creation is coalesced for the same connection/session/frame/loader. A late
old-document result or failure cannot replace or retire a newer cached world.
The restoration proof checks those scope fields and the context as well as
frame/world identity before opening the fence. `browser-focus-world.mjs` owns
this shared world lifecycle; the controller delegates to it.

Visible-page previews also reuse the mirror's live connection/session/loader
reference before native admission. Replacing that reference retires the lease,
even if a loader value returns. The shared region setup reuses that same live
binding. Cold bindings still query; native RGB attestation, crop/zoom checks,
policy and mask fences remain mandatory before delivery. Screenshot capture
and native attestation also reuse that current owner before/after capture;
unknown owners still query the renderer. Tab-state preflight also reuses the
same current owner and reads navigation metadata from the browser process.
A reference replacement during that metadata read prevents publication or
saving; unknown bindings retain the renderer query. Same-loader reference replacement or
session/connection mismatch refuses the image. A delayed page inspection cannot replace an event-owned newer document or
revive a retired session. Its initial frame and document-map references must
remain unchanged across focus/frame observations. A cold mismatched cache may
be repaired only by that fresh, stable inspection. `browser-controller-frames.mjs`
owns this publication fence. Native read-only inventory may use the browser-process target
metadata and native active tab when metrics and a previously committed document
are already known. A loading tab may retain its last committed document label;
this path never populates the frame-owner cache. Cold targets, changed metrics,
ordinary/headless state and mutations retain renderer discovery. Pixel and input
admission continue to require their own current document proof. When native New Tab input discovers
an unadopted active target, that inventory read also avoids loading background
renderers. The arbiter then resolves the active target's document independently
before ledger admission; pending metadata cannot serve as that proof. A visible-page lease may reuse its initial
layout metrics only with the same event-owned document, applied metric key and
live native-window observer epoch. Resize, zoom, tab/window changes, observer
detach or document replacement permanently retire that lease's measurement,
even if values later return. A late initial measurement is refused. Unknown
observers/documents/metrics retain fresh renderer queries. Native publication
still checks the active window/tab freshly, all fill-target masks and exact RGB
attestation; this cache creates no pixel or input authority.

Screenshot masking policy lives
in `kernel-browser-screenshot.mjs`; host code delegates to it, and ordinary and
slice bundles include the same module.

Whole-page previews now also apply the same live Chrome-UI overlap query as
streamed page regions after readback. While an omnibox list or dialog overlaps
the crop, only the last unobscured page frame is retained; the existing auxiliary
stream owns the Chrome UI pixels. An unavailable overlap guard refuses delivery.
The ordinary/managed path and window-coordinate crop are shared. The focused
publication regression supplements the required real typing/handover recording.

Security anchors: `browser-capture-presentation.mjs`, `kernel-browser-native.mjs`
and `kernel-desktop-source.mjs` in `apps/kernel/slice-linux-docker/docker/`.
The pixel predicate, document/window leases and Vault masks are unchanged.
Focused regressions cover retry coalescing, cancellation, overlap and failed
restoration. They supplement real ordinary/managed drills and do not establish
live acceptance or an independent semantic review of these anchors.

## MP-08 / MP-10 / MP-11 native global shortcut admission (2026-10-15)

Physical agent keyboard batches probe the exact X11 root passive key grabs
before dispatch, under the same server grab as focus admission and XTEST.
Global extension commands can receive keys while a native app has focus;
focus and extension-worker inventory are therefore insufficient authority.
A conflicting or unresolved probe refuses before sending a press. Successful
temporary grabs are removed without disturbing the owner's accelerators.
The check covers ordinary chords and each committed text stroke, including
current lock bits and the stroke's modifiers. Human input retains its path.

The real-Chromium regression loads a global MV3 command, focuses Mousepad,
and checks owner-positive/agent-negative input with both awake and sleeping
workers, plus ordinary native editing. This is supplementary fixture proof;
MP-10 live provider/client acceptance and independent MP-11 security review
remain required on the resulting source.
## MP-08 / MP-09 / MP-10 / MP-11 private assessment review corrections (2026-10-16)

App queue advancement, project promotion and runtime prompt dispatch must share
one kernel-private work-result cache and the same exact-turn assessment binding.
Private evidence must never enter the provider's durable session store. Codex
uses its official ephemeral thread mode; Claude assessments use a fresh official
child with `--no-session-persistence`. The current OpenCode utility endpoint
creates durable sessions, so private-evidence assessments reject before provider
I/O until a documented nonpersistent seam is verified. Ordinary provider work
and public-metadata utility checks retain their existing behavior.

These source corrections and regression checks do not establish real-provider
privacy acceptance, protected OpenCode completion parity or full MP-10 acceptance.

## MP-08 / MP-10 / MP-11 private completion control (2026-10-15)

Local official structured provider completion results are collected before the
Room terminal-byte fence into bounded, zeroizing, ephemeral memory correlated
with the admitted room, agent, completion prompt and provider run. The kernel
runtime consumes that result once and parses the strict assessment grammar.
Protected prose and evidence remain withheld before any ledger receipt or audit
is written; waiting control retains only existing live task registration refs.
The ledger still validates obligations, sources and deadlines. Room value scrubs
and unknown-provenance fences apply before storage. Public terminal, history,
replay and agent-facing
projections retain their existing privacy fences; their withheld markers are
never control input. Restart/missing private results cannot manufacture success.
This source correction does not establish leased-result transfer, independent
security review, real provider acceptance or the full ordinary/managed matrix.

## MP-08 / MP-10 / MP-11 native Computer extension admission (2026-10-15)

The owner-only extension rule also gates agent native Computer mutations
(input, accessibility target actions and application launch). Admission reads
Chromium's live target inventory, including unreconciled windows, before
physical dispatch. Any Web Store, extension-management or extension page
fences the whole owned desktop because a coordinate can hit an unfocused
window or its install confirmation. Missing, unreadable or stale browser
inventory refuses mutation; native applications without a running browser
and human extension management retain their existing paths. Component workers
such as the kernel's tab-group helper are not interactive extension surfaces.

This is shared host policy, with no managed-placement branch or protocol shape
change. Focused fail-first checks do not establish real-provider, hosted UI or
MP-10 parity acceptance; the updated admission anchor needs current independent
semantic review.

## MP-08 / MP-10 / MP-11 failed workflow delegate settlement (2026-10-14)

A durable Failed/Stopped workflow settles an unstarted delegate only when the
parent has an accepted receipt for that invocation, is its immutable creator,
and the delegate names a node with no admitted task. The shared lifecycle writer
cancels that obligation and subscription, with a redacted failure/recovery
event. Acknowledging the workflow error or blocking the parent does not strand
the delegate; periodic reconciliation also reads archived failures. Already
admitted workflow tasks use normal exact-task cancellation and resource
settlement. Other invocations and completed delegates retain their outcomes.

Isolated validation workers mount the selected source plus its referenced Git
common directory read-only through `scripts/e2e-stack/read-only-worktree-mounts.mjs`;
no enclosing checkout/state directory is mounted to repair Git. Both corrections
retain local513/peer121 and apply below client-specific behavior. Focused
regressions and physical mount checks supplement the real-provider/client cells;
this inventory alone closes no MP acceptance item.

## MP-08 / MP-10 / MP-11 queued schedule and display errors (2026-10-13)

Busy Queue schedules emit an enqueue-only runtime plan rather than mutating the
queue during collection. The shared runtime admission writes the queued prompt
and immutable endpoint-owner record in one SQLite transition with rollback.
Later dispatch reuses that exact queue identity and owner. Display pairing
lookup failures map to definitive subscription responses and preserve unrelated
relay subscribers. These shared changes add no managed-only path or serialized
shape and retain allocated local513/peer121. Source red/green checks supplement
the BQ-01 and DS-01 real live requirements in `AGENT_MODEL_OVERHAUL_PLAN.md`;
source checks alone close no MP item or security-anchor review.

The 2026-10-13 17:12 coordinator amendment allows the live kernel owner to Stop
non-terminal history without changing its provenance or read-only marker.
Individual and captured paths share the guard, rechecked at commit; agent
origins, other users, Pause/Resume and terminal history keep the denial. Read
projection looks up the invoker once per autonomous run and captures the owner
identity once per projection without cloning the full config. Interrupted/resumed
control fixtures now use legitimate immutable creator provenance.

## MP-08 / MP-10 / MP-11 historical workflow admission (2026-10-13)

Allocated local513/peer121 carries paired display caller normalization and an
owner-only historical workflow read marker. Runs with no immutable agent creator
or invoking-user proof are read-only to the authenticated kernel owner; Full
collaboration does not expose them to another user. Current Room, endpoint and
node ownership never creates historical proof. List/Get, snapshots, updates and
Room inventory share the same provenance policy. Individual and captured Room
controls reject legacy runs below client adapters except the authenticated kernel
owner's Stop of a non-terminal run under the 17:12 amendment. New runs
retain atomic invoking-user proof and their ordinary control path. Web/TUI
project the historical label; native clients receive the same shared marker.

This is common kernel behavior, not a managed-only policy. The consuming web floor is 513.
Focused regressions, real pre-proof upgrade cells HW-01/HW-02/HW-03/HW-04 in the agent
model plan, and current semantic review of this admission anchor are separate
requirements. No MP item gains acceptance from this inventory alone.

## MP-08 / MP-10 / MP-11 home App authority across leases (2026-10-13)

Under Miguel's D1 decision, an agent's placement does not select a different App
capability policy. The home kernel projects installed App tools to the worker's
ordinary leased manifest, validates the authenticated current worker epoch, and
executes the call through the same home App catalog, timed binding, cancellation,
trust and critical-effect approval path used by an ordinary home agent. App
packages, storage and authority stay on the home kernel. The existing App bridge
receives `actor: {kind: "agent", id: <home agent id>}` and `agent_id`; a worker
surrogate or the human owner is not the calling actor.

App acquisition retains the human prompt witness, explicit owner interaction and
binding generation through its writer boundary, using the projected leased run
instead of a local provider-store run. An old local provider token cannot acquire
an App after its agent moves to a worker. Kernel-browser acquisition keeps its
existing local-agent contract; native App-tab behavior is a separate lane.

Source regressions and scoped live receipts do not close MP-10's complete
ordinary/managed matrix or replace current semantic review of App admission.
No LocalDaemon or relay shape changes in this correction.

## MP-08/MP-10/MP-11 visual protection amendment (2026-10-09)

Miguel’s fill-target decision supersedes earlier visual echo/media/container and
whole-frame protection entries below. Record the exact Vault-filled browser
frame/backend node/document/generation or native window/AT-SPI object. On each
capture cover only a still-filled plain text field with small device-pixel
padding. Password fields show dots and are not masked; show-password toggles
are checked each capture. Removal, navigation/generation change or user
clearing/replacement retires tracking. No other page/desktop content is masked.
Source regressions alone do not establish MP-10 real live acceptance.
## MP-11 room security corrections, am1 (2026-10-08)

Agent allocation uses random 128-bit identities independent of the live-agent
snapshot, so deletion and kernel restart do not restore a retired counter value.
Current and legacy ID forms are reserved from aliases; message resolution rejects
ambiguous references already present in restored state. New workflow execution
bindings require the caller or an immutable direct child, including code-built
definitions. MP-08 / MP-10 / MP-11 A01-S04 integration correction: invoking an
existing public workflow may execute saved peer bindings in the same room and
owner scope. This grants no edit, rebind, or destructive authority. Resume retains
run ownership checks and validates every saved agent, runtime binding, and graph
node against the same room and owner scope.

Current-session recall rejects an explicit session ID different from the
authenticated provider run's room. The shared check covers keyword, semantic,
agent-assisted, and structured recall. Provider instructions describe regular
agent spawning and workflows when the room tools are exposed, with the same
self/direct-child policy for new bindings and saved public-peer execution policy. MP-08 / MP-10 / MP-11 obligation settlement
cells require the PR2 lifecycle implementation; PR1 dispatch registration alone
does not establish completion settlement.

The workflow lane retains each command's provider epoch and forwarded peer binding
and rechecks authority before execution and result delivery. Compiler work, including
registry compilation and summary generation, runs outside the global app mutex with
bounded admission; authorization and target validation are repeated after the wait.
MP-11 R1: registry additions reserve the scope/name with a nonblocking filesystem
lock throughout compilation and atomic publication. Each job atomically creates
its own random staging directory; failure cleans up only that job's directory.
Concurrent same-name callers receive a clear conflict. Hidden staging directories
and lock files are excluded from registry discovery. Empty per-name lock files
remain on disk so their inode cannot be replaced while a writer holds the lock.
Linux adds `workflow_code/compiler_seccomp.rs`: Node threads remain allowed, process
and namespace creation are refused, and root-launched compilers drop host UID/GID and supplementary groups before
exec so a process-count limit of 64 is effective. Nonroot kernels retain the
operator user's inherited process limit; seccomp, memory, time and concurrency
bounds apply to both. An unreadable private Node path fails closed after the
privilege drop, with no root fallback. The private scratch mount is non-writable; no generated executable can be
placed there. Trusted runtime mounts remain read-only. These are shared kernel
policies, with no managed provider launch restriction or client-specific behavior.

These corrections change no serialized protocol shape (local450/peer73). This entry
records source policy only. Focused RED/GREEN checks, real relay/TUI/Codex evidence,
current semantic review, and hosted/fresh-machine acceptance are separate gates;
no acceptance result is inferred from this inventory.

## MP-08 / MP-10 / MP-11 room workflow compilation boundary, am1 (2026-10-07)

The shared compiler selects Node from kernel operator configuration and ignores
caller-selected executable paths, including direct IPC compilation requests.
The builder, console and promise callbacks are created inside the source realm;
only serialized JSON crosses into or out of it. The Linux compiler process has
a read-only root containing its executable, libraries and exactly identified
Node runtime data files (including distribution-packaged built-ins), a size-limited private
scratch mount, isolated network/PID/IPC namespaces, no inherited environment or
non-stdio file handles, and heap/address-space, CPU and wall-time bounds.
Only requested approved schema data is bounded and opened beneath a held root
without following symlinks before serialization. Declarative evaluation replays
with that data under one total deadline; unrelated workspace JSON is never read. These controls live in
`workflow_code/compiler_isolation.rs` and `compiler_runtime.rs`, below clients.
Provider launch paths are unchanged; compiler isolation adds no provider fence.
The private compiler envelope changes no shared client shape (local450/peer73).

MP-11 F14: root compiler jobs use one randomized high host UID/GID per kernel
process, so their 64-task budget does not collide with ordinary UID 65534 services.
The namespace UID remains 65534; private operator runtime paths still fail closed.

MP-11 F7 / review R1: all source-compiling request paths, including Room artifact
create/update and stored-source rebuild/update, use the shared two-job compiler
lane without holding the app mutex. Caller authority and current artifact/workflow
snapshots are checked again before persistence. The authenticated Room timeout
regressions cover another room's app-dependent artifact listing during both create
and update; live evidence retains separate source identities and acceptance limits.

Linux requires Bubblewrap, runtime-file discovery and the isolation syscalls.
Shared libnode and ICU data libraries are discovered through linked dependencies;
external built-in/ICU file paths are read from bounded read-only Node/libnode ELF
data and mounted individually, never as package directories. macOS uses the
Seatbelt backend described in `WORKFLOW_COMPILER_ISOLATION.md`; unsupported hosts
fail closed. These shared compiler backends are not ordinary/managed parity
acceptance. Current security-anchor semantic review and the real hosted/fresh
managed comparison remain coordinator gates. No non-security exact-blob review
is required by this correction. Focused and real-provider results are recorded
in the lane handoff after completion; no MP item is closed by this inventory.

## MP-08 / MP-10 / MP-11 fatal Computer child settlement, b204 (2026-10-04)

The shared hold adapter resets input for direct signal exits and Bash's
128+signal child statuses129..192, before relinquishing a Failed Action. Ordinary
exit1 pre-press denial preserves another actor's held input. Source fixtures
kill an owned child after a synthetic press with SIGQUIT, SIGABRT, SIGSEGV and
SIGKILL, and check release before failure acknowledgement. An opt-in physical
fixture uses the same kernel adapter, actual X11 key/button presses, SIGQUIT
child death, native reset and first-party trusted browser release observations.
These are source/helper seams, not live Room/provider/Web/TUI acceptance.

The Computer cancellation registry rejects system/overflow group IDs before
forming a signal target. Fixture fault/group helpers verify IDs, start identity,
parent ancestry and owned group membership before signalling. No managed-only
selector, provider path or serialized shape changes; local421/relay70 remain.
New responsibility modules are public fixture-only `computer-input-process.py`
and `computer-input-fault.py`. Exact receipts, RED reproduction and cleanup are
external under `b204/review846-r2/`; independent exact-head review, signed
multidomain surface evidence and the fresh ordinary/Path-1 matrix remain open.
No MP item gains acceptance or an independent audit disposition.

## MP-08 / MP-10 / MP-11 physical Computer protection fixture, b204 (2026-10-04)

A viewer-independent row supplies a synthetic value policy to the production
observation helper. Real OCR must acknowledge two public field/canvas canaries
before masking, then find neither afterward while two benign labels remain
readable. Decoded screenshot pixels must cover both text boxes and all canvas
pixels, preserve the benign marker and retain canonical geometry/native focus.
No real secret or Vault authorization is involved. The raw baseline remains
private to the disposable container; model delivery is explicitly NOT_RUN.
The native reset fixture seeds Ctrl+Shift+F8, avoiding Ctrl+Shift+A's browser
tab-search side effect. No production or serialized contract changes here.
Live official-provider, Room/host-browser, Web/TUI and fresh Path-1 conjunctions
remain coordinator-scheduled MP-08/MP-10/MP-11 acceptance gates.

## MP-08 / MP-10 / MP-11 PR846 shared Computer review correction, b204 (2026-10-04)

The safe Unicode allocation pool remains keycodes 8/92, while core and XKB
lookup retain the pinned implementation's full inherited-overlay distrust set.
An inherited Unicode overlay on excluded BrowserRefresh keycode 181 must be
rebound into a safe slot; an exhausted safe pool fails before input. Focused
tests use the actual pinned lookup/prebind/press/release methods with a fake
display. A physical Chromium fixture reproduces document reload with the old
policy and acknowledges trusted text with the corrected policy.

The pointer fixture checks the three single/double-click effects before the
drag. Its independent drag receipt counts press, release and any release click.
The pointer target disables text selection so this row cannot accidentally
start a native selected-text drag; textarea selection remains a separate row.
The existing target-test import stub now includes XK, introduced by hold421.

No managed-placement branch, provider path or serialized contract changes in
this correction. Allocated local protocol421 and relay70 remain unchanged.
Physical helper and source proofs remain separate from live Room/provider,
host-browser, Web/TUI, IME and Vault observations. MP-08/MP-10/MP-11 stay open.

## MP-08 / MP-10 / MP-11 bounded Computer hold continuation, b204 (2026-10-04)

Coordinator-allocated local protocol421 adds keyboard and pointer holds through
existing human and provider Room input admission. Shared validation, redacted
Action arguments and idempotency, cancellation, bound-worker execution and
native release remain below clients; no managed-placement selector is added.
`runtime/computer_input_action.rs` owns validation/history metadata;
`runtime/state/tool_dispatch/slice/computer_hold.rs` adapts the physical helper;
`slice-keyboard.py` owns native press/hold/release without refocusing or borrowing
Unicode overlays. The relay envelope remains70 and old Computer enums reject
unknown hold variants. Coordinator review of aggregate peer numbering remains
pending; no peer number was chosen by this lane.

A hold reserves desktop input until bounded release or cancellation. It does
not add persistent per-actor down/up state across Actions. Kernel tests exercise
the existing takeover, membership, generation and idempotency seams with fake
native helpers; Xorg/Xvfb fixtures acknowledge physical timing, release and
Mousepad focus. These proofs remain separate from actual official-provider MCP
pixels, multidomain host-browser surfaces, live Web/TUI, IME, human clipboard,
Vault, signed image and ordinary-versus-managed acceptance. Exact source,
commands, exits, resources and cleanup are retained under the lane's external
`b204/hold421/` evidence. No MP item closes or gains independent disposition.

## MP-08 / MP-10 / MP-11 shared Computer helper candidate, b204 (2026-10-04)

Based on G2 `9334141d420f8a32393f206102c5b8b4a1b0b609`, the native
`slice-keyboard.py` overlay pool now excludes hardware-action fallback keycodes.
`slice-text-finder.py` applies Unicode NFC query matching, preserves distinct
overlapping OCR labels and uses the Environment's installed supported language
models under bounded enumeration/recognition. The Docker image adds the German
model. These policies are common to ordinary and managed Computer helper paths;
no managed selector, provider adapter or serialized kernel/client shape changes.
The source has a physical Xorg/Xvfb and Mousepad fixture described in
`docs/SHARED_COMPUTER_INPUT_FIXTURE.md`, plus adversarial Room/image receipt tests.
Exact source/results and cleanup are retained externally under
`/root/.codex/evidence/browser-resume-20260930/b204/`. Independent exact-head
review, signed image rebuild, official-provider MCP images, Room/host-browser
identity, physical Web/TUI and fresh ordinary/managed comparison remain open.
No MP item closes. The historical dispositions below retain their source binding.

Historical audit ledger (2026-09-26) · scoped OSS review baseline: `d3f47513bda80ea222b6cd7e4d1e6b9d106038b9` (tree `08b8cd11bd31a69c3ed0d9b7b2066b6cb07196fd`); published OSS source baseline: `4c8b979430d2dca6662de0b478a8b75b7ac3b231`; retained prior audit OSS baseline: `dbfebe394707c7b5c85a2ee02aa5999e5e9e44b4`; Cloud source baseline last inspected: `73d82d3d3b578cb3da54dbb5a58dfcffd083b58e` (stale; not refreshed in this pass).

This is a source inventory for the canonical gate in
`docs/BROWSER_COMPUTER_USE_END_TO_END_PLAN.md`; it does not change that plan.
Static source and test assertions are not fresh-machine acceptance. `MP-01`
through `MP-11` all remain open.

The plan permits two Path-1 differences: signed release deployment/activation
and mandatory managed automatic shutdown. The 2026-09-21 Hetzner decision
requires a provider-supported destructive rebuild from the approved clean
image. Fresh-equivalent evidence must bind that rebuild to the same allocation,
new boot/machine/enrollment/relay identities, reviewed release, absence of old
runtime residue, and retirement of the prior identity before the parity matrix
or remaining acceptance gates run.

## MP-11 shipped scanner repair and current review scope (2026-10-04)

Lane b211scan repairs the product scanner against frozen OSS
`9334141d420f8a32393f206102c5b8b4a1b0b609` (tree
`f78d25308bd4cc012f129a86df8ff537699712df`) and Cloud
`50eb909aa70298e16daca533a6b3a4f5b63ffeae` (tree
`9f9c7c813af08d94da4f2f079cc60ef93b1b89d5`). Tooling source identity is separate
from these runtime inputs; later runtime heads inherit no semantic approvals.

The first shipped failure was exit 2 on the exact synthetic Claude PTY fixture.
Native App C++/headers, storage-helper sources, plist/config and the exact
extensionless macOS installer are now included. Six synthetic/binary fixtures
are excluded only at their exact non-executable blob identities; future siblings,
changed fixture contents/modes, binary source and unknown formats fail closed.
New native/XML formats retain raw lexical candidates where the generic comment
mask cannot prove syntax. The default HEAD scan reads immutable Git objects,
including when Git suppresses working-copy dirt.

Unified patch decoding supports standard paired headers, optional tab timestamps,
multiple sections, additions/deletions and old/new filenames. It preserves physical
patch offsets and source roles, rejects unsafe/unknown paths and malformed/count-
mismatched/overlapping hunks, and retains removed controls when the new path is an
excluded documentation format. Manual ranges use physical patch offsets too.
Changed fragment consumers retain the existing fail-closed assembly gaps.

Current declaration expectations live separately from historical source rules.
They bind the 45 b211-reported symbol expectations plus two additional shipped
prompt-assembly expectations to exact current commit/tree/blob/line/column/hash.
Both platform implementations of nondumpability are retained. These point ranges
resolve declaration presence only; neither expanding a range nor locating a
function grants semantic approval. Historical predicates, rule records and the
747 shipped historical semantic reviews remain unchanged. External Release F
review records are neither imported nor repinned.

The repaired exact scans enumerate 7,094 OSS and 2,936 Cloud candidates with zero
source/fragment/declaration gaps. Counts differ from b211's 9,993 because the
shipped historical tooling/expectations differ and the new native/XML inventory
retains conservative raw matches. This is lexical coverage, not a defect count.
The newly authored current module contains 81 independent runtime-source
conclusions in 26 bounded responsibility scopes (80 OSS, one Cloud). Its author
implemented scanner tooling only and did not author the frozen runtime; these
are source-lane conclusions, not established reviewer-service approval of the
scanner change. Every record has an exact source/anchor binding and explicit
responsibility/acceptance limits. No unlisted anchor inherits a disposition.

Both scans remain exit 1: **9,949 current candidates are still independently
unreviewed**. Retained historical/other-source reviews remain visible but are
inapplicable; missing same-source reviewed anchors explicitly block the gate.
Exit 0 requires complete current semantic disposition and source-rule coverage,
including rejection of removal-required findings. Complete semantic review,
unavailable historical predicates, independent tooling review and all fresh
ordinary/managed MP-10 evidence remain open. No MP-01 through MP-11 item closes.

Evidence, exact commands/resources, independent Git-binding checks and a complete
per-anchor pending review request index live outside the repositories at
`/root/.codex/evidence/browser-resume-20260930/b211scan/`. No Rust build,
provider/runtime/container creation, protocol allocation, push, deployment or
protected-machine contact was performed.

## MP-04 / MP-07 / MP-08 / MP-10 / MP-11 b212 recovery qualification (2026-10-04)

The G2-based b212 lane qualifies recovery against independently supplied release
and builder pins. `deploy/managed-kernel/managed-kernel-recovery-release.sh`
re-verifies the selected signed immutable release before rollback execution or
terminal journal settlement; package/journal pins do not become trust authority.
This is the signed-deployment exception, with no provider/client/protocol fork.
Three fail-first cases reproduced acceptance of a corrupted executable during
interrupted activation, committed replay and terminal replay. The recovery suite
also exercises incoming-image removal, publication interruption, foreign-command
rejection and a synthetic signed B-to-new-to-B-to-new cycle with state inode and
history/profile-marker continuity. Shared fixtures live in the named
`scripts/lib/managed-kernel-upgrade-fixture.mjs` responsibility module.

These are Linux-root fixtures with synthetic binaries, systemd, health and
provider state. They do not prove execution of historical B tooling or live VM
acceptance. Exact independent review, signed successor publication and authorized
VM/Cloud/provider/cleanup evidence remain open. The detailed scope and owner-side
prerequisites are in
[`MANAGED_PATH1_UPGRADE_RECOVERY_VALIDATION.md`](MANAGED_PATH1_UPGRADE_RECOVERY_VALIDATION.md).
No MP item is closed by this source qualification.
## MP-07 / MP-09 / MP-10 / MP-11 b214 shutdown observations (2026-10-05)

OSS base is merged G2 `358491d662330aff538bbd6d6450391332f62ac2`.
This lane changes the Node shutdown capture, not Cloud shutdown policy, kernel
runtime behavior or a serialized client/relay contract. The twelve existing
scenario policies are retained. Keep-running observation now extends through
the cancelled deadline plus 120 seconds; its minimum driver budget is 1800s.
Automatic and manual STOP observations retain the initially observed operation
and revision through manager retries. Even a pending STOP created before its
idle deadline fails the automatic observation. Safe projected operation changes,
operator acknowledgement times and workflow/cleanup read coverage survive state
deduplication; neither operator Enter nor a successful projection read proves
a real UI action, kernel heartbeat or admission fence.

The exported driver provides an optional bounded `observeBeforeCleanup` barrier
for a reviewed coordinator bridge to collect independent power/storage/context
receipts and exercise normal STOP/start persistence before DELETE. Callback
results are discarded; timeout/failure leaves the workflow incomplete and
preserves the existing cleanup reserve. This is drill wiring, not another
lifecycle authority or a new managed-runtime exception.

Six regression cases fail against the unchanged G2 capture. The expanded Node
shutdown suite passes 41/41 without skips using virtual clocks and owner-IPC
fixtures only. The unchanged activation/recovery/upgrade/service-policy Node
fixtures pass 130/130 without skips using synthetic releases and mocked host
services. No VM or staging was contacted. Available builder2 Cloud
`f6cfd0066d75844dbab795cdf715789ec5fa37d6` is stale/unpaired; no paired Cloud
result is claimed. The shutdown-trigger drill and its runbook were retired with the Cloud
rental controls. Public command,
source, resource and cleanup receipts remain external under
`/root/.codex/evidence/browser-resume-20260930/b214/`.

MP-07 signed deployment/rollback, MP-09 real timers/fences/no-ACK/UI triggers,
MP-10 ordinary-versus-managed/fresh-machine comparison and independent provider,
Cloud/relay absence, and MP-11 final-source semantic review remain OPEN.
Historical signed F observations are not relabelled as G2 evidence.

## MP-07 / MP-02 / MP-10 / MP-11 managedfix recovery scope (2026-10-03)

Based on OSS main `f1c402b82aa0053bb69f0f8fffe04b06e02a5c73` (signed F
runtime `9e9bea265bc334db47bc0a9c58b85779f0ee6a7c` remains a separate identity).
The root update wrapper discarded its archive before health admission and
removed owned extraction even when an activated journal remained. Offline
fail-first execution reproduces that loss. Recovery now precedes extraction,
retains pending inputs, and uses the existing signed transaction to settle the
original attempt without activating the target again. A stopped updater's
persisted attempt can launch recovery before another Cloud poll. The internal
`CHARIOX_MANAGED_UPGRADE_RECOVER_ONLY` selector and `validate-update-recovery`
helper belong to the signed-deployment exception; neither changes provider
execution or a serialized client contract. Recovery checks the root journal's
exact Cloud update ID and from/target digests before service mutation. Unsafe,
foreign, oversized, and symlink identities fail closed.

MP-07's unexpected first systemd restart caller remains unknown: mirrored
managed8 journals retain labels, not its initiating message. MP-02/MP-10's raw
4,358-byte broker failure was discarded. Signed F's actual container runtime
script/binary pass isolated local startup both unbound and with a complete
product-created Room/slice binding, with the provider probe enabled. This
narrows the investigation but does not reproduce managed broker/rootless
provisioning or establish a Room startup fix. No corresponding broker policy
change is justified by these results.

Focused shell/Node checks and evidence are under
`/root/.codex/evidence/browser-resume-20260930/managedfix/`. Compiled Rust,
independent exact-head review, effective managed service policy, signed G
B→G→B→G and interruption/reboot drills (including legacy target releases),
and fresh ordinary/managed comparisons remain required. No MP item is closed.

## MP-02/MP-08/MP-11 parity3 source correction (2026-10-01)

This lane starts from release B OSS `b37f4504e4ce040a2d6c35dc56475315defbc861`.
Its runtime checkpoint is `ead7d3d89a9d80377a2f9f60513715b3d3bd9780`.
The Cloud branch starts at B `94fda0ec`, then fast-forwards to frozen C
`d42bd5f0d2dbdef1b9cb9536085573f442cffab8` for the existing interactive
request prerequisite. Cloud runtime correction is
`d0638173d10e1fa6040741d72da455d9847b4322`; fixture head is
`48b05016d559d31468d068a817e40ef5b37a36f3`.
Only this lane's fix commits should be integrated; prerequisite C history is
already in the coordinator aggregate.

The wp06 findings were confirmed against source before correction:

- MP-08/MP-11 supervisor backend responses retained 1,260 seconds even though
  the kernel-side socket had no read deadline. The supervisor now clears
  inherited read timeouts, retains a 30-second request-write guard, and keeps
  framed EOF/error and lease-loss supervision. Actual socket regressions cover
  delayed runtime/archive/build replies, lease retention, EOF loss and stale
  generation draining. The existing process handoff fixture also delays its
  reply after clearing an inherited 40 ms read timer. These bounded tests do
  not establish a real 21-minute Docker build or a signed release run.
- MP-02/MP-08/MP-11 ready CLI enrollment bypasses managed preparation and
  resolves the alias to its runtime Machine ID before common session launch.
  Explicit workspace/worktree/Project/worker/slice choices therefore avoid
  the transferred-primary rewrite. Initial/pending enrollment still applies
  its transfer defaults.
- MP-02/MP-08/MP-11 Web retains the ordinary enrolled Machine option and all
  its authorized kernels. Readiness checks the selected kernel. Existing-ready
  preparation connects that selected target, preserves workspace, worktree,
  Project, execution worker and slice choices, and bypasses transfer defaults
  and the obsolete transferred-Project setup binding.
- MP-08/MP-11 every interactive Web slice request uses the connected client's
  actual advertised protocol. Create-and-start rejects before CreateSlice;
  raw start requests reject before StartSlice. Legacy/unknown/noninteger
  advertisements receive an upgrade action to protocol 371. Intentional
  noninteractive requests retain their prior shape. The kernel continues to
  own export review; clients introduce no approval authority.

MP-11 provisional rules rebind eight inspected scopes and add three explicit
supervisor/admission scopes. Historical independent reviews and all original
removal findings remain unchanged. Even unchanged transfer-default blobs need
new review because their caller reachability changed. Source classifications
are implementation observations, not independent semantic approvals. The
scanner remains fail-closed on unreviewed candidates and the three unavailable
historical predicates; signed deployment and mandatory shutdown remain the
only exceptions.

MP-08/MP-11 focused verification: CLI/shared room-list suites 280/280,
Web affected suites 235/235, scanner 148/148, all zero skips; Web typecheck
passes. The extracted production Rust socket seam passes 4/4 after its fail-first
1260-second assertion. Final compiled supervisor suite passes 9/9 plus its explicitly spawned child
probe (0 ignored), including the delayed actual supervisor handoff. The final
built-Web suite passes 4,913/4,913 with zero skips. Both exact source inventories
have zero audit gaps and remain RED on independent semantic admission (OSS
6,226 and Cloud 2,877 unreviewed candidates). Cleanup and artifact/source hashes
are retained externally. Earlier diagnostics remain retained; none of these
results closes an MP acceptance item.

MP-08/MP-11 runtime files changed:

- OSS: `apps/kernel/src/managed_bootstrap/supervisor.rs`,
  `apps/cli/src/waiting-room-controller.ts`,
  `packages/kernel-client/src/waiting-room-runtime-placement.ts`.
- Cloud: `apps/web/src/kernel/browser-kernel-client.ts`,
  `apps/web/src/kernel/slice-requests.ts`,
  `apps/web/src/terminal/slice-launch-helpers.ts`,
  `apps/web/src/terminal/slice-slash-command-runtime.ts`,
  `apps/web/src/terminal/slices-panel-controller.ts`,
  `apps/web/src/terminal/freeform-slice-actions.ts`,
  `apps/web/src/terminal/freeform-agent-dialog-controller.ts`,
  `apps/web/src/terminal/waiting-room-session-start-controller.ts`,
  `apps/web/src/terminal/waiting-room-managed-environment-launch-controller.ts`,
  `apps/web/src/ui/waiting-room-runtime-placement.ts`,
  `apps/web/src/ui/waiting-room-launch-readiness.ts`.

MP-08/MP-11 no serialized shape is added. B retains protocol 370; this lane's
Web gate targets the coordinator's single C protocol 371 / peer 65. Aggregate
C must rebind source provenance and rerun its checks. Independent exact-head
review, signed C artifacts, effective host policy, the real long-response
ordinary/Path-1 comparison and the complete MP-10 fresh-machine matrix remain
open. Evidence is outside repositories under
`/root/.codex/evidence/browser-resume-20260930/parity3/`.

## MP-11 out-of-scope follow-up, lane mp11b (2026-10-01)

This follow-up starts from the independent review commit
`f3dfb5bce3f3034e29b4f72c2549838d0bf984f3`. It reviews the same frozen
OSS `686ec57d5e46cdd46e723155b7eb89f6f25202a2`
(tree `60dadc622701c79c63ef5d3bb6c5ff1006244aac`) and Cloud
`06cd95fda1fc07f9dd37a12727f6ed4e5a4adeb2`
(tree `d67400efc1591db7a7f47572517cae3264277f47`). The runtime and protocol
identities remain those frozen sources; the follow-up changes inventory rules,
review data, scanner tests and this ledger.

Reading the actual source added 39 exact-blob, bounded scopes across all 12
investigation patterns. Their 254 independently dispositioned anchors comprise
219 previously unreviewed candidates and 35 new declaration anchors. The
original 493 reviews retain identical report records. Each new review binds
commit, tree, path, blob, line, column, symbol, category, selector and context
hash. Pattern membership grants no approval to candidates outside these scopes.

| MP-11 updated exact scan | Candidates | Reviewed scoped | Removal required | Unreviewed |
| --- | ---: | ---: | ---: | ---: |
| OSS 686 | 6,218 | 627 | 50 | 5,591 |
| Cloud 06cd95fd | 2,870 | 120 | 15 | 2,750 |
| Total | 9,088 | 747 | 65 | 8,341 |

### MP-02/MP-08/MP-11 new client findings

Six scopes add 28 removal-required anchors for three source issues. The Cloud
projection issue extends the shared-client finding from the previous review.
The concrete fixes below belong to later runtime implementation work.

| MP-02/MP-08/MP-11 first failing source seam | Concrete correction |
| --- | --- |
| Cloud ready-machine kernel narrowing: `apps/web/src/ui/waiting-room-runtime-placement.ts:47,109` replaces the ordinary enrolled-machine option and lists only recorded `runtimeKernelId`. `apps/web/src/ui/waiting-room-launch-readiness.ts:101` also forces reconnection to that home kernel. | Use the common authorized kernel list and selected-target readiness for ready enrolled machines. Keep pending deployment separate. Compare two eligible kernels and retain the explicit second selection. |
| CLI ready-machine launch rewrites user choices: `apps/cli/src/waiting-room-controller.ts:394` enters managed preparation for every managed reference. `waiting-room-managed-environment-launch-controller.ts:245,304` returns the original transferred workspace/worktree/Project and restricts setup to it. `cli-waiting-room-composition.ts:547` applies those defaults and removes selected worker/slice choices before common activation consumes them. | Route already-ready enrolled machines through ordinary session launch. Use transferred targets as initial defaults; preserve explicit cwd, worktree, Project, worker and slice choices through common setup and activation. |
| Cloud ready-machine preparation clears the selected execution worker: `apps/web/src/terminal/waiting-room-managed-environment-launch-controller.ts:326` recognizes a bound ready selection, then clears `selectedExecutionKernelRef` at line 370. | Preserve a valid explicit worker on the already-ready path; apply initial defaults only for deployment or an actual user machine change, with common directory validation. |

The pinned-source reproduction executes the actual Cloud projection and ready
transition, plus the actual CLI existing-machine preparation controller, with
synthetic identities and callback responses. It reproduces a missing second
kernel, the original transfer workspace overriding the selected workspace, and
a cleared execution worker. CLI composition and launch readiness are traced
in source. These checks establish reachable source seams, not a live
ordinary-versus-managed parity comparison.

### MP-11 bounded common behavior and exceptions

The other 33 scopes distinguish common behavior from explicit topology or
permitted exceptions. The common PTY marker means Chariox process ownership;
it is set for every owned provider run. Provider preparation/path translation
branches inspect actual isolation arguments and leave ordinary/Path-1 runs
unchanged. SCM inventory uses ordinary HOME/XDG/GH inputs when the isolated
provider-home selector is absent; the Path-1 launchers remove that selector.
Publication `protected_paths` are URL overlay policies, and Live Sync
`managed` is a user-selected shared session mode.

The checked-in shared-host unit explicitly selects its separate topology.
Broker/rootless/quota service hardening affects independently launched helper
principals; ordering does not make those services ancestors of provider runs.
Those scopes do not approve the downstream broker runtime differences already
marked for removal. Inner-slice launcher and HOME handling remain explicit
slice behavior. Deployment/catalog/admission/control-file repair scopes and
mandatory activity/quiescence shutdown scopes describe the two permitted
exceptions. Negative rebuild/validation guards and a synthetic projection
fixture supply source evidence only. Installed service overrides, native live
behavior and fresh-machine acceptance remain unverified here.

Focused scanner validation passes 142/142 without skips. New per-scope tests
retain candidates on blob drift, reject synthetic-source approval reuse, and
leave out-of-range candidates unreviewed. Every frozen review is tested for
anchor and source-identity drift. The fixture now replaces a tracked entry
when rewriting a file, matching Git's unique-path tree semantics. Independent
receipt verification checks all 254 new contexts against pinned blobs and
preserves all prior reviewed records.

Both scans still exit 1: 65 removal-required and 8,341 unreviewed candidates
remain, with zero unresolved source audit gaps or unapplied same-source
reviews. Other-repository reviews remain pending in each individual scan, as
do the three historical predicates. The tool bundle SHA-256 is
`b753c5342720250b31f3c4d7365a89fab5b6d4b7c14fce083cb312fe31ce8e10`.
External evidence under
`/root/.codex/evidence/browser-resume-20260930/mp11b/` contains exact reports,
bounded source excerpts, reproduction code/results, per-pattern remaining
candidate triage and command/resource receipts. MP-01 through MP-11 remain
open; the remaining source review and canonical fresh-machine matrix are
still required.

## Independent MP-11 source review (2026-10-01)

The independent MP-11 lane reviewed the original 90 scopes against their actual
pinned Git blobs, then added five scopes found during out-of-scope pattern
triage. Sources remain OSS `686ec57d5e46cdd46e723155b7eb89f6f25202a2`
(tree `60dadc622701c79c63ef5d3bb6c5ff1006244aac`) and Cloud
`06cd95fda1fc07f9dd37a12727f6ed4e5a4adeb2`
(tree `d67400efc1591db7a7f47572517cae3264277f47`). The review tool is based on
`d1018422ddc15e0ebdde748ec08e631ed08d3fe9`; that tool identity is separate
from the reviewed runtime identity.

`apps/cli/scripts/lib/managed-parity-semantic-reviews.mjs` records the lane's
independent rationale per scope and frozen candidate anchors through the
scanner's existing disposition mechanism. Each record binds commit, tree,
path, blob, line, column, symbol, category, selector and context hash, with a
unique review ID. Records never derive approvals from live source or rule
classification. All 493 line-context hashes were checked against the pinned
blobs. These are this lane's source conclusions, not an external service review
or a credential-preserving live comparison.

| MP-11 exact scan | Candidates | Reviewed scoped | Removal required | Unreviewed |
| --- | ---: | ---: | ---: | ---: |
| OSS 686 | 6,194 | 421 | 37 | 5,773 |
| Cloud 06cd95fd | 2,859 | 72 | 0 | 2,787 |
| Total | 9,053 | 493 | 37 | 8,560 |

The eight additional candidates are explicit declaration anchors, not changes
to either frozen runtime. All 95 scopes have independent dispositions with no
missing declarations, blob drift or unapplied same-source reviews. The 456
other reviewed anchors describe common behavior, explicit shared slice
isolation, negative sandbox guards, six test-evidence anchors, or the two
permitted exceptions: 74 signed-deployment anchors and 28 mandatory-shutdown
anchors. Shared hosted authentication also covers ordinary enrolled hosts;
explicit Docker-slice isolation is not an additional Path-1 host exception.
Reviews for the other repository remain `pending_source_review` in each
individual report; the three historical predicates still lack independent
metadata. Both reports fail closed.

### MP-08/MP-11 frozen 686 removal findings

Paths below are relative to `apps/kernel/` unless a full path is shown. These
are reachable source differences on the frozen 686 source; no ordinary-success/managed-failure live
regression is claimed. Signed deployment does not cover user slice builds,
mutable archive verification, post-enrollment kernel discovery or diagnostics.

| MP-08/MP-11 finding and first seam | Concrete proposed correction |
| --- | --- |
| Runtime lifetime: `slice-linux-docker/managed-docker-broker.mjs:1549,1673`, `slice/local_docker/broker.rs:36,207`, and provisioner `:664`. Broker nonarchive commands retain 20/21-minute ceilings and broker builds inject 1,200 seconds; ordinary builds wait under owned cancellation. | Remove placement-selected total deadlines; use one common operation ownership/cancellation policy. Compare long healthy and silent builds plus interrupted producer settlement (also MP-10). |
| Preverification cancellation: `slice/local_docker/state.rs:231,990` versus broker `:774,795` and `managed-home-archive-digest.mjs:6`. Ordinary hashing blocks; managed hashing has asynchronous inactivity cancellation. | Use one descriptor-pinned, bounded-memory progress/cancellation supervisor before restore on both placements. The shared second-reader restore guard already has common policy; it does not fix this earlier seam. |
| Builder/environment selection: `managed-extension-build.py:36,418` and provisioner `:676`. Managed helper strips client builder/endpoint/startup settings and forces `--builder default`; ordinary uses Docker's configured selection. | Define and honor common engine/builder settings after user privilege drop; compare nondefault local builders and credential helpers. Keep privileged helper initialization controls separate from ordinary user settings. |
| Extension output: `managed-extension-build.py:29,354`. Managed helper drains but discards output after 4 MiB; ordinary command guard streams it. | Apply one common streaming/log-retention policy with bounded summaries; preserve equivalent user-visible build diagnostics above 4 MiB. |
| Broker output: `managed-docker-broker.mjs:42,1678`. Synchronous 4 MiB capture can fail a verbose runtime command; ordinary streams command output to logs. | Stream owned output to private logs and bound response summaries. Compare successful producers emitting more than 4 MiB without retaining the whole stream in memory. |
| Forced slice sandbox option: `slice/local_docker.rs:140` feeds provisioner `:951`. Managed placement overrides false and adds capabilities/unconfined security settings; ordinary requires opt-in. | Honor one common slice option/capability negotiation, then compare generated container security arguments with false and true settings (also MP-01). |
| CPU admission: `managed-docker-broker.mjs:559` versus `config/slices.rs:97` and `slice/local_docker.rs:1186`. Broker grammar rejects `0.5`; ordinary config forwards it to Docker. | Share positive Docker CPU validation at config admission and broker verification; compare fractional and invalid values. |
| Environment projection: `slice/local_docker/broker.rs:341` serializes explicit overrides only; broker allowlist `:115` omits documented pids/nofile/free-space tuning from provisioner `:80,81,98`. Ordinary commands inherit those settings. | Promote documented tuning to common typed options and explicitly project/admit the same values in both adapters; compare nondefault settings. |
| Kernel dumpability: `slice/local_docker/broker.rs:150,213`. Only broker-configured kernels apply `PR_SET_DUMPABLE=0`. This finding concerns kernel core/ptrace diagnostics, not assumed provider exec inheritance. | Adopt one explicit common kernel control-memory/diagnostics policy; compare kernel dumpability and separately check provider exec behavior. |
| Ready-machine kernel projection: `packages/kernel-client/src/waiting-room-runtime-placement.ts:67,114`. Managed selection hides the ordinary machine entry and exposes only its recorded home kernel; ordinary selection lists all discovered machine kernels. | Project ready enrolled machines through the common account-authorized kernel list. Retain pending creation/deployment choices without narrowing post-enrollment discovery. |

### MP-11 out-of-scope triage and validation

Every originally unscoped candidate (8,562) was assigned an investigation
pattern. This is triage, not semantic approval; two existing candidates moved
into new scopes, and the eight new declaration anchors are scoped separately.
All 8,560 remaining candidates stay unreviewed.

| MP-11 investigation pattern | OSS | Cloud |
| --- | ---: | ---: |
| Test/fixture regions | 2,842 | 1,273 |
| Validation tooling | 624 | 1 |
| Explicit inner-slice topology | 276 | 0 |
| Shared-host topology | 41 | 0 |
| Deployment/enrollment candidates | 424 | 99 |
| Shutdown/retirement candidates | 43 | 211 |
| Provider/filesystem runtime | 179 | 7 |
| Slice/broker runtime | 112 | 117 |
| Control-plane/client projection | 122 | 347 |
| Other client/protocol projection | 181 | 83 |
| Publication/config fragments | 0 | 34 |
| Common runtime/other source | 931 | 615 |

Focused scanner validation passes 103/103 without skips. New tests retain all
five new scopes on blob drift and check every frozen review against each
anchor dimension and commit/tree drift. Removal dispositions remain failing;
fixture sources cannot reuse current-source approvals. No runtime protocol,
provider process, infrastructure or deployment changed. Exact reports,
per-candidate triage, source excerpts, command/resource/cleanup receipts and
checksums are retained in the reserved builder's external MP-11 lane evidence.
MP-01 through MP-11 remain open pending fixes, remaining independent source
review and the canonical fresh-machine acceptance matrix.

## Provisional source refresh (2026-10-01)

This checkpoint binds the published draft heads: OSS
`686ec57d5e46cdd46e723155b7eb89f6f25202a2` (tree
`60dadc622701c79c63ef5d3bb6c5ff1006244aac`) and Cloud
`06cd95fda1fc07f9dd37a12727f6ed4e5a4adeb2` (tree
`d67400efc1591db7a7f47572517cae3264277f47`). Every rule is rebound to these
sources; no rule reports drift or a missing anchor. Later sections are
historical checkpoints.

Exact scans enumerate 6,186 OSS and 2,859 Cloud candidates. The 90 scoped
rules (77 OSS, 13 Cloud) attach provisional source observations to 483
candidates (411 + 72); 8,562 remain outside these scopes. All 9,045 remain
independently unreviewed, so both reports fail closed with no source-audit
gaps. The full scanner suite passes 97/97 without skips.

The broker-only 1,200-second build limit and the nonarchive outer deadline
remain open MP-08/MP-10/MP-11 parity questions. Independent semantic
disposition and fresh-machine comparison remain pending; this refresh closes
no `MP-*` item.

## Private slice-home archive observation (2026-10-01)

This source checkpoint binds OSS `06c6e23cff4ec2066c073070f925b56938cdb6cf`
(tree `2c446b15d7d42d2562f87b93ca28f2e6713d2bf1`) and Cloud
`1d49ca4042d83471952336b6eda39596c98d65b5`
(tree `d449c321ce7cab2df3b96199c807c6fd5e196674`). Both Cloud pins select
that OSS source. It is an archive privacy candidate with unresolved runtime
policy, not a final parity baseline.

Four new provisional rules inspect common archive dispatch, ordinary direct
stdout capture, broker generation publication and the new stream helper.
The latter helper had no lexical selector exposing its policy, so it now has
an explicit declaration anchor. Two existing image/identity rules are rebound
only across inspected module/line shifts. These observations do not grant
independent disposition or credential-preserving live acceptance.

Paths in this table are relative to `apps/kernel/`.

| Inspected source | Behavior and remaining limit |
| --- | --- |
| `slice/local_docker/state.rs:916–988` | Starts the common helper, delegates broker capture before tar, and removes the owned helper on either result. Ordinary capture uses the named local stream. Existing generation and disk admission paths remain shared. |
| `slice/local_docker/home_archive_capture.rs:1–118` | Creates a new mode 0600 product file, connects tar stdout directly to its descriptor, settles the CLI, syncs/hashes that opened file and removes only its created inode after failure. No helper-layer archive, fixed size ceiling or capture deadline is present. |
| `slice-linux-docker/managed-docker-broker.mjs:62–63,681–686,705–758` | Checks exact state/backup identity and publishes a private generation with size/digest metadata. Its fixed 32 GiB ceiling pre-existed at 3c and remains absent from ordinary capture. |
| `slice-linux-docker/managed-home-archive-stream.mjs:1–65` | Writes chunks into private product state, checks space, hashes/syncs and settles the CLI before removing a partial file. Its default 10 minute deadline now covers tar production; old3c bounded tar and copy separately. |

The fixed managed 32 GiB ceiling and capture lifetime are concrete unresolved
MP-08/MP-10/MP-11 behavior differences. The Rust broker response also retains
a 21 minute I/O ceiling (`local_docker/broker.rs:36,208–209`). These apply to
user slice save/backup, so the signed host deployment exception does not cover
them. Ordinary shared disk admission already reserves 2 GiB and scales with
home size/free capacity (`local_docker/disk_admission.rs:14,59–151`); the
reserve constant alone is not identified as a difference. Policy correction,
review and fresh credential-preserving comparison remain pending.

Focused declaration fixtures were RED 4/4 before the new rules and GREEN 4/4
afterward; the full scanner suite passes 84/84 without skips. These are scanner
binding tests, not runtime policy acceptance. The separate integrated 06c
managed-capture and package archive checks pass 1/1 each; earlier broader results
retain their exact blob/source receipts. No updated native/image or live
archive acceptance is claimed here.

Exact scans enumerate 6,097 OSS and 2,859 Cloud candidates. The 77 scoped rules
attach provisional source observations to 415 candidates, including the
explicit unresolved archive differences; 8,541 remain outside these scopes.
All 8,956 remain independently unreviewed. Both reports fail closed, with no
source drift or missing declaration/assembly anchors. Zero
`removalRequired` reflects missing independent dispositions, not acceptance
or absence of the concrete findings above. Tool bundle SHA-256:
`45251f33556b5465a5ab721422c92c9cad27e9c8872d0118ddd071e8bb9ff1c4`.
External report SHA-256 values are
`e4ef749a39b02cb2b7778d6172ef1a86692cc147b1c19355130cf18f6d876a01`
(OSS) and
`a8f279416753676255751a8b8e21e40a3c5e2c93195a5213403c1d1e9b4e4ef3`
(Cloud). The preceding 8,940 reports and all historical findings stay bound to
their original sources. MP-01 through MP-11 remain open.

## Extension lease recovery correction (2026-10-01)

That checkpoint pair was OSS `2f678b544eef6c3e461a37c88a94033bc0f5eed1`
(tree `2b4a9383b9dbaa8f134fcfc8588f9e7e584ac3e4`) and Cloud
`654f44d6078dfe17af367934b8ae38aa7b4c0555`
(tree `4a050584c36eae9a1b0a0ce2515fddd61f72c1e0`), with both pins aligned.

Exact review5373322153 found that 256 stale extension leases prevented recovery
because the capacity check ran before reclamation. The correction reclaims dead
owned empty leases first and tolerates another helper removing the same stale
entry. Saturation and two actual concurrent helper processes both reproduced
failures before the fix. Helper18, Node11 and archive1 checks now pass without
skips; their counts overlap. Unknown, unowned, nonempty and 256-live-lease cases
remain rejected. The helper rule is re-bound to its inspected524-line blob.

All80 scanner tests pass. Exact pair scans retain6081+2859 candidates,73 rules
and406 scoped observations, with no source drift or missing anchors. All8940
remain independently unreviewed and both scans fail closed. Tool bundle SHA-256
is `7282a9c7b71e523440d5b43aa7c44ebe115e85b0c4364f2741e11f282fe903b3`.
Exact scanner review5373326099 accepted the preceding835 increment by source
inspection; the new binding needs its own review. The6c defect remains recorded
on that historical source and is not waived as parity acceptance. MP01–MP11
remain open.

## Slice recovery and extension reinspection (2026-10-01)

That checkpoint source pair was OSS `6c2630e550335d15e7993d948331afa75454674d`
(tree `eae0ae1495aaac77fc3952655fb60221147b0abc`) and Cloud
`d4bd02e72e79804f690b3058ac5212d3a711a3bc`
(tree `b6152ba717d5ceda9351c35cc5914418799a2813`). Both Cloud pins select
that OSS revision. This pair has not been deployed or accepted for MP-01–MP-11.

Reinspection records the corrected friendly-reference admission and exact
Kernel/Machine recovery through Room guards, agent creation and prompt retry.
The shared worker-context classifier preserves qualified hosted identity and
explicit private SSH compatibility. Restored and lifecycle attachments accept
one exact observed pair, reject ambiguity and retain a stopped private binding
only under the scoped missing-observation fallback. Caller observations cover
provider context, MCP materialization and browser/computer tool routing; they
do not establish correctness of every downstream tool implementation.

Extension observations cover the shared per-creation image/cache identity,
typed Docker image operands, prepared-image broker dispatch and signed helper.
The helper pins caller/source/cwd/socket identity, drops UID/GID and current
capabilities before restoring caller settings, and preserves the full-sudo
caller's existing sudo/setuid authority. Protected subordinate socket groups
are temporary child access. Namespace lifetime, output bounds and owned empty
lease cleanup are inspected. Fresh ordinary/managed comparison remains pending.

The scanner now recognizes explicitly named JSON policy keys in audited ranges,
so the shared Docker image-reference grammar data has concrete source anchors.
The regression failed before the correction and passes afterward, including
exact-blob drift and independently unreviewed behavior. Generic Rust lifetime
anchors and refreshed source fixtures are also covered. All 80 scanner tests
pass without skips.

The exact scans enumerate 6,081 OSS and 2,859 Cloud candidates. The 73 scoped
rules provisionally classify 406 candidates; 8,534 remain outside scoped
inspection. All 8,940 remain independently unreviewed. Both reports fail closed
with no source drift or missing declaration/assembly anchors. The tool bundle
SHA-256 is `6cc4f21c61b5502fb3099e262248f49d272bedb069dd999d9bfa1cfd781a03ed`.
These corrections supersede the corresponding source defects at the historical
65d checkpoint below; they do not close independent semantic or live gates.
Earlier counts, findings and test results retain their original source binding.

## Shutdown deadline and activity audit (2026-10-01)

MP-09 and MP-11 remain open. Two additional exact-blob observations inspect
Cloud `8e9c24e4be0e87062343f60cda66f4c153539f91` shutdown deadlines and
activity/enrollment reconciliation. An enabled idle deadline retains the maximum
of minimum runtime, time since the idle transition plus its configured delay,
and the warning interval. Repeated unchanged idle reports preserve that deadline.
Active reports clear it. Signed reports bind the confirmed kernel and active
Machine, reject regressing transitions and ignore already accepted sequences.
Expired enrollment cleanup requires the current revision's terminal,
nonretryable create operation before it records an idempotent delete operation.

These are provisional observations of the allowed shutdown/deployment lifecycle.
They do not inspect the full downstream quiescence/provider-stop chain or prove
live timing, restart, cancellation, or every configured shutdown trigger.
Manual shutdown declaration candidates now carry MP-09 explicitly; the new
inventory regression fails before that correction and passes afterward.

The full scanner suite passes 78/78 without skips. Exact OSS65d/Cloud8e9 scans
now enumerate 5,995 + 2,859 candidates, including eight new declaration anchors.
The 55 rules provisionally classify 325 candidates; 8,529 remain outside scoped
inspection. All 8,854 remain independently unreviewed, both reports fail closed,
and no expected declaration/assembly gaps were found. Tool bundle SHA-256 is
`c967da536f4b07f363c95d54b294a5051809acaa87aef8292be8798f532cbf18`.
The preceding scanner head9650 received independent review5372055977 with no
actionable findings; this later audit increment requires its own exact review.
Historical source counts and defects below retain their original source binding.

## Caddy heredoc token boundary correction (2026-09-30)

Review [5371953727](https://github.com/charioxai/chariox/pull/664#pullrequestreview-5371953727)
found a heredoc followed immediately by a quoted token could hide an active
selector. The mask now ends the heredoc at the first marker, matching the pinned
upstream lexer's token transition instead of requiring a marker-only line.
It also preserves the upstream rule that CR is ignored in an unquoted opener.
Four failing regressions cover adjacent backtick/double-quoted multiline tokens
and CR-split openers. All 77 scanner tests pass after correction; this does not
close any runtime or independent semantic acceptance gate.

## Fragment lexical completeness correction (2026-09-30)

Review [5371819365](https://github.com/charioxai/chariox/pull/664#pullrequestreview-5371819365)
found that a nested JavaScript template in a verified fragment assembly could
make the generic comment mask hide an executable selector in the next fragment.
An adjacent regular-expression literal has the same problem. Both cases execute
as valid JavaScript in the regression fixtures.

Verified ordering now permits reconstruction and physical source mapping only.
All fragment assemblies retain raw candidates, including apparent comments,
with `unparsed_fragment_assembly` lexical context. Independent semantic review
must distinguish executable controls from comments. Unknown assembly consumers
still produce an explicit assembly gap. This avoids claiming JavaScript parser
accuracy from the comment mask. Existing source inspection and independent
approval remain separate requirements.

The four new regressions fail before this correction and pass afterward for
both `.tsfrag` and `.mjsfrag`; the complete scanner suite passes 73/73. Earlier
scan counts below retain their original tool binding.

## Current namespace and adjacent-control audit (2026-09-30)

Inspection input OSS `65d381d3184bd1e8e3630e6de081d9b62be0646f`
(tree `ab7ca6c5843217472b92c53fae4867b19021bf6a`) is paired with Cloud
`8e9c24e4be0e87062343f60cda66f4c153539f91`
(tree `99ac389af57b26025562712f24d6580bc73ff519`). Cloud's runtime source
is unchanged from its namespace publication `97893503`; the later changes
bind the OSS pin and nonce wording. These are source snapshots, not a deployed
or accepted A/B release pair. Later fixes must be re-inspected at their exact
blobs and do not inherit these classifications.

This continuation inspects 17 current rules / 56 candidates. The other 36
rules / 233 candidates carry older scoped observations only where their exact
inspected blobs remain unchanged. All observations are provisional and their
independent dispositions remain pending.

| Current inspected family | Rules / candidates | Concrete shared policy and limits |
| --- | --- | --- |
| Per-creation worker namespace, persisted records and physical worker references | 3 / 10 | New LocalDocker refs hash the authenticated Machine plus an owner/name/fresh-nonce tuple. Replay retains refs; starting hosted workers must match their canonical Kernel. Shared parent Machine IDs are excluded from worker lookup/collision aliases. Friendly execution alias admission remains defective. |
| Hosted owner/profile checks, token request and installation/refresh | 3 / 13 | Canonical worker subject, recorded owner Kernel/Machine, profile Machine, key thumbprint, one owner target, exact actions and expiry are checked through shared token and peer paths. Hosted slices receive no home Cloud profile. Parent-Machine registration does not clear downstream recovery placement. |
| Signed relay caller projection | 1 / 2 | Signed slice workers retain Kernel authority for owner confirmation/refresh; ordinary signed home Kernels retain the existing Machine projection for execution leases. Relay remains transport. |
| Rust/provisioner/inner-kernel identity projection | 3 / 11 | Canonical daemon ID is separate from display alias. Hosted workers use the signed parent Machine; private workers keep their synthetic Machine. Docker-slice isolation is distinct from Path-1 host placement. The routable alias and broker capability defects below remain open. |
| Cloud reserved namespace and recovery shape | 2 / 10 | Reserved subjects must have the exact 135-character Machine/creation hash form and belong to the authenticated Machine. Bootstrap/runtime/recovery shapes require one owned parent target; first-claim ownership is immutable. Client/discovery and account/session policy remain shared. This does not approve the paired OSS runtime. |
| Binding refresh, Room preflight, agent admission and prompt retry | 4 / 7 | The inspected producers/consumers expose the two confirmed shared runtime defects below. They are inventoried as defects, not allowed deployment differences. |
| Path-1 broker extension admission | 1 / 3 | The normal live user capability reaches the Path-1 broker and is rejected before provisioning. This is a confirmed host-placement capability difference, outside the locked deployment/shutdown exceptions. |

Three concrete defects remain at these inputs:

| Defect | Exact production evidence | Current disposition |
| --- | --- | --- |
| Stale slice recovery can change physical Room | `app/remote_agent_binding.rs:78-105,1106-1140` chooses an eligible Kernel by the shared parent Machine; `runtime/state/remote_prompt_worker_submission_runtime.rs:580-611` replaces pending dispatch after refresh. | Open at OSS 65d; two sibling hosted slices can select the lower-load foreign Room. A canonical namespace alone does not pin recovery. |
| Friendly execution alias bypasses slice admission | `slice/local_docker.rs:1132-1134` registers `slice:<name>`; `slice/store.rs:1359-1379` and `runtime/state/room_environment_placement.rs:12-47` do not resolve it; `runtime/session_actor/store/agent.rs:175-203,262-327` skips physical guards when lookup returns None; `app/remote_agent_binding.rs:661-699,1462-1500` still routes the alias. | Open at OSS 65d; public alias targets can bypass Room/worktree/attachment protections. |
| Ordinary extension Dockerfile rejected on Path 1 | Path-1 unit `chariox-path1-managed-bootstrap.service:24` selects the broker, supervisor `spawn_with_broker_lease:462-497` hands it to the kernel, `local_docker.rs:131-134,1190-1192,364-391` forwards the live configuration and chooses broker versus direct execution; broker `validateProvisioner:437-513` rejects it. Direct provisioner `build_image:766-779` accepts the same extension and context. | Open at OSS 65d. Synthetic actual broker validation returns 0 without the extension and 1 with it; the production build function with Docker dependencies stubbed forwards the extension successfully. No Docker/service/live operation was used. |

The recovery/alias findings are recorded in independent
[PR475 review 5371351709](https://github.com/charioxai/chariox/pull/475#pullrequestreview-5371351709).
The extension rejection was found by this scoped source audit and traced through
the actual Path-1 selection path. Implementation work elsewhere is not credited
as closure here. Reviewed fixed source, aggregate compatibility, live Room
placement and ordinary-versus-Path-1 evidence are still required.

New identity generation prevents the historical same-local-name collision by
inspection. Existing hosted legacy/foreign refs are rejected before token or
container work; they are not silently migrated. Private/SshDocker explicit refs
remain compatible. That source contract does not prove recovery of every
persisted legacy slice, and explicit replacement is not a release-upgrade or
reimage acceptance substitute.

Actual scans enumerate OSS 3,605 files / 5,995 candidates and Cloud 2,708 files /
2,851 candidates. The 53 rules provisionally classify 289 candidates; 8,557
remain outside scoped inspection. All 8,846 candidates are independently
`unreviewed`, both reports exit 1 / `status=fail`, and each retains three
historical predicates pending review. Zero accepted `removal_required`
dispositions does not negate the three concrete source defects above.

Both reports have zero known missing declaration/assembly gaps; Cloud retains
four verified sorted `join("")` fragment families. This is a scanner
completeness check for those known anchors, not a complete semantic audit.
Named shell functions and the broker allowlist now receive manual declaration
candidates where lexical patterns were blind. The declaration forms were first
reproduced against actual 65d source (RED 59/62). Pinned declaration excerpts
retain base-independent scanner regressions (GREEN 62/62); exact-blob semantic
observations remain bound to the separate source scans.

The independent SQL finding in
[PR664 review 5371276413](https://github.com/charioxai/chariox/pull/664#pullrequestreview-5371276413)
was also reproduced and corrected: matching dollar delimiters, nested comments,
E strings and doubled quotes preserve physical anchors. Plain-string backslash
settings are treated conservatively. Dollar quotes cannot open inside unquoted
identifiers; that adjacent regression was validated with in-memory PostgreSQL
and remains an unreviewed inventory candidate. The tool now binds five modules,
including its named SQL lexical module, with bundle SHA-256
`5ff4ff0c35abc2f0f02c1dc23dea9bc301f68feb11e19f031d4717179c53e2c3`.

Public RED/GREEN, exact scan summaries and the extension reproducer are retained
under
`/Users/miguel/.codex/evidence/browser-computer-use/resume-20260930/mp11-source-audit/`;
full reports remain in the matching Hetzner evidence directory. This continuation
performed no Cargo/Cloud builds, live host or credential inspection, deployment
or independent-reviewer communication. Remaining provider/path/service/client
branches, mandatory shutdown execution, effective host policy and fresh
ordinary-versus-Path-1 matrix evidence remain open; no MP gate is closed.

## Retained 0e/a8 scoped source audit (2026-09-30)

This pass inspected selected production rules at OSS
`0e250d53977a49a73c3c3ee0f9251d9f9febe712` (tree
`2eb9c83eea61354e2b138a0f915cb63021f8ca18`) and Cloud
`a8f5ee1bc80f13f508cf950752d779399df1aa55` (tree
`a19f0ba226f49e170d9b01e122a0eac68918ac8c`). These are pinned inspection
inputs, not a claim that evolving integration heads or release artifacts
remain equivalent. The retained d3 rows below describe their historical source
only. Cloud later published `97893503c70af4997444bd1172bf46374b283f0a`
(tree `14bfdd80b6ed543b02fdadef5c1b989e4c8be6f8`) with the namespace
correction. Its combined OSS/Cloud semantics remain **pending revalidation**;
the a8 rules and defect observations below are not current-aggregate approval.

The scanner's named source-rule module binds every provisional observation to
an exact Git blob. Partial-file observations also bind inspected line ranges:
unrelated functions and inline tests receive no classification from that rule.
Changed blobs report `source_drift`. Declaration candidates cover policy
helpers and closed data shapes that the lexical selector patterns miss.
These observations never grant independent semantic disposition.

| Inspected semantic family | Rules / candidates | Concrete ordinary-versus-managed classification |
| --- | --- | --- |
| Release evidence, attempt storage and bounded extraction | 3 / 14 | Signed deployment admission: identity/digest/terminal outcome binding, exact owned attempt cleanup, bounded safe archive staging. This is the permitted deployment difference; it does not select provider runtime. |
| OSS account pairing and terminal authority | 3 / 4 | Shared Cloud account/session or machine-qualified terminal capability. No managed-profile exception or durable profile mutation is introduced by these helpers. |
| Cloud pairing control, explicit revoke and logout receipt | 4 / 7 | Shared Bearer/account operate admission; exact identity-bound ACTIVE session cleanup; receipt acknowledges only an already committed matching explicit revoke. Browser-only/unrelated sessions remain distinct. |
| Cloud machine credential, token and presence authority | 4 / 12 | Shared exact account/machine/realm/canonical-target ownership. Inner-slice subject mapping has the open collision described below; this family is not cleared for acceptance. |
| OpenShip patch0016 publication controls and co-location proof | 2 / 14 | `strict-publication-v1` selects a separate publication container's network, read-only binds and HostConfig; co-location HMAC is control-plane health proof. Neither selects the Path-1 host provider service. |
| Official provider adapters, ordinary scrub and bounded probes | 4 / 60 | Common official harness planners and cwd preflight; ordinary/Path-1 branch returns the provider program unchanged after common control-env scrub. Utility capture has shared deadline/output/read budgets. Shared-host namespace internals remain outside this scoped observation. |
| Directory discovery and exact control-state protection | 2 / 26 | Common canonical cwd/repository preflight protects kernel state and five slice-control children; slice root/development/siblings remain eligible. Explicit server repository root is a discovery input, not a provider allowlist. |
| Bootstrap topology, verified kernel launch and Path-1 unit source | 5 / 72 | Explicit deployment topology; verified kernel uses ordinary process HOME/login PATH and no provider isolation roots. Private broker handoff is a kernel slice capability. Source units have no provider `Protect*`/`Private*`/namespace restrictions; installed units/drop-ins remain unverified. |
| Room-list placement | 1 / 8 | Deployment-control projection of exact server machine/kernel readiness and revisions. Ready placement selects the ordinary canonical kernel; no prompt/session authority fork is added. |
| Bootstrap machine profile and persistence | 4 / 15 | Strict exchange shape has no CloudSession/operator token. Conversion clears client identity/session token/expiries; persistence replaces the profile and clears previous direct relay token/url. Worker exchange/restart validates receipt identity binding. |
| Selected provider/Extension context export | 5 / 8 | Official provider auth-file whitelist and closed Extension/dependency payload exclude automatic daemon Cloud-profile export. SourceKernel deliberately transfers an encrypted user vault; arbitrary user-authored secret contents were not inspected or certified. |
| Historical shared slice canonical-identity defect at 0e/a8 | 2 / 3 | Local `slice:<name>` defaults were used as account/realm-wide Cloud subjects; separate ordinary or managed machines with the same local name contended for one immutable owner. Cloud 978 changes admission; combined identity mapping and parity evidence remain pending. |

The actual scans completed: OSS enumerated 3,598 files and 5,958 candidates;
Cloud enumerated 2,708 files and 2,848 candidates. The 39 scoped rules classify
243 candidates provisionally; 8,563 candidates remain outside this inspection.
All 8,806 candidates still have `semanticDisposition=unreviewed`, and both
reports exit 1 with `status=fail`. Each report retains three historical
predicates pending source review. Zero `removal_required` means no accepted
independent findings were recorded; it is not acceptance.

Cloud unified patches, Caddy/SQL files and assembled TypeScript/JavaScript
fragments are now inventoried explicitly. Added/removed/context lines retain
physical patch and embedded source identities. A patch hunk can begin inside
a literal/comment whose opener is omitted, so partial patch source retains
unstripped lexical candidates with `unknown_patch_fragment` context.
Apparent comments are not silently omitted or treated as production findings.
Exact inspected assembler/caller blobs reconstruct four Cloud fragment families
with sorted `join("")` semantics before lexical processing, preserving physical
path/blob/line/column and split-match segments. Unknown/changed consumers and
missing expected declarations produce explicit unresolved source-audit gaps.
Both actual pinned reports have zero such gaps; this does not review their
semantic candidates.
The tool identity binds the entrypoint, parser, fragment-assembly and source-rule module hashes;
this scan used bundle SHA-256
`a508912ea82d5c676d41d1ecfd6827efb155792b5b989fbe7de89e1710a9b543`.

Focused scanner execution passes 49/49, including exact-range/test separation,
generic helpers, data-shape candidates, source drift, patch gaps and unknown
starting template context. Both added and removed patch views reproduced the
independent inter-hunk finding RED before correction. Complete synthetic old
and new JavaScript also proved the same-hunk template selectors were executable.
Retained external evidence is under
`/Users/miguel/.codex/evidence/browser-computer-use/resume-20260930/mp11-source-audit/`;
full pinned scan reports remain under the matching Hetzner evidence directory.
No Cargo build, Cloud image build, live host inspection or fresh-machine
acceptance was performed by this source audit.

The historical slice gap at these pinned inputs spans `SliceStore::create` in `slice/store.rs`,
`hosted_cloud_slice_relay_token` and
`activate_hosted_slice_relay_token` in
`runtime/slice_command_executor/lifecycle.rs`, and
`authorizeMachineRuntimeToken`/`claimKernelOwnership` in Cloud
`runtime/machine-scope-repository.ts`. Cloud 978 publishes canonical machine-qualified admission and owned-parent
tests; OSS mapping, persisted-ref compatibility and relay projection still need
the exact combined source/test checkpoint and reviewed A/B release pair.
This inventory does not claim the historical Cloud finding remains unfixed at
Cloud 978 or that the full parity gap has been closed. Old e1/b375 artifacts remain historical and cannot
automatically serve as final parity baselines.

Uninspected work includes the remaining shared-host/provider namespace body,
runtime retry/relaunch/prompt/permission/history flows, broader worktree
operations, current Cloud managed lifecycle/shutdown, and web/native client
behavior outside these named regions. The imported user vault is an explicit
opaque secret boundary. Effective service/drop-in policy, provider ancestry,
runtime resources, shutdown triggers, and fresh ordinary-versus-Path-1
comparison remain live gates. Independent semantic disposition and MP-01
through MP-11 remain open.

## Retained scoped OSS source audit (2026-09-26)

This section carries forward the source-family audit recorded in commit
`b221f2c626df8c55a07003cd491b0bdce58e5220` and its follow-up
`bcfa97e6953ece7086d15a23bd6047418857b51e`. That audit used OSS baseline
`dbfebe394707c7b5c85a2ee02aa5999e5e9e44b4`; other source families were not
re-audited at the published baseline above. Cloud findings retain their older
baseline and are stale. No MP gate is closed by this source inventory.
The current `d3f47513bda80ea222b6cd7e4d1e6b9d106038b9` follow-up re-read the
locked MP-01 through MP-11 ledger and refreshed only the Path-1 bootstrap,
kernel broker/provider environment boundary, release exporter/installer, and
OSS auto-stop policy projection described below. Rows marked `Current d3` are
source inspection at that exact aggregate; unmarked rows retain their earlier
audit baseline. Cloud behavior remains stale and uninspected in this pass.
`managed_bootstrap/`, `provider/`, `runtime/`, and `git_worktree_placement.rs`
abbreviate `apps/kernel/src/`. Deployment scripts, verifier, and unit names
abbreviate `deploy/managed-kernel/`; `provision-linux-docker-slice.sh`,
`docker/`, and the AppArmor profile abbreviate
`apps/kernel/slice-linux-docker/`. `waiting-room-*` and
`cli-waiting-room-composition.ts` abbreviate `apps/cli/src/`; the full
`packages/kernel-client/src/` paths are shown. Swift kernel models/requests
abbreviate `apps/ios/CharioxPackage/Sources/CharioxFeature/Kernel/`, and Swift
command/state files abbreviate `apps/ios/CharioxPackage/Sources/CharioxFeature/State/`.

### Source fixes and remaining acceptance

1. The local placement fix protects only five slice control subdirectories.
   The retained audit found the configured Path-1 slice root was not filtered.
   Agent commit `347b823c4f55855a7d91fc127fc53314d98cdd3b` adds only
   `runtime`, `states`, `backups`, `defaults`, and `logs` below
   `CHARIOX_SLICE_ROOT` through the shared cwd and managed repository preflights
   (`git_worktree_placement.rs:23-25,96-153,175-193,225-233`). Its regressions
   allow the configured root, development project and unrelated siblings,
   reject the control directories and descendants, and reject a symlink alias
   to `backups` (`git_worktree_placement.rs:1141-1200`). Do not impose a blanket
   slice-root ban. Root integrated this patch locally and corrected an existing
   macOS fixture to expect canonical `/private/var` instead of `/var`.
   Focused Rust execution then passed 15/15, including both new regressions and
   the corrected fixture. Placement publication, aggregate validation,
   approval, deployment and fresh-worker evidence remain pending.

2. The provider PATH fix is published in root commit
   `aa4fa10831bbc3902fde005b0cf8f930c6224b7e`, integrated byte-identically from
   `0832289de8feaf3ba30068c378d66cec965b6900`. The two Path-1 role units set a
   system-only bootstrap PATH (`chariox-path1-managed-bootstrap.service:25`,
   `chariox-disposable-worker-bootstrap.service:30`); they do not prepend
   `/home/chariox/.local/bin`. After release verification, the supervisor and
   worker probe the process home's login profile in an `env_clear` subprocess
   and retain only validated absolute PATH components
   (`managed_bootstrap/provider_path.rs`). A failed probe falls back to the
   system bootstrap PATH for the home kernel and the absolute
   `<process_home>/.local/bin` followed by the system bootstrap PATH for the
   worker. Empty, relative and control-containing profile entries are
   discarded. Codex, Claude and OpenCode resolve commands in PATH order
   (`provider/codex.rs:164-176`, `provider/claude.rs:508-524`,
   `provider/opencode.rs:163-176`); image setup places pinned binaries under
   `/usr/local/bin` (`prepare-worker-image.sh:197-199`). Root's 17/17 focused
   Node source-contract checks do not execute Rust resolver behavior. The
   Rust resolver tests cover timeout cleanup of a background stdout writer
   and oversized output; actual effective units and resolved binaries on the
   fresh worker and deployed parity remain unproven.

3. The d3 source includes the Project setup persistence correction, so the
   earlier “not integrated” status is stale. Utility-generated repeatable
   definitions are persisted under the active attempt before target validation;
   a leased worker waits for a home acknowledgment bound to attempt, lease,
   project, and definition digest before it validates or reports Ready
   (`runtime/state/project_environment_setup.rs:1450-1529,1701-1733`; `project_environment_setup_ack.rs:466-555`). The home/worker path keeps cancellation and retry fencing, and rejects an acknowledgment that does not match the active attempt. Source regressions include local generated-definition persistence before validation (`project_environment_setup_lifecycle_tests.rs:128-132,1000-1017`), the remote status/repair/ack path (`project_environment_setup_lifecycle_tests.rs:1567-1588,2287-2307`), and acknowledgment binding/cancel/retry tests (`project_environment_setup_ack.rs:653-915`). These Rust tests were inspected, not executed in this source-only pass. Runtime behavior on a fresh worker and ordinary-versus-Path-1 Project parity remain open MP-08 evidence.

4. Path-1 kernel slice access uses a broker lease, separate from the ordinary
   provider launch boundary. In `supervisor.rs:301-317,451-516`, Path 1 drops
   inherited sandbox and broker values, derives `CHARIOX_SLICE_ROOT` only from
   the configured absolute broker socket, and gives the kernel a private
   `CHARIOX_SLICE_DOCKER_BROKER_FD`; without a lease it removes socket/FD values
   and sets the required marker. The worker uses this supervisor helper at
   `worker.rs:575`. Kernel initialization in `slice/local_docker/broker.rs:119-197`
   consumes and scrubs the transport variables, makes the stream
   close-on-exec, and configures the private connection. Provider control-env
   removal in `provider/managed_isolation.rs:110-143,168-201,908-936` excludes
   the socket, FD, required marker, and slice root from ordinary and isolated
   provider commands. Linux Rust regressions at `supervisor.rs:713-1010,1366-1449`
   and `worker.rs:1056-1293` inspect a framed round trip, the derived root,
   required-marker fallback, close-on-exec, and provider-child non-inheritance
   through the production launch seam. They were inspected but not executed in
   this source-only pass. This is a kernel slice capability, not a provider
   Bubblewrap/allowlist branch. Live slice access, effective protected-control
   paths, and fresh-worker behavior remain open MP-01/03/08/11 evidence.

### Source branch inventory

| Family | Source classification and remaining evidence |
| --- | --- |
| **Current d3** · Topology and ordinary provider launch — `managed_bootstrap/mod.rs:43-59,76-89`; `supervisor.rs:182-284`; `worker.rs:308-355,519-575`; `provider/managed_isolation.rs:157-165,908-936`; `provider/registry.rs:150-160,191-201,241-251`; catalog endpoints `codex/catalog_endpoint.rs:61-73`, `opencode/catalog_endpoint.rs:61-73` | Bootstrap topology is explicit and fail-closed. The supervisor receives a `VerifiedRelease`; Path 1 resolves the profile PATH before preparing local-auth state, starts with no shared-host isolation roots, and removes shared-host selectors. The worker starts the ordinary Path-1 kernel. Official adapters and account utilities use the common unwrapped provider branch unless the explicit shared-host isolation selector is active. This source path does not prove provider ancestry or effective installed units. |
| **Current d3** · Kernel-only slice broker lease vs provider inheritance — `managed_bootstrap/mod.rs:44-59`; `supervisor.rs:301-317,451-516,713-1010,1366-1449`; `worker.rs:575,1056-1293`; `slice/local_docker/broker.rs:119-197,215-235`; `provider/managed_isolation.rs:110-143,168-201,908-936` | Path-1 clears inherited broker controls and restores only a slice root derived from the absolute broker socket. The private lease is passed to the kernel by FD; without a lease the kernel gets a required marker and no socket/FD. Kernel startup consumes and scrubs the controls and sets close-on-exec. The provider launch scrub removes all broker controls and the slice root, while the Linux launch regressions use the production provider command seam to check the child has no broker environment or FD. This supports ordinary provider launch while retaining kernel-owned slice operations; it does not establish live access or fresh-worker behavior. The Rust tests were inspected, not run here. |
| **Current d3** · Environment scrub, retry, restore, reconnect — `provider/managed_isolation.rs:107-143,168-201,908-936,1324-1351`; `provider/service/run_lifecycle.rs:11-64`; `runtime/state/provider_relaunch_runtime.rs:55-85`; `runtime/state/provider_launch_failure_runtime.rs:27-45,120-174`; `runtime/state/project_environment_setup.rs:2061-2099`; `provider/run_actor/command_execution.rs:25-70` | The fixed list removes managed topology, slice, bootstrap, broker and release controls; ambient secret-like and numbered workspace-root names are also removed. Selected account paths and resolved credentials are intentional launch inputs. Initial starts and policy relaunches resolve through the common adapter; setup-recovery snapshots preserve that launch. Prompt submit/abort restore live runtime slots without selecting a new topology. Launch-failure retry here retries durable cleanup, not provider execution. Live retry/reconnect comparison remains open. |
| Supervisor restart and systemd — `managed_bootstrap/supervisor.rs:110-172`; `managed_bootstrap/worker.rs:278-304,463-489`; Path-1 units `chariox-path1-managed-bootstrap.service:9-32`, `chariox-disposable-worker-bootstrap.service:9-39`; `verify-image-release.mjs:369-445`; `upgrade-image.sh:121-134,654-660` | Kernel respawn uses the same Path-1 helper; worker preparation/restart remains Path-1. Role units contain no provider-restricting `Protect*`, `Private*`, `NoNewPrivileges`, namespace, address-family, `ReadWritePaths`, or `UMask` directives; release verification rejects those on the home unit and upgrade rejects Path-1 drop-ins. Worker `StateDirectory=chariox`/mode `0700` allocates service state, not a filesystem/process sandbox. Hardened shared-host, rootless Docker and broker services are separate. Effective installed units remain uninspected. |
| **Current d3** · Image, shell, container and AppArmor selectors — `prepare-worker-image.sh:36-54,137-149,239-241`; `install-image.sh:16-31,104-113,445-537,563-568`; `upgrade-image.sh:24-40,121-142`; builder `scripts/build-managed-kernel-release.mjs:11-16,121-182`; guard `scripts/managed-kernel-release.test.mjs:915-940,1013-1050`; slice `docker/Dockerfile:2,5,53-56,58,67`; `provision-linux-docker-slice.sh:766-784,860-883`; `docker/start-runtime.sh` (`start_slice_kernel`); `chariox-slice-provider.apparmor:1-7` | Preparation/install/upgrade choose Path-1 explicitly and verify its unit. The builder selects the named `scratch` target, which exports exactly the kernel, managed-bootstrap, and relay binaries; it then creates and signs the build attestation outside that image stage. The other Dockerfile base images are digest-pinned. The exporter is an artifact stage, not an installed runtime/state image. The installer separately verifies the signed release/attestation and publishes it under the digest-named root-owned release tree. Bubblewrap/AppArmor/seccomp compatibility flags apply to the separate inner Docker slice; they are not selected for host Path-1 provider children. The image was not built or installed here; effective host policy remains uninspected. |
| **Current d3** · Allowed managed differences and mandatory shutdown — `managed_bootstrap/release.rs:81-190,285-345`; `install-image.sh:104-113,445-537`; `upgrade-image.sh:620-654`; `local/api/types/managed_environment.rs:92-103,220-237`; `runtime/managed_environment_control/cloud_contract.rs:153-170,206-211,362-368`; CLI `waiting-room-managed-environments.ts:312-381` | The only approved differences remain signed release deployment/atomic activation and mandatory managed-machine automatic shutdown. The ordinary Path-1 provider launch and kernel/provider protocol remain shared. OSS defines and projects minimum-runtime/idle-delay policy; the Cloud timer, reconciliation, and last-agent-finished execution are outside this refreshed OSS source pass and the retained Cloud baseline is stale. Inspect current Cloud and run every required shutdown trigger on the rebuilt machine before closing MP-09. |
| Exact protected paths and Swift/TUI projections — `git_worktree_placement.rs:18-33,42-157,193-242`; `runtime/workspace_search.rs:198-253`; `packages/kernel-client/src/waiting-room-runtime-placement.ts:54-90,104-125`; CLI `waiting-room-controller.ts:320-411`, `waiting-room-managed-environments.ts:43-68,95-124`, `waiting-room-managed-environment-launch-controller.ts:88-120`, `waiting-room-managed-environment-reimage-controller.ts:78-145`, `waiting-room-start-rows.ts:136-147`, `cli-waiting-room-composition.ts:547-625,752-885`; `packages/kernel-client/src/ipc-managed-environment-requests.ts:24-140,183-218,234-305`; Swift `KernelProtocolModels.swift:3-89`, `KernelProtocolRequests.swift` | Exact entry and session/provider launch share cwd preflight. The local placement fix protects five control subdirectories, not the root/development/siblings. CLI projects catalog/readiness, trusted-root/context setup, lifecycle/auto-stop and reimage confirmation. After preparation it strips managed-only fields before ordinary session launch (`cli-waiting-room-composition.ts:598-625`). These are setup/control-plane projections, not an execution exception. Inspected Swift session/request models have no managed-environment projection; Swift managed commands concern live sync (`CharioxAppModelCommands.swift:85-98,157-189`; `CommandCenter.swift:164-167,464-495`). No Swift build or end-to-end client parity was run. |

### Triage of pending historical scanner predicates

The scanner keeps reviewed predicates bound to source commit
`391b38b2be15c4f49d8ea70cc14b031385cf8331` and tree
`199b565b83e9582acd38a38a76520e2ba5ac02b4`. Scanning d3 therefore reports all
three as `pending_source_review`. The source-only triage below records what the
same symbols do at d3; it does not change or repin any predicate.

| Predicate and preserved anchor | Current d3 source and triage |
| --- | --- |
| `MP-07-release-verify-release` — `apps/kernel/src/managed_bootstrap/release.rs:39`, symbol `verify_release`, anchor line `pub(super) fn verify_release(` | The function remains at `release.rs:81` and verifies the signed manifest and kernel artifact before returning `VerifiedRelease` (`release.rs:81-158`). This is the allowed signed-release deployment/activation exception for MP-07/11, not an inner-slice branch or provider-runtime divergence. |
| `MP-09-auto-stop-policy` — `apps/kernel/src/runtime/managed_environment_control/cloud_contract.rs:110`, symbol `AutoStopPolicy`, anchor line `minimum_runtime_seconds: u64,` | The field remains at `cloud_contract.rs:209` and is projected into `ManagedEnvironmentAutoStopPolicy` (`cloud_contract.rs:362-368`). It describes the required automatic-shutdown policy under MP-09/11. This field does not prove the Cloud timer or trigger execution. |
| `MP-09-auto-stop-idle-delay` — `apps/kernel/src/runtime/managed_environment_control/cloud_contract.rs:111`, symbol `AutoStopPolicy`, anchor line `idle_delay_seconds: Option<u64>,` | The field remains at `cloud_contract.rs:210` and is projected alongside the minimum runtime (`cloud_contract.rs:362-368`). It describes the required shutdown idle delay under MP-09/11; last-agent-finish timing and live Cloud execution remain unverified. |

None of these predicates describes an inner-Docker-slice topology or a Path-1
provider-runtime divergence in the inspected d3 source. The two shutdown
predicates classify only policy data; Cloud enforcement and all live shutdown
triggers remain uninspected. All three scanner predicates remain pending, and
MP-01 through MP-11 remain open.

The previous v1 `managed-parity-source-inventory` scanner enumerated broker
scope/FD/required-marker variables separately from other managed selectors and
recorded the `managed-release-artifacts` stage separately from signature
verification and activation. Its counts and automatic `removal_required`
labels are historical lexical output, not reviewed semantic findings. The v2
correction below supersedes that disposition model.

### Source inventory v2 correction (2026-09-26)

The inventory now keeps three layers distinct. Each entry retains the lexical
candidate (category, source anchor, selector, and affected behavior), attaches
non-authoritative `sourceRoleHints`, and carries a separate
`semanticDisposition`. A role hint never changes a disposition or makes a
candidate pass. An unreviewed candidate, including unknown positive Path-1
behavior, remains `fail_closed`.

The scanner retains matches from inline Rust `#[cfg(test)]`/`#[test]` regions
and conventional test source paths. It marks them as test evidence candidates
without deleting or approving their lexical matches. It derives a service
topology hint only from an exact
`Environment=CHARIOX_MANAGED_PROVIDER_TOPOLOGY=path1|shared_host` declaration
inside that unit; kernel/deploy directory prefixes do not imply Path-1. The
unit declaration is source evidence, not proof of the effective installed
service. Inner Docker-slice paths receive a location hint and remain visible.

The verifier's forbidden-marker arrays can be hinted as verification guards;
an actual Bubblewrap command or restriction in an explicitly Path-1 unit is
hinted as a positive service directive. Shared-host unit restrictions and
inner-slice isolation remain separate hints. These distinctions do not grant
policy exemptions: guards, tests, shared-host behavior, and slice isolation
need an exact independent semantic review just like any other candidate.

New semantic review records must bind the exact source commit/tree and a
candidate anchor containing blob, path, line, column, symbol, category,
selector, and context hash. They also require independent reviewer identity,
review ID, review time, and rationale. Caller-supplied claims cannot add
approvals. The three historical predicate objects above are preserved exactly;
they remain pending on changed source heads and, even at their original head,
do not grant a semantic disposition because they lack independent review
metadata. `removal_required` counts only independently reviewed findings;
unreviewed candidates still fail the inventory closed. This source-only
scanner correction does not close an MP gate or replace root's exact-head full
inventory and acceptance evidence.

The v2 focused scanner suite passes 27/27 with
`node --test apps/cli/scripts/managed-parity-source-inventory.test.mjs`; both
scanner modules pass `node --check`. No full inventory scan was run here; root
owns that exact-head result.

### Uninspected and live requirements

- The d3 source contains the Project persistence correction and focused
  lifecycle/acknowledgment regressions described above. Run those exact-head
  Rust tests and validate the remote worker behavior on the rebuilt machine;
  source inspection does not prove runtime persistence or MP-08 parity.
- Inspect systemd/drop-ins, provider ancestry, resolved binaries, environment,
  mounts, permissions, `/home`, `/tmp` and actual slice-root behavior.
- Exercise retry, policy relaunch, restart/reconnect, account selection,
  Swift/client flows, errors, history and every shutdown trigger on the rebuilt
  image. Preserve ordinary behavior except signed deployment and shutdown.
- Re-audit deployed Cloud; bind allocation/rebuild, boot/machine/enrollment,
  signed release, relay retirement, residue, cleanup, resources and soak.
  MP-01 through MP-11 remain open pending full acceptance and review.

## Previously reconciled source inventory (OSS `294ff610d03ddf57a367334a4da29bfad8e106cf`; Cloud `73d82d3d3b578cb3da54dbb5a58dfcffd083b58e`)

| Surface | Exact-head finding and remaining evidence |
| --- | --- |
| **Provider-child environment** — `apps/kernel/src/managed_bootstrap/worker.rs:518-559`; `apps/kernel/src/provider/managed_isolation.rs:107-142,167-200,907-935,1323-1350` | The previously reported Path-1 leak of repository root, kernel host/port, remote-lease role/capacity, home-caller binding, topology, and release manifest/binary is corrected at the provider-launch scrub: both ordinary and isolated branches add these controls to `pty_env_remove`, and `command_from_provider_launch` applies removals to inherited and adapter-supplied values. The subsequently identified `CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE` marker is also scrubbed at this boundary. Focused assertions for the control list, ordinary Path-1 launch, and account-utility child passed 3/3 locally; actual provider-turn, retry, restart, and reconnect evidence remains required. |
| **Isolation selector and ordinary provider path** — `apps/kernel/src/provider/managed_isolation.rs:156-165,907-935`; `apps/kernel/src/provider/registry.rs:16-25,142-156,188-199,234-244`; `deploy/managed-kernel/chariox-path1-managed-bootstrap.service:9-26` | The Path-1 service selects `path1`, not `CHARIOX_MANAGED_PROVIDER_ISOLATION`; the ordinary branch preserves the provider executable/cwd and does not insert Bubblewrap. Provider adapters share that branch. `path1_ordinary_provider_launch_is_unwrapped_and_scrubs_managed_controls` at `managed_isolation.rs:5151-5240` is the focused assertion. No source-only adapter path was found that selects the shared-host isolation branch for Path 1. Live provider ancestry, mount, privilege, network, tool-installation, retry, and reconnect comparisons remain open. |
| **Workspace discovery, cwd, and protected controls** — `apps/kernel/src/git_worktree_placement.rs:18-33,42-160,169-216`; `apps/kernel/src/runtime/workspace_search.rs:9-95,260-321` | Ordinary and Path-1 exact-path admission share metadata/access checks and do not enumerate children; protection targets Chariox state and configured control roots/files. The regression assertions at `apps/kernel/src/git_worktree_placement.rs:719-789,792-843,987-1050` cover `/home`, `/tmp`, new paths, provider-home descendants, siblings, and exact control state. Workspace child enumeration remains best-effort on `PermissionDenied`. These are source assertions; live `/home`, `/tmp`, permissions, and control-file acceptance remain MP-02/03 gates. |
| **Managed home and mutable state** — `deploy/managed-kernel/chariox-path1-managed-bootstrap.service:9-26`; `deploy/managed-kernel/chariox-disposable-worker-bootstrap.service:9-40`; `apps/kernel/src/managed_bootstrap/worker.rs:531-572` | The managed-home unit and allocation-worker unit are now distinct. Both use `/home/chariox` and `/home/chariox/.chariox`; the worker receives its root from the confirmed receipt and starts the ordinary Path-1 kernel. Release data remains under the digest-named `/usr/lib/chariox` tree. The disposable-worker unit still allocates `/var/lib/chariox/provider-home`; Path-1 launches do not select Bubblewrap, but the no-use claim and mutable-state placement still need fresh-worker evidence. |
| **MP-06 trusted root create/projection** — `apps/kernel/src/local/api/types/managed_environment.rs:33-45,203-226`; `packages/kernel-client/src/ipc-managed-environment-requests.ts:93-115,258-268`; `apps/cli/src/waiting-room-managed-environments.ts:16,70-105`; `apps/cli/src/waiting-room-managed-environment-launch-controller.ts:46-55,100-120`; `apps/cli/src/waiting-room-start-rows.ts:136-147,349-365` | The OSS create API accepts optional `managed_repository_root`/`managedRepositoryRoot` (omission keeps `/home/chariox`); the TUI selects a root, sends it at creation, and displays the returned summary's required `managedRepositoryRoot`. The launch idempotency signature includes the selected value. Focused assertions are in `apps/cli/src/waiting-room-managed-environments.test.ts:55-68,70-119,693-705`, `apps/cli/src/waiting-room-managed-environment-launch-controller.test.ts:26-40,227-247`, and `packages/kernel-client/src/ipc-managed-environment-requests.test.ts:72-102,247-267`. Bootstrap schema v2 validates and binds the same root through exchange and receipt (`apps/kernel/src/managed_bootstrap/state.rs:417-460`; tests `state.rs:732-789`, `apps/kernel/src/managed_bootstrap/tests.rs:325-400`); the worker/supervisor pass the receipt value to the kernel (`worker.rs:531-539`, `supervisor.rs:187-216`). No distinct root generation field is needed. The Cloud source path is inventoried in the following rows. Fresh-machine behavior, including rejection of browser-supplied child overrides, remains open; MP-06 is not closed. |
| **MP-06 Cloud create and immutable projection** — Cloud `apps/api/src/managed-environments/control-service.ts:536-595,748`; `apps/api/src/managed-environments/managed-repository-root.ts:1-31`; `packages/db/prisma/models.prisma:1657`; `apps/web/src/terminal/waiting-room-managed-environment-launch-plan.ts:25-32`; `apps/web/src/terminal/managed-environment-browser-client.ts:535-550` | The create request is validated as a normalized absolute root, stored on the environment, and included in the nondefault idempotency digest. The Web form sends the selected root; its browser client reads the server summary rather than treating the form value as authoritative. Cloud tests cover default/custom validation, immutable replay, and response authority (`control-service.test.ts:34-114,927-966`; `managed-environment-browser-client.test.ts:150-195`). This establishes source-level create/projection behavior only; the deployed API and fresh-worker receipt still need comparison. |
| **MP-06 Cloud bootstrap and child-worker inheritance** — Cloud `apps/api/src/managed-environments/bootstrap-service.ts:231-235,340-349,396-412`; `apps/infrastructure-manager/src/managed-kernel-cloud-init.ts:112-145`; `apps/api/src/disposable-workers/allocation-service.ts:144-186,382-444`; `apps/api/src/disposable-workers/bootstrap-service.ts:78-82,165-177`; `apps/infrastructure-manager/src/hetzner-worker-adapter.ts:221-240` | Cloud reads the persisted environment root for the Path-1 bootstrap grant, encodes it in the cloud-init envelope, and returns it at exchange/confirm. Child allocation resolves the current ready home generation and persists that root on the allocation; stale or ambiguous managed-home binding fails closed, and idempotent replay retains the original allocation value even if the environment row changes. Child bootstrap and cloud-init use the allocation value, with no browser-supplied child-root override. Focused tests are `bootstrap-service.test.ts:95-140`, `managed-kernel-cloud-init.test.ts:90-135`, and `disposable-workers/allocation-service.test.ts:135-197`. This is source/test evidence, not a live child-worker assertion. |
| **Root materialization, basename, and collision behavior** — `apps/kernel/src/managed_bootstrap/mod.rs:88-98,323-396,518-522,758-781`; `apps/kernel/src/managed_context/empty.rs:161-208`; `apps/kernel/src/managed_context/development/export.rs`; `apps/kernel/src/managed_context/development/import.rs` | Bootstrap rejects mismatched/non-normalized roots, stores the root with the existing generation-bound receipt, and the empty-workspace/import paths use the trusted setting. Export preserves a validated source basename and rejects case-insensitive selected-repository collisions; import rejects occupied destinations instead of clobbering. Focused source assertions include `apps/kernel/src/managed_context/development/tests.rs:699-818` (basename and collision), `823-874` (trusted-root publication/retry), and `887-947` (occupied destinations), plus `apps/kernel/src/managed_bootstrap/tests.rs:325-400` (root match/mismatch). The copied context, custom directory creation, no-clobber recovery, and reconnect flow still need exact-head execution on a fresh worker. |
| **Bootstrap retry, restart, and identity restoration** — `apps/kernel/src/managed_bootstrap/worker.rs:280-510,517-571,690-719`; `apps/kernel/src/managed_bootstrap/supervisor.rs:120-270`; `apps/kernel/src/provider/run_actor/command_execution.rs:34-103`; `apps/kernel/src/runtime/state/provider_launch_owned_state.rs:180-246` | Bounded bootstrap retry and receipt recovery preserve the same allocation, release, root, and worker configuration; restart reconstructs the Path-1 child boundary. Focused source tests include `apps/kernel/src/managed_bootstrap/worker.rs:1054-1200` (`disposable_worker_spawn_uses_ordinary_kernel_and_scrubs_parent_state`), `1435-1510` (`disposable_worker_restart_reapplies_path1_contract`), and `apps/kernel/src/managed_bootstrap/supervisor.rs:1095-1255` (`path1_confirmation_restart_reapplies_ordinary_boundary`). No provider retry/history divergence is source-proven here. Provider process ancestry/environment and session/history parity across restart/reconnect remain live gates. |
| **Errors and client/runtime projections** — `apps/kernel/src/git_worktree_placement.rs:48-160`; `apps/kernel/src/provider/managed_isolation.rs:907-945`; `apps/kernel/src/transport/relay_client/peer_requests.rs:1681-1703`; `apps/cli/src/waiting-room-managed-environment-launch-controller.ts:348-408`; `apps/ios/CharioxPackage/Sources/CharioxFeature/Kernel/KernelProtocolModels.swift:3-19,54-69` | Ordinary cwd errors retain the shared local-transport mapping; isolated-provider and context-transfer failures use their scoped error surfaces. The CLI projects the server managed-root summary, while the inspected Swift `RuntimeSession` has no managed-machine projection. No iOS build or exhaustive cross-client parity review was done. Compare structured errors and post-pivot Web/TUI/Swift behavior on the same runtime before closing MP-08. |
| **Managed-home vs disposable-worker service selection** — `deploy/managed-kernel/prepare-worker-image.sh:29-42,123-124`; `deploy/managed-kernel/install-image.sh:16-24,467-476`; `deploy/managed-kernel/upgrade-image.sh:24-40,108-123,602-613`; `deploy/managed-kernel/managed-kernel-upgrade-state.mjs:331-337`; `apps/cli/scripts/live-path1-rebuild-evidence-verifier.mjs:362-374` | Fresh-image preparation requires explicit topology and installs the Path-1 managed-home service; receipt kind distinguishes allocation-worker service. The rebuild verifier requires `chariox-path1-managed-bootstrap.service` and rejects the shared-host and disposable-worker units. The prior omitted-selector defect is fixed: `upgrade-image.sh` now rejects missing, empty, or invalid topology before touching an image, with focused Node 2/2. The installer also verifies a reused digest-named release under the selected topology, with focused activation 10/10 and one Linux-root signed Path-1 fixture pass. These are source/fixture checks; actual host install, upgrade, systemd selection, and rollback remain live gates. |
| **Image, containers, Bubblewrap, and host policy** — `deploy/managed-kernel/prepare-worker-image.sh:185-187`; `apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh:765-781,857-890`; `apps/kernel/slice-linux-docker/docker/Dockerfile:129-138,196-222`; `deploy/managed-kernel/chariox-rootless-docker.service`; `deploy/managed-kernel/chariox-slice-broker.service` | Bubblewrap runtime-bind probing and slice AppArmor/seccomp/capability policy belong to shared-host or Docker-slice topologies. Checked-in Path-1 service selection does not choose them. No image build, effective host policy, provider ancestry, or live mount/capability inspection was performed; retain those acceptance requirements. |
| **Signed release and shutdown policy** — `apps/kernel/src/managed_bootstrap/release.rs:1-65,285-345`; `deploy/managed-kernel/install-image.sh:397-476`; `deploy/managed-kernel/upgrade-image.sh:620-654`; `apps/kernel/src/runtime/managed_kernel_activity.rs:19-120`; `apps/cli/scripts/managed-ordinary-parity-matrix.mjs:108-127,277-289` | Signed digest verification, atomic activation, and rollback are deployment differences; release-ordering/recovery assertions are in `deploy/managed-kernel/managed-release-activation.test.mjs`. The stale installer-call assertion and the missing topology verification on reused releases were corrected, and the full Node suite passes 10/10. Mandatory Cloud shutdown remains an allowed policy difference. OSS reports activity and policy, but Cloud timer/reconciliation execution was not inspected here. Run all triggers, including last-agent-finish timing, disabled/keep-running, restart, manual stop, and deployment reconciliation, on the rebuilt worker before closing MP-09. |
| **Prior parity inventory** — `docs/MANAGED_ORDINARY_KERNEL_PARITY_INVENTORY.md:12-39,112-145` | Its former fixed-root statement is now correctly qualified as the default `/home/chariox/<basename>`; the machine-level trusted root may select another absolute path, and Cloud/bootstrap/receipt/worker/Web must carry one authoritative value. The existing document correctly keeps source assertions separate from live capture. |

## Source checks and remaining gate

The Rust assertions in the original agent inventory were inspected only. The
subsequent topology and release changes passed focused Node suites (upgrade
2/2, activation 10/10) and a signed installer fixture as Linux root (1/1).
The provider-marker Rust selectors passed 3/3 locally. No real host
installation, provider run, service change, or VM rebuild was performed here.
The Cloud MP-06 audit ran 61 focused compiled Node tests across managed-home
create/bootstrap, child-worker allocation/bootstrap, cloud-init, Web browser
projection, and launch-plan code: 61 passed, 0 failed. These do not replace
deployed Cloud or fresh-machine evidence.

The previous v1 focused inventory scanner suite passed 23/23 Node tests,
including fixtures for the broker-control and release-exporter categories and
a d3 source guard for the kernel-only FD/provider scrub boundary. Those v1
results are historical. The separate
`managed-kernel-release.test.mjs` already has an exact artifact-stage guard; it
was not rerun here. No Rust build or test, Docker build, provider run, host
installation, service change, Cloud refresh, or VM rebuild was performed in
this pass.

The previous v1 scanner's d3 source pass returned `fail`: it enumerated all
required categories, including 138 broker-control references and the four
exact artifact-exporter lines, while labeling 1,285 lexical matches
`removal_required`, 2,312 `unreviewed`, and three historical predicates
pending. Those v1 lexical counts are not a confirmed defect count and are
superseded by v2 candidate/source-role/semantic separation. Root owns the
current full inventory run and its exact results.

The 2026-09-26 follow-up on production source `64c8e96888a7832693f0c5e28f5a2cefeb34a15b`
requires explicit installer topology and rejects conflicting enabled or active
bootstrap roles during image preparation. The managed-image Node suite passes
16/16; signature and release-activation suites pass 30/30. The full upgrade
fixture suite passes 54/54 as Linux root in a disposable cached Node image,
with one CPU, 1 GiB memory, no network, and a read-only source mount. That suite
requires Linux-root execution; the non-root macOS invocation fails the root
guard before exercising upgrade behavior. No real host service, release, VM,
or enrollment was changed by these fixture tests.

The status/find read-action implementation is now present in
`apps/kernel/src/runtime/state/tool_dispatch/slice/controller_browser.rs`,
including inline actor/tab/history tests. The Drill E verifier's focused Node
tests pass 3/3 on the 2026-09-26 integration source. This closes neither the
exact-head Rust execution gate nor the live three-agent concurrency gate.
The next action is to verify the implementation and retain live overlapping
read and mutation evidence, then prove provider and client behavior in the
ordinary-versus-Path-1 campaign.
The remaining acceptance is a residue-free approved-image rebuild
and the full exact-head ordinary-versus-Path-1 matrix, shutdown triggers,
Browser/Computer and Web/TUI parity, cleanup, and soak. `MP-01` through `MP-11`
remain formally open until that fresh-machine evidence is reviewed.

## Uninspected scope

### Read-only Cloud receipt capture

The normal home-kernel receipt read requires protocol 345. After the selected
Cloud reimage operation has finalized, capture its binding with the reviewed
local home kernel, using non-secret identifiers and a new external output file:

```sh
node apps/cli/scripts/path1-cloud-reimage-capture.mjs \
  --kernel ws://127.0.0.1:<port> \
  --environment <environment-id> --operation <operation-id> \
  --generation <new-generation> --release sha256:<reviewed-release-digest> \
  --commit <reviewed-40-character-commit> --tree <reviewed-40-character-tree> \
  --output /Users/miguel/.codex/evidence/browser-computer-use/<campaign>/cloud-reimage.json
```

Build `@chariox/kernel-client` first. The output parent must already exist and
must resolve outside the repository. The command never starts or authorizes
reimage. It rejects pending receipts, wrong operation/generation/release
bindings, unchanged worker identities and incomplete retirement observations. It
retains only allowlisted data in a mode-0600 file and refuses overwrite.
Cloud's receipt digest is retained, not independently recomputed or verified.
If the selected source controller deliberately retains the old relay realm,
add `--shared-controller-target <selected-source-target-id>`. The capture then
requires current managed-context, Cloud account/profile, and connected local
kernel identity reads to agree on that controller, distinct from both retired
and replacement workers. Bracketing reads check identity, not physical socket
continuity. Only public bindings are retained; profile credentials are excluded.
The shared realm may remain active, but all old-worker generation, credential,
target, heartbeat and host-residue retirement checks remain mandatory. Without
that explicit verified binding, the old realm must be disabled and rotated.
This capture alone cannot close MP-07 or MP-10. Host, provider, relay, signed
release and cleanup observations plus the ordinary-kernel comparison are still
required. Focused fixture tests are not an executed Cloud or VM capture.

### Host and Cloud capture correlation

The Cloud capture retains the old release digest/source and the old identity
report timestamp. An old baseline observed after the rebuild request is invalid.
Compare the retained before/after host captures with that exact operation:

```sh
CHARIOX_OSS_ROOT="$OSS_CHECKOUT" node "$CLOUD_CHECKOUT/deploy/providers/hetzner/drills/path1-host-cloud-correlation.mjs" \
  --before /Users/miguel/.codex/evidence/browser-computer-use/<campaign>/host-before.json \
  --after /Users/miguel/.codex/evidence/browser-computer-use/<campaign>/host-after.json \
  --cloud /Users/miguel/.codex/evidence/browser-computer-use/<campaign>/cloud-reimage.json \
  --output /Users/miguel/.codex/evidence/browser-computer-use/<campaign>/host-cloud-correlation.json
```

Inputs must be distinct bounded regular files. The new mode-0600 external
output binds their exact byte hashes and checks operation generation, capture
timing, host boot/machine/source identities, dedicated Path-1 service selection,
service invocation rotation and boot-bound process identities. It does not
declare signature verification, old-state absence or MP-10 acceptance.
Device/inode numbers can recur on rebuilt filesystems; matching or different
numbers alone do not establish residue-free retirement. Independent signed
release, provider, relay and complete residue/cleanup evidence still belong in
the full campaign. This command does not provision, rebuild or modify services.

### Remaining live observations

- Deployed Cloud API, database migration, provisioning, and Web behavior on a
  newly rebuilt worker; the Cloud MP-06 source path is inventoried above but
  has not been exercised end to end on that machine.
- Fresh host identity, installed/effective service units, image/release
  provenance, process ancestry/environment/mounts/privileges, `/home` and
  `/tmp` operations, Cloud/relay retirement, cleanup, and resource samples.
- Full Swift behavior and tests, live provider behavior, structured errors,
  runtime session/history parity, and every managed auto-stop scenario.

## MP-08/MP-11 parity implementation lane (2026-10-01)

Source fixes below have focused red/green regressions in the parity lane's
external evidence. Frozen independent dispositions above remain bound to OSS
686; changed blobs require new independent review and MP-10 live comparison.
These source corrections close no MP acceptance item.

- Ready-machine discovery: enrolled managed Machines retain the ordinary
  Machine option. A ready environment alias resolves the same discovered kernel
  list as that Machine; deployment readiness/revision checks still gate the alias.
  Client regression: 1 RED, then 7/7 GREEN, no skips.
- Extension output: removed the helper's 4 MiB discard budget. Both stdout and
  stderr stream completely to the supplied private kernel log descriptors in
  8 KiB chunks, including partial writes. The >4 MiB regression failed first;
  Python helper suite passes 19/19 with privileged namespace fixtures enabled,
  no skips. Builder/environment policy remains a separate open correction.
- Explicit slice sandbox option (also MP-01): removed the broker-selected
  override. Both placements preserve false/true from the common config and
  project identical provisioner settings. The regression failed first on false.
  Production shell argument checks retain the Chromium seccomp profile for false
  and the existing opt-in capability bundle for true; no broker boundary changed.
- CPU admission: config and broker now consume the same packaged positive
  decimal/nanocpu policy, including fractional limits and native signed-i64
  nanocpu bounds. Shared cases reproduced broker rejection of `0.5` and ordinary
  acceptance of `0` before the fix. The narrow Rust harness and full-kernel CPU
  regression pass; broker suite passes 29/29 with no skips.
- Kernel control-memory diagnostics: every Linux kernel disables dumpability
  during the existing early initialization before loading runtime credentials.
  Failure closes any inherited broker descriptor and fails loudly. The RED
  subprocess regression showed ordinary dumpability was 1; both ordinary and
  broker placement now report 0. A separately executed ordinary child reports
  dumpability 1, preserving the exec boundary for provider diagnostics.

The final focused Rust slice run passed 100 parent tests. Its one ignored test
is an isolated broker child fixture explicitly launched with `--ignored` by the
passing managed-delegation test; it was executed, not waived. The full-kernel
CPU regression passed separately. A broader optional provider-PATH test is RED
at its stale worker-source section matcher on unchanged frozen code; this lane
has not claimed that adjacent suite green. No signed release, provider run,
fresh-machine comparison, or MP acceptance was performed.

### MP-08/MP-11 historical builder/engine decision blocker

The lane stopped on the builder/environment finding as requested. A retained
policy regression executes the actual helper environment projection and is RED
for caller `BUILDX_BUILDER`, `DOCKER_CONTEXT`, `DOCKER_HOST`, and `BASH_ENV`.
The helper pins the protected rootless daemon socket and the broker consumes
prepared images on that daemon. Merely preserving an arbitrary caller Docker
endpoint builds on a different engine; making the broker follow that endpoint
would change the trusted-daemon/mount boundary. No endpoint, startup, UID,
capability, socket or broker admission boundary was weakened.

An owner decision is needed on a common explicit slice-engine configuration
versus a reviewed adapter for caller-selected engines and image handoff. This
is not an exception request or a claim that parity is impossible. The remaining
lifetime, preverification cancellation, broker output, inherited tuning and
builder/environment findings remain unimplemented. Frozen independent
removal dispositions are preserved; changed rules are provisional and pending
independent exact-blob review, never approvals copied from the 686 source.

The five corrected scopes are rebound to the reachable runtime checkpoint
`7ada4504adaffe7a352ea0130c681dbf9230dde4`, with exact Git blob checks. The
scanner still retains all 95 scopes and passes 103/103 tests without skips.
Client placement tests pass 7/7 and focused TypeScript type checking passes.
The retained evidence distinguishes RED reproductions, corrected fixture/tool
failures and GREEN results; none is relabeled as a signed 686 artifact run.


## MP-08/MP-10/MP-11 parity2 source checkpoint (2026-10-01)

Runtime checkpoint `3679fbb8bee37152fa694436297f558af2197d2c` on local
`parity-mp08-mp11` implements the five remaining findings. Together with the
preceding parity lane, all ten frozen source findings have source corrections.
The preceding decision blocker is resolved by the owner's common slice-engine
contract. Frozen independent reviews remain unchanged; no MP acceptance closes.

| MP-08/MP-10/MP-11 correction | Local commit and retained verification |
| --- | --- |
| Common configured slice engine | `863d0cf7b46869754250ca752897894d640e86c3`, with raw-control follow-up `452ce8bb93d6071dac117d6d1d596699eda59184`. Both placements build with the default Buildx builder on the engine that will run the slice. Explicit ordinary `DOCKER_HOST` overrides caller context selection; managed placement pins the protected rootless socket. Caller builder/startup overrides are ignored with names-only diagnostics. Credential-helper environment survives user privilege drop. Engine and raw-control regressions failed first. |
| Owned runtime/build lifetime | `bc84df292076c4e7888ac49c2108fbd3f7fd5655`. Shared process-group supervision replaces placement-selected 20/21-minute total deadlines and the 1,200-second build injection. All broker replies wait under operation ownership; request-write and shared per-step control bounds remain. Healthy and silent producers, cancellation and signal-resistant descendants are covered. |
| Complete broker output | `5af72e584b59f5f3c182ad2eca7af90175f6e197`. Complete stdout/stderr stream to broker-private 0600 files in 0700 directories; only bounded 64 KiB tails cross each response stream. A real admitted synthetic broker command emits over 5 MiB successfully and its next request succeeds. No response shape changed. |
| Pinned preverification cancellation | `15de142ffc20d0c0457d461f7fbaa4777b746848`, with obsolete stream-hasher removal `3679fbb8bee37152fa694436297f558af2197d2c`. Ordinary and managed hashing pass retained file descriptors into the same progress supervisor. Tests cover pinned-inode replacement, regular-file admission, actual syscall stalls before/after progress and healthy progress beyond the inactivity interval. User-space supervision cannot interrupt uninterruptible kernel I/O. |
| Common inherited tuning | `b199e247afbf068fd0cb8f75a12211ac37b6fa18`. Typed capture projects documented pids, nofile and free-space reserve values explicitly into both adapters; matching broker admission validates numeric bounds. Defaults and nondefaults remain common. Other ambient variables and protected socket controls remain excluded. |

MP-08/MP-10/MP-11 local verification: final Node affected suites pass 79/79,
including the 19-test privileged extension-helper fixture, with no skips.
The verified Rust artifact passes 181 slice-filtered parent tests; its ignored
isolated broker child is explicitly executed by its passing parent. An earlier
concurrent Rust run failed two existing timing assertions; its RED is retained.
A retry reused another lane's shared Cargo artifact and is excluded from proof.
The final run compiled this checkout with a distinct package debug profile,
verified new test symbols, pinned its executable and recorded its SHA-256.

MP-11 source rules retain all 95 historical scopes and add three responsibility
modules, for 98 provisional scopes. Static declaration/drift tests pass 106/106.
The actual runtime-source inventory has zero missing declaration/source gaps
and remains RED: all 6,197 candidates lack independent disposition for this
source identity. Frozen 686 semantic reviews cannot approve changed code.

MP-08/MP-10/MP-11 runtime files changed since this lane's starting checkpoint:

- `apps/kernel/src/slice/local_docker.rs`
- `apps/kernel/src/slice/local_docker/broker.rs`
- `apps/kernel/src/slice/local_docker/state.rs`
- `apps/kernel/src/slice/local_docker/home_archive_verify.rs`
- `apps/kernel/src/slice/local_docker/tuning.rs`
- `apps/kernel/slice-linux-docker/managed-broker-command.mjs`
- `apps/kernel/slice-linux-docker/managed-docker-broker.mjs`
- `apps/kernel/slice-linux-docker/managed-extension-build.py`
- `apps/kernel/slice-linux-docker/managed-home-archive-digest.mjs`
- `apps/kernel/slice-linux-docker/provision-linux-docker-slice.sh`
- `apps/kernel/slice-linux-docker/slice-command-guard.py`

MP-08/MP-10/MP-11 evidence is external under
`/root/.codex/evidence/browser-resume-20260930/parity2/`, with commands,
source/diff hashes, exit codes, resource samples and scoped cleanup receipts.
No live slice, provider, signed release, Cloud staging change, deployment or
GitHub action was performed. Independent review, a new signed aggregate
artifact and ordinary-versus-Path-1 fresh-machine comparison remain pending.

MP-10 nondumpable process inspection: Linux kernels protect process executable
and descriptor metadata with `PR_SET_DUMPABLE=0`. The collector first tries the
provider user's ordinary `/proc` reads. Only denied executable or socket-owner
reads use `managed-ordinary-proc-metadata.mjs` through the same noninteractive
sudo access expected in both Path-1 and ordinary acceptance environments. This
helper accepts numeric PIDs/socket inodes and returns read-only executable
hash/path, boot/start identity, or descriptor owner IDs. It never reads process
arguments, environments or account files; the helper receives a minimal public
environment. Collection and permission probes retain the provider user. Missing
sudo, ambiguous owners, changed identities or unsigned executable substitutions
fail closed. A helper success alone does not establish MP-10 matrix acceptance.

## MP-08 Project environment layer continuation (2026-10-01)

The 686-based envlayer2 lane adds ordinary kernel modules under
`apps/kernel/src/project_environment/` for value-free manifests, evidence binding,
deterministic resolution, scoped Vault capture, export-time refresh, target sealing
and private materialization. They contain no managed-placement policy fork and no
ongoing cross-kernel synchronization. The source utility metadata schema rejects
invented names/locators and value fields. The shared protocol-371 manifest query
is kernel-authorized and exposes metadata only; shared client types and the request
builder serve Web and TUI.

This is foundation/source evidence, not acceptance. Official-provider metadata-only
discovery execution, automatic M28 and slice export/import integration, provider and
terminal/setup injection, missing-input RuntimeInteraction orchestration, lifecycle
cleanup wiring and the two-fresh-slice fixture still require implementation and
exact-head validation. MP-08, MP-10 and MP-11 remain open. No existing 686 release
or slice result is relabeled as evidence for this lane's new runtime.


## MP-08 / MP-10 / MP-11 Project environment continuation, envlayer5 (2026-10-01)

Candidate delta from OSS24c270de70820373ed21943408ee4543cf9106b4 / Cloud6a937332c9c5d3857988af1e8d563ead5d179fb6 uses local373 / peer66. Worker Environment/Adjust routes through the authenticated lease and home-owned RuntimeInteraction; waiting-room activity exposes pending utility/Vault reviews. Previously omitted ordinary private files may be fetched explicitly from the bound source, with ownership, pinned path, size, secret/cache and symlink checks and rollback. A second slice may select source_slice_ref: ordinary development publication captures the first slice's owned mounted code, while its actual execution kernel refreshes/seals its own environment to worker2. Later target leases reuse independent target state. No worker value is decrypted by the home router.

The isolated source drill links the operator-approved acct-686 Codex profile and materializes the selected account via documented encrypted lease transfer. It uses official Codex metadata-only utilities and ordinary turns. Live checks cover one missing-value paste, collapsed review/Details, waiting-room pending visibility, initial ephemeral environment injection, a changed value on the next turn, unchanged repeat export without review, and Adjust with a private-file flip and free-text revision. Its provisioner deliberately exits78 because compatible signed aggregate C artifacts are unavailable; an arbitrary export failure is never counted as a repeat-export pass. Source tests supplement these checks with protocol snapshots, file retrieval boundaries, unchanged-state reuse and value-change replacement. They do not establish live worker Adjust/fetch, two actual slices, setup/Postgres/native dependency parity, or signed-C acceptance. Automatic queued-turn promotion and native-TUI value refresh remain unvalidated; native TUI reports restart required for changed selections. No MP item is closed.

External evidence and exact source identities: /root/.codex/evidence/browser-resume-20260930/envlayer5/; replay instructions: /root/.chariox/dev/browser-resume-20260930/agents/envlayer5/ACCEPTANCE_REPLAY.md. Integration must replay the signed aggregate, reconcile shared protocol snapshots/minimums and obtain independent review. No GitHub CI, push, deployment, Cloud staging, shared relay/Apps contact, or owner private-key transfer was performed.

## MP-01/MP-04/MP-05/MP-06/MP-07/MP-09/MP-11 release D implementation (2026-10-01)

OSS runtime checkpoint `6263ab3e124f0fbce71b87b9a3bb9e51bcf8c25f` is based on
`b37f4504e4ce040a2d6c35dc56475315defbc861`; Cloud
`8fac1a2c8bc5c208ce4d71a43ff978b8b070a451` is based on
`94fda0ec7af67ce37c3da19e0dd6588c1131ae8e`. They implement the remaining WP-06B/C
code findings. They exclude parity3's supervisor, ready-launch and interactive
start corrections (`14b2b5003` / `48b05016`) from the handoff branches.

- MP-01/MP-04/MP-07/MP-11: `path1-service-policy.mjs` validates both signed
  role units through parsed Unit/Service directives. The worker's intentional
  StateDirectory allocation remains; inherited provider sandbox controls, wrong
  HOME/state/topology, conflicting broker control, overrides and misplaced
  assignments fail closed. Twelve independently signed worker mutations fail
  first; corrected release verifier40/40 and activation19/19 pass without skips.
- MP-03/MP-05/MP-06/MP-11: the managed name blacklist is removed. Shared
  component safety permits safe `state`, `sessions`, `provider-home`, and other
  source names. Actual canonical root/control protection, destination occupancy,
  symlink rejection, selected-name collisions and inode-owned rollback remain.
  Two regressions fail first; the development-context suite49/49 passes without
  ignored tests. Replay uses the product's receipt recovery API.
- MP-09/MP-11: Cloud queues its normal non-destructive STOP after the durable
  60-minute no-ACK allowance and stale heartbeats, with in-transaction policy,
  minimum-runtime, activity/deadline/revision, current generation/Machine/kernel
  grant and operation checks. Restart/retry cannot duplicate STOP. An ACK race
  has one operation; silence never claims an admission fence. The normal manager
  retry and completion path keeps context and projects the durable reason as
  `stopped without kernel acknowledgement`. The cutoff regression fails first;
  the final affected API suites66/66 and Web projection suites pass without skips.

Six exact-blob scanner scopes describe these implementations provisionally. They
do not create independent semantic approvals or replace frozen removal findings.
The only exceptions used are signed deployment and mandatory shutdown. No local
daemon, relay or client serialized shape changed, so no protocol bump was needed.

The first broad Rust invocation used a TMPDIR below the protected `~/.chariox`
tree and correctly failed repository admission; its RED is retained. The final
fixture used a separately owned disposable /tmp root with explicit HOME and
CHARIOX_HOME. A new replay fixture initially called import instead of recovery;
that fixture error is corrected. Wider Web diagnostics on the specified B base
retain inherited client/fixture failures and missing production/catalog
prerequisites. A separate lane-owned C-plus-parity3 validation branch tests the
aggregate without duplicating those changes in the handoff. No run is relabelled
as a signed release or deployed result.

Evidence and final summaries are external under
`/root/.codex/evidence/browser-resume-20260930/implD/`; the lane status records
final heads, commands, exit codes, resources, aggregate results and cleanup.
Independent aggregate review, final signed provenance, effective host policy,
real provider STOP with disk/user-state persistence and the fresh-machine MP-10
matrix remain open. No MP acceptance item is closed by these source tests.


## MP-02/MP-08/MP-11 enrolled-machine start follow-up (implD2, release D)

Ready-machine corrections belong to parity3 `ead7d3d89` / `d0638173`.
This lane extends those corrections to an existing enrolled machine that is
stopped when Start begins. Previously, lifecycle reconciliation returned to
initial transfer preparation: the CLI reloaded the original launch target and
its Project/path defaults; Web reselected the recorded kernel and reset worker,
Project, worktree and slice choices. Both use ordinary selected launch inputs
once enrollment exists, while initial deployment still supplies transfer defaults.

OSS runtime `2ba8a709170fcb82d1288346bef02dc7987cfb69` uses the existing consumed
context-manifest binding, returns connection ownership without a transfer lookup,
and routes selected Project setup through the named common launch adapter.
Cloud runtime `c718a7a9553db941da4dc21f52e8fdf7e0a7aada` retains an existing ready
or stopped runtime binding throughout lifecycle reconciliation. No serialized
runtime shape or protocol version changes in these follow-up commits.

MP-11 rebinds the three affected source scopes and inventories the new named
adapter. All 21 frozen removal anchors in those scopes remain immutable
historical reviews; their changed-source implementation observations stay
independently pending. The external per-anchor resolution ledger binds every
old commit/tree/blob/line to the corrected source observation. No new exception
is added beyond signed deployment and mandatory automatic shutdown.

Fail-first regressions reproduce transfer-target retrieval and recorded-kernel
reset on the dependency sources. Final focused source suites pass OSS 95/95
and Web 100/100, with zero skips, plus full CLI/Web type checks. These synthetic
source tests do not establish signed-release, live provider, automatic shutdown,
or MP-10 fresh-machine acceptance. Runtime review and deployment comparison
remain open. Exact commands, source identities, resource samples, intermediate
RED diagnostics and cleanup are retained under
`/root/.codex/evidence/browser-resume-20260930/implD2/`.

### MP-08 / MP-10 / MP-11: DOM before font bytes

Opted-in mirror-v2 viewers receive the reset DOM/CSS and its positive native-font requirements before font resource bytes. The existing handover readiness check remains required; the native view stays in place while fonts hydrate. Legacy viewers retain first-packet fonts. The next resource credits prioritize fonts across all document slots before images, and a completed frame-bound font response avoids unrelated renderer image/load queries. Packet budgets, credential-free fallback gates, document/policy checks and input authority stay in the shared kernel path. Deferred packets also pin the browser, connection and session; retaining the same loader string cannot re-admit a retired owner. No serialized protocol shape changes.

Supplementary regressions cover a blocked font response, legacy behavior, main/child font ordering, and response ownership. Real built-client new-tab first-packet, typography/handover, public-site, quiet timing and soak acceptance remain required; source checks alone do not close these items.

## MP-08 / MP-09 / MP-10 / MP-11 kernel browser downloads (937/386)

BROWSER07 uses the ordinary host browser/controller path on every placement.
`state.downloads` lists the observed download ID, Tab, suggested basename, state
(`in_progress`, `done`, `failed`, `cancelled`), received bytes and a nullable path.
Only `done` publishes a verified readable file. `cancel_download` takes the observed
Tab, generation and download ID; normal grant, current run and takeover checks apply.
Unfocused agents see downloads only for Tabs in their retained grant. There is no
new viewer UI in this change.

Chrome writes GUID filenames into a private spool under the OS user's
`~/.local/share/chariox/browser-downloads/`. Completed files move into a Room-keyed
directory there, outside repositories and protected kernel state. Limits are
256 MiB per file, 1 GiB of reserved/received bytes per Room, 200 retained download
records per browser, plus the controller's free-space reserve. CDP progress
cancels oversized streams, including unknown-length responses; partial files are
removed. Browser stop/recovery removes the transient download tree. A replacement controller
also removes its stopped predecessor's tree using the stable kernel/profile binding. Room end
revokes its agents and removes its files; later downloads from its pages are
cancelled. Files an agent wants to keep must be moved before Room/browser cleanup.
This lifecycle does not change MP-09 shutdown triggers or prolong activity.

Focused regression: `node --test` on `kernel-browser-downloads.test.mjs`,
`kernel-browser-host.test.mjs` and `browser-controller-compatibility.test.mjs`
under the docker controller directory. Real Chrome drill: run
`kernel-browser-downloads.browser-test.mjs` as an ordinary user with an explicit
`CHARIOX_BRDL_DRILL_ROOT`, sandboxed `CHARIOX_KERNEL_BROWSER_EXECUTABLE`, isolated
XDG/TMPDIR and `CHARIOX_KERNEL_BROWSER_HEADLESS=1`. It covers a slow attachment
navigation, link click, observed progress, readable bytes, cancellation, two Tabs,
Room cleanup and browser cleanup. Kernel/provider tool acceptance also requires
those operations through a real authenticated run. These checks alone do not
close the wider MP-10 parity matrix or the MP-11 security-anchor review.

## MP-08 / MP-09 / MP-10 / MP-11 owner Vault management (2026-11-02)

Protocol 958/407 reconciles owner and agent creation: both persist a canonical
`VaultUseBinding` in the credential registry and store each value in its own
ordinary encrypted Vault slot. The owner form sends the same typed Site,
CommandEnvironment, File or TOTP target; replacement cannot change that binding.
The duplicate owner catalogue and owner-only inventory protocol are removed.
`ListCredentials` is the single value-free inventory for both creators.

Owner-only Create/Generate/Reveal/Activity/Replace/Delete remain checked at the
router and executor. Agents, sudo/KA callers, forwarded Hosts and other users
cannot reveal values. Owner controls bypass command receipts and client replay;
Debug, payload redaction and the external response boundary protect values.

Activity lives as a value-free encrypted log in the same Vault. It records owner
creation, reveal and replacement, plus browser/HTTP agent operations and exact-use
refusals, attributed to the caller. Agent-created entries also expose their
creation metadata in Activity. The internal Activity key cannot be resolved or
changed as a credential and never enters the ordinary value cache. Owner changes
restore registry and value on failure; Activity also restores post-rename write
failures. A failed rollback requires explicit recovery.

These paths are common to ordinary and managed kernels. No placement branch,
provider execution rule, relay admission, signing/trust or managed automatic
shutdown behavior changes (MP-09). Focused router/storage and hosted owner-to-agent
drills cover this seam only; they do not close the entire MP-10 comparison matrix.


## MP-08 / MP-09 / MP-10 / MP-11 person cards (2026-11-04)

Local 988 / peer 427 adds a provider-neutral acquisition offer to the existing
Cloud capability. Cloud resolves specifications and currency/period terms from
its provider catalogue; the kernel writes the confirmation text and binds it to
the capability revision. OSS contains no compute-provider catalogue or pricing
logic. A missing approved signed placement blocks both live rental legs.

The same interaction and browser-grant paths resolve `view.browser_region` on
ordinary and managed kernels. The kernel follows browser-owned geometry, publishes
only changed crops, and resolves a removed/replaced element with `condition_met`.
Revocation or a failed observation source gives an explicit unavailable result.
Clients project the existing folded question stripes, a half-height scrolling
pile, and the shared protected browser display inside the existing popup.

A Vault wait before provider I/O pauses the inbox receipt clock. Declining or
expiring that unlock blocks the retained task with the actual Vault reason;
explicit Resume retries the original answer once. This does not weaken receipts
for attempts that reached the provider, change browser observation protection,
or alter managed shutdown activity/policy (MP-09). Focused regressions and hosted
provider drills cover these seams; they do not close the entire MP-10 matrix or
replace MP-11 security-anchor review.


## MP-08 / MP-09 / MP-10 / MP-11: positive browser-card verification (992/431)

A verification card binds one challenge to its asking task, card, agent observer,
Tab, browser generation and document. Its optional generic `verification`
condition names an exact same-origin POST URL and a JSON pointer whose value
must be boolean true in a successful HTTP response. Only requests started while
that card watches the same frame and document count. A controller-isolated
listener acknowledges trusted input inside that region. The helper requires
the bound field value in the request JSON, URL-encoded form or multipart text field and a user gesture; the value stays
in private helper memory and is never included in a receipt. The challenge ID
is the card operation nonce, not a fabricated server-issued challenge ID. Responses from a different
endpoint, document or older overlapping attempt cannot complete the card.

The kernel projects only request delivery, HTTP status and fixed result labels.
No request body, response body, headers, code or token enters the receipt. The
person sees and types in the existing live popup region; verification cards have
only Cancel and use a durable nonblocking question. A rejection stays visible in
the same card, including when a page framework replaces the crop anchor during an outstanding geometry poll. A
missing element or navigation is never positive verification. Capture the new
credential through Vault and prove its declared authenticated use separately.

The no-email owned-service rehearsal lives in
`scripts/e2e-stack/vault-autonomy/challenge-hosted-live.mjs`. It covers request
ordering, rejection and acceptance, page rerender, Vault capture and an
authenticated API call at desktop DPR1/DPR2. It is supplementary;
it does not establish real Vercel acceptance or close the full MP matrix.

## MP-08 / MP-09 / MP-10 / MP-11: lifecycle discovery without a purchase offer (993/432)

An enrolled kernel keeps its machine capability revision and lifecycle actions
when the connected service cannot quote a new machine or has no placements.
The capability's `offer` is null in that case, and acquisition requires a fresh
non-null offer plus its advertised action. Enrollment revocation and resource
revision checks continue to fence Stop, Release and saved-state deletion.
The service's purchase outage must not strand an existing paid resource.

Focused coverage: Cloud's production control-plane route discovers capabilities
for the first time during catalogue, quote and empty-placement failures, then
stops and releases an existing allocation. The OSS protocol snapshot round-trips
the lifecycle-only descriptor and pins its hash. These checks cover this seam;
they do not close the MP-10 ordinary/managed matrix or the MP-11 anchor review.
