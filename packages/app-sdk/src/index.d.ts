export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export interface CallOptions { signal?: AbortSignal; timeoutMs?: number }
export interface InvocationContext {
  readonly signal: AbortSignal;
  readonly deadlineMs: number;
  /** Context is issued by the kernel; it cannot establish a human approval. */
  readonly installation_id?: string;
  readonly room_id?: string;
  readonly operation_id?: string;
  readonly agent_id?: string;
  readonly task_id?: string;
  /** The agent turn an agent's call was made in: its Chariox prompt id, as in session history. */
  readonly turn_id?: string;
  /**
   * Who made the call. A call from the App's own page (`window.chariox.call`)
   * is `human` (the owner's id) when a person drives the App Tab, and `agent`
   * (the agent's id, with `agent_id` and `room_id`) when an agent's input in
   * the Tab caused it, so an App can apply different rules to each.
   */
  readonly actor?: Readonly<{ kind: 'human' | 'agent' | 'background'; id: string }>;
}
/**
 * A result that is not JSON (an `undefined` field, a function, a BigInt, NaN,
 * a Date, a cycle, over 1 MiB) fails only that call, with INVALID_OUTPUT, and
 * is logged to the App's own log. The worker keeps serving other calls.
 */
export type Handler<Input = Json, Output = Json | void> =
  (input: Input, context: InvocationContext) => Output | Promise<Output>;
export type LifecycleEvent = 'health_check' | 'startup' | 'suspend' | 'resume' | 'shutdown' | 'prepare_update' | 'configuration_change';

export class AppError extends Error {
  readonly code: string;
  readonly retryable: boolean;
  /** Peer capacity causes: app_handler_capacity_full, app_pending_capacity_full,
   * app_broker_capacity_full. Other AppErrors may carry an arbitrary cause. */
  readonly cause?: unknown;
  /** SDK peer capacity refusal hint; the caller chooses whether to retry. */
  readonly retryAfterMs?: number;
  constructor(code: string, message: string, options?: { retryable?: boolean; cause?: unknown });
}

/** Stable source/time identity. Persist the result and original time before delivery or retry. */
export function occurrenceId(sourceKey: string, occurredAtMs: number): string;

export interface EventOccurrence {
  automationId: string;
  /** Generated once with occurrenceId(sourceKey, occurredAtMs), persisted and reused. */
  occurrenceId: string;
  eventVersion: number;
  /** Original occurrence time, preserved when replaying a durable outbox. */
  occurredAtMs: number;
  /** Required for scheduled occurrences; persist it with the schedule. */
  scheduleRevision?: string;
  payload: Json;
  /** Complete immutable workflow input; preserved with payload on every replay. */
  invocation: EventInvocation;
}
export interface EventInvocation {
  prompt: string;
  /** Untrusted reference metadata. These entries confer no file, network or kernel asset access. */
  artifacts: EventArtifact[];
}
export interface EventArtifact {
  name: string;
  mediaType: string;
  reference: string;
  sizeBytes?: number;
  digest?: string;
}
export interface EventReceipt {
  receiptId: string;
  state: 'accepted' | 'queued' | 'delivered' | 'retryable' | 'failed' | 'expired';
}
/** One of the App's automations as the owner configured it; never its workflow target. */
export interface AppAutomation {
  automationId: string;
  event: string;
  eventVersion: number;
  /** No current request pauses an automation; treat `paused` like `disabled`. */
  state: 'active' | 'paused' | 'broken' | 'disabled';
  /** The most recent retained receipt, or null before any delivery or after cleanup. */
  lastReceipt: EventReceipt | null;
}
export interface StateRecord { value: Json; version: number }
export interface StateTransaction {
  schemaVersion: number;
  checks: { key: string; version: number | null }[];
  writes: ({ key: string; value: Json } | { key: string; delete: true })[];
  /** Kernel persistence commits these occurrences with the structured writes. */
  occurrences?: EventOccurrence[];
  /** Wake changes commit atomically with the structured writes. */
  wakes?: WakeChange[];
}
/** A kernel-owned wake. `revision` is App-defined and delivered back unchanged. */
export interface Wake {
  id: string;
  dueAtMs: number;
  revision?: string;
}
export type WakeChange = ({ op: 'set' } & Wake) | { op: 'cancel'; id: string };
export interface DeliveredWake extends Required<Wake> {
  /** True when delivery happens after sleep, shutdown or restart. */
  overdue: boolean;
}
export interface HttpRequest {
  url: string;
  method?: string;
  headers?: [string, string][];
  body?: string | Uint8Array;
  connectionId?: string;
  operationId?: string;
}
export interface HttpOpenRequest extends Omit<HttpRequest, 'body'> { hasBody?: boolean }
export type HttpHeaders = { pending: true } | { pending: false; status: number; headers: [string,string][]; url: string };
export type HttpChunk = { pending: true } | { pending: false; done: boolean; chunkBase64: string };
export interface HttpResponse {
  status: number;
  headers: [string, string][];
  bodyBase64: string;
  url: string;
}
export interface ValidationOperation {
  operationId: string;
  /** A spent approval is not returned: it fails `VALIDATION_CONSUMED`. */
  state: 'pending' | 'approved' | 'denied' | 'expired' | 'cancelled' | 'reconciliation';
}

export interface AppSdk {
  /** Throw to return a caller-visible code and message; other errors become HANDLER_FAILED. */
  readonly AppError: typeof AppError;
  readonly paths: Readonly<{ package: string; data: string; temporary: string }>;
  readonly tools: { register<Input = Json, Output = Json | void>(name: string, handler: Handler<Input, Output>): void };
  readonly events: {
    /** Only signed incoming/both events require a handler. */
    register<Payload = Json>(name: string, handler: Handler<Readonly<{ occurrenceId: string; payload: Payload }>>): void;
    emit(occurrence: EventOccurrence, options?: CallOptions): Promise<EventReceipt>;
    status(receiptId: string, options?: CallOptions): Promise<EventReceipt>;
    /** Stable replay identity for an occurrence; see WIRE.md. */
    occurrenceId(sourceKey: string, occurredAtMs: number): string;
    /** Reconcile a due, kernel-classified retryable receipt; never restart a terminal operation. */
    retry(receiptId: string, options?: CallOptions): Promise<EventReceipt>;
    /** The owner's automations of this App's events, read from the kernel. */
    automations(options?: CallOptions): Promise<{ automations: AppAutomation[] }>;
  };
  readonly lifecycle: { on(event: LifecycleEvent, handler: Handler): void };
  readonly state: {
    get(key: string, options?: CallOptions): Promise<StateRecord | null>;
    transaction(transaction: StateTransaction, options?: CallOptions): Promise<{ revision: number; receipts: EventReceipt[] }>;
  };
  /**
   * Kernel-owned wakes. The kernel starts the worker when a wake falls due and
   * delivers it at least once; the App does not need to keep running.
   */
  readonly schedule: {
    set(wake: Wake, options?: CallOptions): Promise<{ wakes: Required<Wake>[] }>;
    cancel(id: string, options?: CallOptions): Promise<{ wakes: Required<Wake>[] }>;
    list(options?: CallOptions): Promise<{ wakes: Required<Wake>[] }>;
    onWake(handler: Handler<DeliveredWake>): void;
  };
  /** Durable cadence schedules against declared incoming events (kernel protocol 1024; requires `capabilities.schedules`). */
  readonly schedules: {
    upsert(spec: { scheduleId: string; eventName: string; spec: Json; enabled?: boolean; attestationRef?: string | null }, options?: CallOptions): Promise<{ scheduleId: string; eventName: string; enabled: boolean; nextFireAtMs: number }>;
    remove(scheduleId: string, options?: CallOptions): Promise<Record<string, never>>;
    list(options?: CallOptions): Promise<{ schedules: Array<{ scheduleId: string; eventName: string; enabled: boolean; nextFireAtMs: number }> }>;
  };
  /** Event generator connections the owner granted this App (kernel protocol 359). */
  readonly connections: {
    list(options?: CallOptions): Promise<{ connections: Array<{ generatorId: string; connectionId: string; actions: string[] }> }>;
    /** Runs one declared action; `context` is a generator-issued reply context from an inbox occurrence. Calls with the same `idempotencyKey` act once; without one, every call acts. An `APP_CONNECTION_OUTCOME_UNCERTAIN` error means the action may have run: retry only with an `idempotencyKey`. */
    action(request: { connectionId: string; action: string; input?: Json; context?: Json; idempotencyKey?: string }, options?: CallOptions): Promise<{ accepted: boolean; result: Json; idempotencyKey: string }>;
  };
  readonly files: {
    atomicReplace(path: string, contents: string | Uint8Array, options?: CallOptions): Promise<{ bytesWritten: number }>;
    /** A kernel-kept copy of private files and state; `quiescent` holds this worker's other SDK writes meanwhile. */
    snapshot(request: { name: string; consistency: 'quiescent' | 'crash_consistent' }, options?: CallOptions): Promise<{ snapshotId: string; consistency: 'quiescent' | 'crash_consistent'; files: number; bytes: number }>;
    /** Copies a granted file into private data, once per grant. */
    import(grantId: string, destination: string, options?: CallOptions): Promise<{ bytesWritten: number; name: string }>;
    /**
     * Offers the owner a copy of one private file (at most 512 KiB); they save it
     * from their terminal or decline. Requires `externalFiles: ["user_selected"]`.
     */
    export(path: string, options?: CallOptions): Promise<{ operationId: string }>;
  };
  readonly http: {
    /** Same adapter installed as worker-global fetch. Network access stays in the kernel. */
    fetch(input: string | URL | Request, init?: RequestInit): Promise<Response>;
    /** Anonymous HTTPS only; no automatic redirects, decoding or body retries. */
    open(request: HttpOpenRequest, options?: CallOptions): Promise<{ streamId: string }>;
    /** At most 64 KiB; only one write may be in flight. Empty chunks require end=true. */
    write(streamId: string, contents: string | Uint8Array, end?: boolean, options?: CallOptions): Promise<{ bytesWritten: number }>;
    /** Bounded pull; pending=true consumes no body data. Headers may be requested again. */
    headers(streamId: string, options?: CallOptions): Promise<HttpHeaders>;
    /** A body chunk is consumed once. Never retry after unknown/lost completion. */
    read(streamId: string, options?: CallOptions): Promise<HttpChunk>;
    cancel(streamId: string, options?: CallOptions): Promise<null>;
    /** Convenience composition with a 512 KiB body/response and one overall deadline. */
    request(request: HttpRequest, options?: CallOptions): Promise<HttpResponse>;
  };
  readonly log: {
    /** `fields` may not use the key `kernel`, which marks the kernel's own notices in `app logs`. */
    write(level: 'debug' | 'info' | 'warn' | 'error', message: string, fields?: Record<string, Json>, options?: CallOptions): Promise<null>;
  };
  readonly host: {
    notify(request: { title: string; body?: string }, options?: CallOptions): Promise<{ notificationId: string }>;
    openLink(url: string, options?: CallOptions): Promise<HostActionOffer>;
    writeClipboard(text: string, options?: CallOptions): Promise<HostActionOffer>;
    /**
     * Asks the owner to share files (requires `externalFiles: ["user_selected"]`).
     * Resolves once they choose, with grants to pass to `files.import`; rejects
     * with `DECLINED` or `EXPIRED`. `accept` lists file name suffixes such as `.md`.
     */
    pickFile(request: { multiple?: boolean; accept?: string[] }, options?: CallOptions): Promise<{ grantIds: string[] }>;
  };
  readonly validation: {
    request(request: { action: string; parameters: Json; operationId?: string; connectionId?: string }, options?: CallOptions): Promise<ValidationOperation>;
    status(operationId: string, options?: CallOptions): Promise<ValidationOperation>;
  };
  /** Completes bootstrap registration. This never asserts sandbox lockdown. */
  ready(options?: CallOptions): Promise<null>;
  /** Bootstrap-only: the context passed to one pending data migration step. */
  migration(step: { from: number; to: number }): MigrationContext;
  /** Bootstrap-only: reports a completed step; the kernel answers `null`. */
  migrationStep(to: number, options?: CallOptions): Promise<null>;
  close(): void;
}

/** Injected into the one App registration function; bootstrap owns readiness and IPC lifetime. */
export type AppBackendSdk = Omit<AppSdk, 'ready' | 'close' | 'migration' | 'migrationStep'>;
export type AppRegistration = (chariox: AppBackendSdk) => void | Promise<void>;

/** State access during one data migration step; every transaction commits at schema version `to`. */
export interface MigrationContext {
  readonly from: number;
  readonly to: number;
  readonly state: {
    get(key: string, options?: CallOptions): Promise<StateRecord | null>;
    transaction(transaction: Pick<StateTransaction, 'checks' | 'writes'>, options?: CallOptions): Promise<{ revision: number; receipts: EventReceipt[] }>;
  };
}
/**
 * A package's `migrations/NNN.js` module, declared as step `{from, to: from + 1, entry}`:
 * `export default async function migrate(chariox) { ... }`. Pending steps run in
 * order before the App's runtime entry is imported; only state calls are admitted.
 */
export type Migration = (chariox: MigrationContext) => void | Promise<void>;

/** Worker bootstrap options, supplied after the trusted launcher established containment. */
export interface AppSdkOptions {
  transport: import('./internal.js').AppTransport;
  generation: string;
  paths: { package: string; data: string; temporary: string };
  /** incomingEvents contains only signed incoming/both event declarations. */
  declarations?: { tools?: string[]; incomingEvents?: string[] };
  limits?: { maxPending?: number; maxHandlers?: number; maxDeadlineMs?: number };
}
export function createAppSdk(options: AppSdkOptions): AppSdk;

/** A pending human copy/link request. The App cannot accept it. */
export interface HostActionOffer {
  operationId: string;
  state: 'pending';
  expiresAtMs: number;
}
