export interface AppError { code: string; message: string; retryable: boolean | null }
export interface InvocationContext {
  deadlineMs: bigint; installationId: string | null; roomId: string | null;
  operationId: string | null; agentId: string | null; taskId: string | null; turnId: string | null;
  actor: { kind: 'human' | 'agent' | 'background'; id: string } | null;
}
export interface Receipt { receiptId: string; state: string }
export interface Wake { id: string; dueAtMs: bigint; revision: string | null }
export interface Occurrence {
  automationId: string; occurrenceId: string; eventVersion: number; occurredAtMs: bigint;
  payload: string; invocation: { prompt: string; artifacts: Array<{ name: string; mediaType: string; reference: string; sizeBytes: bigint | null; digest: string | null }> };
  scheduleRevision: string | null;
}
export interface LiveEvent { name: string; data: string }
export interface HostStream<T> extends AsyncIterableIterator<T> {
  return(): Promise<IteratorResult<T>>;
}
export class ResourceScope {
  readonly signal: AbortSignal;
  own<T>(pending: Promise<T>, dispose: (value: T) => void | Promise<void>): Promise<T>;
  release(value: unknown): Promise<void>;
  close(reason?: string): Promise<void>;
}
export interface AppContext extends InvocationContext {
  signal: AbortSignal; resources: ResourceScope;
  fetch: typeof fetch;
  subscribe(name: string): Promise<HostStream<LiveEvent>>;
}
export interface AppDefinition {
  // Input schemas belong in the signed declarations; apps choose their input
  // types here and the kernel validates those declarations at the boundary.
  tools?: Record<string, (input: any, context: AppContext) => unknown | Promise<unknown>>;
  events?: Record<string, (input: any, context: AppContext & { occurrenceId: string }) => unknown | Promise<unknown>>;
  lifecycle?: Record<string, (input: any, context: AppContext) => unknown | Promise<unknown>>;
  wake?: (wake: Wake, context: AppContext & { overdue: boolean }) => void | Promise<void>;
}
export interface FutureReader<T> { read(): Promise<T>; cancelRead(): void; drop(): void }
export type ImportPromise<T> = Promise<T> & { cancel?: () => boolean };
export interface Handlers {
  register(): void;
  callTool(name: string, input: string, context: InvocationContext, cancel: FutureReader<string>): Promise<string>;
  deliverEvent(name: string, occurrenceId: string, payload: string, context: InvocationContext, cancel: FutureReader<string>): Promise<string>;
  lifecycle(event: string, data: string | null, context: InvocationContext, cancel: FutureReader<string>): Promise<string | null>;
  deliverWake(wake: Wake, overdue: boolean, context: InvocationContext, cancel: FutureReader<string>): Promise<void>;
}
export function defineApp(app: AppDefinition): Handlers;
export const registry: { tool(name: string): void; event(name: string): void; lifecycle(event: string): void };
export interface StateRecord { value: string; version: bigint }
export interface Transaction {
  schemaVersion: number; checks: Array<{ key: string; version: bigint | null }>;
  writes: Array<{ tag: 'put'; val: [string, string] } | { tag: 'delete'; val: string }>;
  occurrences: Occurrence[]; wakes: Array<{ tag: 'set'; val: Wake } | { tag: 'cancel'; val: string }>;
}
export const state: {
  get(key: string): ImportPromise<StateRecord | null>;
  transact(tx: Transaction): ImportPromise<{ revision: bigint; receipts: Receipt[] }>;
};
export const schedule: { set(wake: Wake): ImportPromise<Wake[]>; cancel(id: string): ImportPromise<Wake[]>; list(): ImportPromise<Wake[]> };
export const events: {
  emit(occurrence: Occurrence): ImportPromise<Receipt>; status(id: string): ImportPromise<Receipt>; retry(id: string): ImportPromise<Receipt>;
  automations(): ImportPromise<Array<{ automationId: string; event: string; eventVersion: number; state: string; lastReceipt: Receipt | null }>>;
  occurrenceId(sourceKey: string, occurredAtMs: bigint): string;
  subscribe(name: string): ImportPromise<HostStream<LiveEvent>>;
};
export const connections: {
  list(): ImportPromise<Array<{ generatorId: string; connectionId: string; actions: string[] }>>;
  action(request: { connectionId: string; action: string; input: string | null; context: string | null; idempotencyKey: string | null }): ImportPromise<{ accepted: boolean; result: string; idempotencyKey: string }>;
};
export const files: {
  atomicReplace(path: string, contents: AsyncIterable<Uint8Array>): ImportPromise<bigint>;
  snapshot(name: string, consistency: 'quiescent' | 'crash-consistent'): ImportPromise<{ snapshotId: string; consistency: 'quiescent' | 'crash-consistent'; files: bigint; bytes: bigint }>;
  import(grantId: string, destination: string): ImportPromise<[bigint, string]>;
  export(path: string): ImportPromise<string>;
};
export const http: {
  fetch(request: { url: string; method: string; headers: Array<[string, string]>; connectionId: string | null; operationId: string | null }, body: AsyncIterable<Uint8Array> | null): ImportPromise<[{ status: number; headers: Array<[string, string]>; url: string }, HostStream<Uint8Array>]>;
};
export const log: { write(level: 'debug' | 'info' | 'warn' | 'error', message: string, fields: string): void };
export type Picked =
  | { state: 'pending'; operationId: string }
  | { state: 'granted'; grantIds: string[] }
  | { state: 'declined' }
  | { state: 'expired' };
export type PickedFolder =
  | { state: 'pending'; operationId: string; requestedMode: 'read_only' | 'read_write' }
  | { state: 'granted'; grantId: string }
  | { state: 'declined' }
  | { state: 'expired' };
export const host: {
  openLink(url: string): ImportPromise<{ offerId: string; state: string }>;
  writeClipboard(text: string): ImportPromise<{ offerId: string; state: string }>;
  pickFile(request: { multiple: boolean; accept: string[] }): ImportPromise<string[]>;
  requestFile?(request: { multiple: boolean; accept: string[] }): ImportPromise<Picked>;
  awaitFile?(operationId: string, waitMs: number): ImportPromise<Picked>;
  pickFolder?(request?: { reason?: string; mode?: 'read_only' | 'read_write' }): ImportPromise<string>;
  requestFolder?(request?: { reason?: string; mode?: 'read_only' | 'read_write' }): ImportPromise<PickedFolder>;
  awaitFolder?(operationId: string, waitMs: number): ImportPromise<PickedFolder>;
};
export interface FolderEntry { name: string; kind: 'file' | 'directory'; size: number }
export const folders: {
  list(grantId: string, path?: string): ImportPromise<FolderEntry[]>;
  read(grantId: string, path: string): ImportPromise<Uint8Array>;
  readText(grantId: string, path: string): ImportPromise<string>;
  write(grantId: string, path: string, contents: string | Uint8Array): ImportPromise<number>;
  remove(grantId: string, path: string): ImportPromise<void>;
};
export interface HarnessLaunchRequest {
  provider: string;
  scope?: 'app_data' | 'approved_folders';
  grantId?: string;
  requiresWrite?: boolean;
  args?: string[];
  env?: Record<string, string>;
}
export interface HarnessRunHandle {
  runId: string;
  scope: 'app_data' | 'approved_folders';
  grantId: string | null;
}
export interface HarnessRunOutput {
  runId: string;
  exitCode: number | null;
  signal: number | null;
  stdout: string;
  stderr: string;
  stdoutTruncated: boolean;
  stderrTruncated: boolean;
  terminatedByRevocation: boolean;
  workspaceSynced: boolean;
}
export const harnesses: {
  launch(request: HarnessLaunchRequest): ImportPromise<HarnessRunHandle>;
  wait(runId: string): ImportPromise<HarnessRunOutput>;
  cancel(runId: string): ImportPromise<HarnessRunOutput>;
  run(request: HarnessLaunchRequest): ImportPromise<HarnessRunOutput>;
};
export interface Operation { operationId: string; state: 'pending' | 'approved' | 'denied' | 'expired' | 'cancelled' | 'reconciliation' }
export const validation: {
  request(request: { action: string; parameters: string; operationId: string | null; connectionId: string | null }): ImportPromise<Operation>;
  status(operationId: string): ImportPromise<Operation>;
};
export class Headers implements Iterable<[string, string]> {
  constructor(init?: Headers | Iterable<[string, string]> | Record<string, string>);
  append(name: string, value: string): void; set(name: string, value: string): void; delete(name: string): void;
  get(name: string): string | null; has(name: string): boolean;
  entries(): IterableIterator<[string, string]>; [Symbol.iterator](): IterableIterator<[string, string]>;
}
export class AppResponse {
  readonly status: number; readonly url: string; readonly ok: boolean; readonly headers: Headers;
  readonly bodyUsed: boolean;
  readonly body: AsyncIterable<Uint8Array> & { cancel(): Promise<void> };
  bytes(options?: { limit: number }): Promise<Uint8Array>; arrayBuffer(options?: { limit: number }): Promise<ArrayBuffer>;
  text(options?: { limit: number }): Promise<string>; json(options?: { limit: number }): Promise<unknown>;
}
export interface FetchOptions {
  method?: string; headers?: Headers | Iterable<[string, string]> | Record<string, string>;
  body?: string | Uint8Array | AsyncIterable<Uint8Array>; signal?: AbortSignal;
  connectionId?: string; operationId?: string;
}
export function fetch(url: string, init?: FetchOptions): Promise<AppResponse>;

export interface ViewChange { seq: number; delta: unknown }
export interface Feed {
  /** Commit `tx` together with one change (at most 8 KiB) for `view_changes`; the feed keeps the last 128. */
  transact(tx: Transaction, delta: unknown): Promise<{ revision: bigint; receipts: Receipt[] }>;
  /** What the `view_changes` tool answers: `dropped` tells a reader that fell behind to read the state again. */
  changes(input?: { since?: number }): Promise<{ latest: number; dropped: boolean; changes: ViewChange[] }>;
}
export function createFeed(store: Pick<typeof state, 'get' | 'transact'>): Feed;
