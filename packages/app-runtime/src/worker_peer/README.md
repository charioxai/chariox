# Shared worker IPC peer

`WorkerPeer` multiplexes both directions of the existing inherited App wire v1
channel. It creates no listener, process or MCP server. `WorkerProcess` continues
to own the SDK descriptor, process, sandbox/resource domain and termination.
Its trusted kernel owner passes a fixed generation and an injected `Broker` that
retains the catalog, installation owner, worker identity and common policy.

The peer does not infer authority from App params. It forwards `worker.ready` to
the broker just like any other request; the kernel must check exact declared
tools/events and its lifecycle policy before acknowledging readiness. No startup
handshake or transport test is evidence of confinement or production admission.

A single persistent reader and writer serve all tools, lifecycle, state, HTTP,
acknowledged events and other broker methods. An actor handles correlation and
admission while callbacks run separately. A partially received frame is never
cancelled to service an unrelated outgoing command. A partial-frame timeout or
write failure closes the peer permanently. Only terminal shutdown cancels a
reader/writer operation. Their tasks are joined during cleanup.

`reserve(timeout)` mints a single-use request ID, absolute wire deadline,
monotonic local deadline and transport admission permit. The caller can use the
ID/deadline to prepare an `AppCatalog` call under the existing kernel writer,
then send that exact message through the slot. The default admits 64 executing
calls and 16 additional FIFO waiters; the next reservation returns
`app_peer_busy`. Waiting consumes the original deadline. A different ID,
generation or deadline is rejected. No database lock is held while awaiting IPC.
A dropped unsent slot sends nothing; dropping a sent call's future wakes the
actor, which sends a Cancel. The actor sets one timer, for the next deadline it
holds, and none while it holds no deadline: an idle App does not wake the
kernel. Queued calls cancelled before their first write are skipped. Waiting
calls that cancel or expire never enter the worker. Started writes finish within
the framing budget before the cancellation frame follows, preserving framing. A
sent cancellation retains its execution slot and admission permit until the
worker's terminal response; replacement work cannot overflow the component's
64-call limit while it cleans up.

The SDK answers every call it holds with one terminal response, even when the
App's handler ignores the cancellation. A call that expired or was cancelled and
gets no response within 5 seconds means the worker's event loop is blocked: the
peer closes with `app_peer_unresponsive`, the supervisor terminates the worker
and records it failed (`app_worker_unresponsive`), and it stays stopped until an
explicit start.

Outgoing IDs are never reused during the peer lifetime. Retired or unknown
responses are ignored consistently with the JavaScript SDK and never recreate a
call. No unbounded tombstone set is retained. A transport slot retires when its
local call settles; it is not a lease proving the App or an external effect has
stopped. The kernel worker supervisor and each effect broker own those leases,
revocation checks, ambiguous outcomes and any required human-validation receipt.

Incoming imports admit 64 kernel callbacks and a FIFO queue of 16 requests,
then return a retryable `BUSY`. Queued imports retain the kernel's caller/method
snapshot taken at arrival. Cancellation, deadline and teardown discard queued
work through `request_not_dispatched`, without running its effects. Callback
capacity includes responses awaiting guarded publication. Incoming absolute deadlines are converted once to local monotonic deadlines and
capped at 30 seconds (or the lower configured budget). Deadline/cancellation
sends one terminal response and signals the callback. Its capacity slot stays
occupied until the callback actually returns. Duplicate active request IDs close
the peer. Shutdown signals every callback and awaits their actual completion;
it does not silently abort a transaction future or release its admission. Kernel
brokers must implement bounded completion/cleanup. `PeerTask::join` can remain
pending if a trusted callback ignores that contract, while the rest of the Tokio
runtime and the supervisor's worker termination remain available.

The default limits are 64 executing outbound calls, 64 broker callbacks, 16
additional waiters in each direction and four
frames in each transport/control mailbox. The actor's outbound backlog is capped
at `pending_calls + 2 * broker_handlers + queued_frames`; this permits a normal
admitted burst to wait for the writer without spawning writer tasks. Continued
inbound overload that fills this bounded backlog closes the peer. Every frame
has the existing 1 MiB limit, plus a bounded pre-queue graph walk (262,144 nodes,
64 total wire-container levels, finite numbers and safe integers). Limits may be
lowered. Global kernel memory/rate admission across installations is the owning
supervisor's responsibility; these are per-peer bounds.

One-way `worker.*` control events go to a separate bounded receiver. They are
untrusted observations and do not acknowledge readiness, commit App occurrences,
start workflows or carry agent authority. Other event namespaces close the peer.
An unconsumed/full control mailbox also closes it. Ordinary App occurrences must
use the acknowledged broker path and its durable policy, schema and outbox.

The focused tests use Tokio duplex streams and fake trusted callbacks. They prove
transport correlation, concurrent broker/tool traffic, queue admission,
cancellation/deadline handling and framing cleanup. They do not launch Node,
exercise sandbox policy, publish tools into a provider, or validate external
effects. Production worker admission and the kernel broker dispatcher remain
separate integration requirements. The R2 drills in
`packages/app-wasm-worker/tests/process/broker.rs` also run this exact peer
against R3's real subprocess and source component, checking 64 shared-instance
calls, the 16-call queue, overflow, cancellation/resource release, neighbour
responsiveness, trap attribution and one manifest-controlled replay. They do not
replace kernel/client installation and hosted acceptance.
