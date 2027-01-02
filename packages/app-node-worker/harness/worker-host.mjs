// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { AsyncLocalStorage } from 'node:async_hooks';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import * as moduleApi from 'node:module';
import net from 'node:net';
import path from 'node:path';
import { Duplex } from 'node:stream';
import tls from 'node:tls';
import { pathToFileURL } from 'node:url';

const WIRE_VERSION = 1;
const MAX_FRAME_BYTES = 1024 * 1024;
const MAX_SAFE_INTEGER = 9_007_199_254_740_991;
const MAX_CALLS = 64;
const MAX_LIVE_EVENTS = 16;
const MAX_ATOMIC_FILE_BYTES = 512 * 1024;
const HTTP_CHUNK_BYTES = 64 * 1024;
const MAX_SUBSCRIPTIONS = 128;
const SUBSCRIPTION_BUFFER = 16;
const BROKER_SYMBOL = Symbol.for('chariox.app.broker.v1');

const CONFIG = JSON.parse(process.env.CHARIOX_NODE_CONFIG || '{}');
delete process.env.CHARIOX_NODE_CONFIG;

if (!CONFIG.generation || !CONFIG.entryPath || !CONFIG.brokerContract) {
  process.stderr.write('chariox-node-host: missing startup configuration\n');
  process.exit(2);
}

// Block until the Rust supervisor has finished attaching cgroup v2 and the RSS
// watchdog, so zero guest code runs before memory limits are active.
{
  const gate = Buffer.alloc(2);
  let offset = 0;
  while (offset < 2) {
    const n = fs.readSync(4, gate, offset, 2 - offset, null);
    if (n <= 0) {
      process.stderr.write('chariox-node-host: startup gate closed before GO\n');
      process.exit(3);
    }
    offset += n;
  }
  fs.closeSync(4);
  if (gate.toString('ascii') !== 'GO') {
    process.stderr.write('chariox-node-host: invalid startup gate token\n');
    process.exit(3);
  }
}

const generation = String(CONFIG.generation);
const brokerContract = String(CONFIG.brokerContract);
const supports11 = brokerContract === '1.1.0' || brokerContract === '1.2.0';
const supports12 = brokerContract === '1.2.0';
const callScopeStorage = new AsyncLocalStorage();

// ---- FD3 Wire Channel ----

const fd3 = new net.Socket({ fd: 3, readable: true, writable: true });
let readBuffer = Buffer.alloc(0);
let channelClosed = false;
let nextRequestSeq = 0;
const pendingBrokerCalls = new Map(); // id -> { resolve, reject, callId }
const activeCalls = new Map(); // id -> { controller, deadlineMs, isLiveEvent, brokerCallIds: Set<string> }
const subscriptions = new Map(); // id -> { name, queue, waiters, closed, signal }
let nextSubId = 1;

function makeError(code, message, retryable = null) {
  const err = new Error(String(message ?? code));
  err.code = typeof code === 'string' && code.length > 0 ? code : 'HANDLER_FAILED';
  err.retryable = typeof retryable === 'boolean' ? retryable : null;
  return err;
}

function toRemoteError(thrown) {
  const val = thrown?.payload ?? thrown;
  const code = typeof val?.code === 'string' && val.code.length > 0 && val.code.length <= 128 && !/\s/.test(val.code)
    ? val.code
    : 'HANDLER_FAILED';
  const message = String(val?.message ?? val ?? 'handler failed').slice(0, 4096);
  const out = { code, message };
  if (typeof val?.retryable === 'boolean') {
    out.retryable = val.retryable;
  }
  return out;
}

function toSafeInt(value, fieldName) {
  const num = typeof value === 'bigint' ? Number(value) : value;
  if (typeof num !== 'number' || !Number.isSafeInteger(num) || num < 0 || num > MAX_SAFE_INTEGER) {
    throw makeError('INVALID_ARGUMENT', `invalid safe integer for ${fieldName}`);
  }
  return num;
}

function sendFrame(message) {
  if (channelClosed) return;
  const body = Buffer.from(JSON.stringify(message), 'utf8');
  if (body.length === 0 || body.length > MAX_FRAME_BYTES) {
    throw makeError('APP_IPC_FRAME_LIMIT', 'wire frame exceeds 1 MiB limit');
  }
  const header = Buffer.allocUnsafe(4);
  header.writeUInt32BE(body.length, 0);
  fd3.write(Buffer.concat([header, body]));
}

function sendResponse(id, outcome) {
  if (outcome.ok) {
    sendFrame({
      kind: 'response',
      version: WIRE_VERSION,
      generation,
      id,
      result: outcome.value === undefined ? null : outcome.value,
    });
  } else {
    sendFrame({
      kind: 'response',
      version: WIRE_VERSION,
      generation,
      id,
      error: toRemoteError(outcome.error),
    });
  }
}

function sendEvent(name, data) {
  try {
    sendFrame({
      kind: 'event',
      version: WIRE_VERSION,
      generation,
      name,
      data,
    });
  } catch (err) {
    // Fire-and-forget log events must never crash a running handler when closing.
    if (!channelClosed) {
      process.stderr.write(`chariox-node-host: event send failed: ${err?.message ?? err}\n`);
    }
  }
}

function activeCallScope() {
  const scope = callScopeStorage.getStore();
  if (!scope) return null;
  // Background tasks started by a call that already returned normally (for example,
  // timers or IDLE watchers spawned in lifecycle.startup) must not inherit that
  // completed call's expired deadline. Cancelled/timed-out calls still propagate abort.
  if (scope.finished && !scope.controller.signal.aborted) return null;
  return scope;
}

function brokerCall(method, params, explicitDeadlineMs = null) {
  const scope = activeCallScope();
  if (scope?.controller.signal.aborted) {
    return Promise.reject(makeError('CANCELLED', String(scope.controller.signal.reason ?? 'cancelled'), false));
  }
  if (channelClosed) {
    return Promise.reject(makeError('APP_IPC_CLOSED', 'broker channel closed', false));
  }
  const now = Date.now();
  const deadlineMs = explicitDeadlineMs ?? (scope?.deadlineMs ?? now + 30_000);
  if (deadlineMs <= now) {
    return Promise.reject(makeError('DEADLINE_EXCEEDED', 'call deadline exceeded', false));
  }
  const id = `node-${++nextRequestSeq}`;
  return new Promise((resolve, reject) => {
    const entry = { resolve, reject, callId: scope?.id ?? null };
    pendingBrokerCalls.set(id, entry);
    if (scope) {
      scope.brokerCallIds.add(id);
    }
    try {
      sendFrame({
        kind: 'request',
        version: WIRE_VERSION,
        generation,
        id,
        method,
        params: params ?? {},
        deadline_ms: Math.min(deadlineMs, MAX_SAFE_INTEGER),
      });
    } catch (err) {
      pendingBrokerCalls.delete(id);
      if (scope) scope.brokerCallIds.delete(id);
      reject(err);
    }
  });
}

function cleanupCall(method, params) {
  if (channelClosed) return;
  const id = `node-cleanup-${++nextRequestSeq}`;
  try {
    sendFrame({
      kind: 'request',
      version: WIRE_VERSION,
      generation,
      id,
      method,
      params: params ?? {},
      deadline_ms: Math.min(Date.now() + 5_000, MAX_SAFE_INTEGER),
    });
    pendingBrokerCalls.set(id, {
      resolve: () => {},
      reject: () => {},
      callId: null,
    });
  } catch (err) {
    // Cleanup is best-effort when shutting down.
    void err;
  }
}

function cancelBrokerCall(brokerId, reason = 'CANCELLED') {
  const pending = pendingBrokerCalls.get(brokerId);
  if (!pending) return;
  pendingBrokerCalls.delete(brokerId);
  try {
    sendFrame({
      kind: 'cancel',
      version: WIRE_VERSION,
      generation,
      id: brokerId,
    });
  } catch (err) {
    // Channel may already be closing during teardown.
    void err;
  }
  pending.reject(makeError('CANCELLED', String(reason), false));
}

function requireContract11(featureName) {
  if (!supports11) {
    throw makeError(
      'INCOMPATIBLE_CONTRACT',
      `${featureName} requires brokerContract 1.1.0 or newer (current: ${brokerContract})`,
      false,
    );
  }
}

function requireContract12(featureName) {
  if (!supports12) {
    throw makeError(
      'INCOMPATIBLE_CONTRACT',
      `${featureName} requires brokerContract 1.2.0 (current: ${brokerContract})`,
      false,
    );
  }
}

function parseJsonParam(value, fieldName) {
  if (typeof value === 'string') {
    try {
      return JSON.parse(value);
    } catch {
      throw makeError('INVALID_ARGUMENT', `${fieldName} must be valid JSON`);
    }
  }
  return value;
}

function serializeOccurrence(occ) {
  const artifacts = (occ.invocation?.artifacts ?? []).map((a) => ({
    name: String(a.name),
    mediaType: String(a.mediaType),
    reference: String(a.reference),
    sizeBytes: a.sizeBytes == null ? null : toSafeInt(a.sizeBytes, 'artifact.sizeBytes'),
    digest: a.digest ?? null,
  }));
  const out = {
    automationId: String(occ.automationId),
    occurrenceId: String(occ.occurrenceId),
    eventVersion: toSafeInt(occ.eventVersion, 'occurrence.eventVersion'),
    occurredAtMs: toSafeInt(occ.occurredAtMs, 'occurrence.occurredAtMs'),
    payload: parseJsonParam(occ.payload, 'occurrence.payload'),
    invocation: {
      prompt: String(occ.invocation?.prompt ?? ''),
      artifacts,
    },
  };
  if (occ.scheduleRevision != null) {
    out.scheduleRevision = String(occ.scheduleRevision);
  }
  return out;
}

function serializeWake(w) {
  return {
    id: String(w.id),
    dueAtMs: toSafeInt(w.dueAtMs, 'wake.dueAtMs'),
    revision: w.revision == null ? null : String(w.revision),
  };
}

function sleep(ms, signal) {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(makeError('CANCELLED', String(signal.reason ?? 'cancelled'), false));
      return;
    }
    const timer = setTimeout(() => {
      if (signal) signal.removeEventListener('abort', onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(makeError('CANCELLED', String(signal?.reason ?? 'cancelled'), false));
    };
    if (signal) signal.addEventListener('abort', onAbort, { once: true });
  });
}

// ---- Complete Broker SDK Surface (1.0.0 + 1.1.0) ----

let registrySealed = false;
const registered = {
  tools: new Set(),
  events: new Set(),
  lifecycle: new Set(),
};

const registry = Object.freeze({
  tool(name) {
    if (registrySealed) throw makeError('REGISTRY_SEALED', 'registry is sealed after register()');
    registered.tools.add(String(name));
  },
  event(name) {
    if (registrySealed) throw makeError('REGISTRY_SEALED', 'registry is sealed after register()');
    registered.events.add(String(name));
  },
  lifecycle(event) {
    if (registrySealed) throw makeError('REGISTRY_SEALED', 'registry is sealed after register()');
    registered.lifecycle.add(String(event));
  },
});

const state = Object.freeze({
  async get(key) {
    const res = await brokerCall('state.get', { key: String(key) });
    if (res === null || res === undefined) return null;
    return {
      value: typeof res.value === 'string' ? res.value : JSON.stringify(res.value),
      version: BigInt(res.version),
    };
  },
  async transact(tx) {
    const checks = (tx.checks ?? []).map((c) => ({
      key: String(c.key),
      version: c.version == null ? null : toSafeInt(c.version, 'check.version'),
    }));
    const writes = (tx.writes ?? []).map((w) => {
      if (w.tag === 'put') {
        return { key: String(w.val[0]), value: parseJsonParam(w.val[1], 'write.put') };
      }
      if (w.tag === 'delete') {
        return { key: String(w.val), delete: true };
      }
      if ('delete' in w && w.delete) {
        return { key: String(w.key), delete: true };
      }
      return { key: String(w.key), value: parseJsonParam(w.value, 'write.value') };
    });
    const occurrences = (tx.occurrences ?? []).map(serializeOccurrence);
    const wakes = (tx.wakes ?? []).map((w) => {
      if (w.tag === 'set') return { ...serializeWake(w.val), op: 'set' };
      if (w.tag === 'cancel') return { op: 'cancel', id: String(w.val) };
      return w;
    });
    const res = await brokerCall('state.transaction', {
      schemaVersion: toSafeInt(tx.schemaVersion, 'tx.schemaVersion'),
      checks,
      writes,
      occurrences,
      wakes,
    });
    return {
      revision: BigInt(res.revision),
      receipts: (res.receipts ?? []).map((r) => ({
        receiptId: String(r.receiptId),
        state: String(r.state),
      })),
    };
  },
});

const schedule = Object.freeze({
  async set(wake) {
    const res = await brokerCall('schedule.set', serializeWake(wake));
    return (res.wakes ?? []).map((w) => ({
      id: String(w.id),
      dueAtMs: BigInt(w.dueAtMs),
      revision: w.revision ?? null,
    }));
  },
  async cancel(id) {
    const res = await brokerCall('schedule.cancel', { id: String(id) });
    return (res.wakes ?? []).map((w) => ({
      id: String(w.id),
      dueAtMs: BigInt(w.dueAtMs),
      revision: w.revision ?? null,
    }));
  },
  async list() {
    const res = await brokerCall('schedule.list', {});
    return (res.wakes ?? []).map((w) => ({
      id: String(w.id),
      dueAtMs: BigInt(w.dueAtMs),
      revision: w.revision ?? null,
    }));
  },
});

const events = Object.freeze({
  async emit(occurrence) {
    const res = await brokerCall('events.emit', serializeOccurrence(occurrence));
    return { receiptId: String(res.receiptId), state: String(res.state) };
  },
  async publish(event) {
    requireContract12('events.publish');
    const res = await brokerCall('events.publish', {
      eventName: String(event.eventName),
      eventVersion: toSafeInt(event.eventVersion ?? 1, 'event.eventVersion'),
      occurrenceId: String(event.occurrenceId),
      occurredAtMs: toSafeInt(event.occurredAtMs, 'event.occurredAtMs'),
      payload: parseJsonParam(event.payload, 'event.payload'),
    });
    return { published: Boolean(res.published) };
  },
  async status(receiptId) {
    const res = await brokerCall('events.status', { receiptId: String(receiptId) });
    return { receiptId: String(res.receiptId), state: String(res.state) };
  },
  async retry(receiptId) {
    const res = await brokerCall('events.retry', { receiptId: String(receiptId) });
    return { receiptId: String(res.receiptId), state: String(res.state) };
  },
  async automations() {
    const res = await brokerCall('events.automations', {});
    return (res.automations ?? []).map((a) => ({
      automationId: String(a.automationId),
      event: String(a.event),
      eventVersion: Number(a.eventVersion),
      state: String(a.state),
      lastReceipt: a.lastReceipt == null
        ? null
        : { receiptId: String(a.lastReceipt.receiptId), state: String(a.lastReceipt.state) },
    }));
  },
  occurrenceId(sourceKey, occurredAtMs) {
    const key = String(sourceKey);
    const ms = toSafeInt(occurredAtMs, 'occurredAtMs');
    if (key.length === 0 || key.length > 4096) {
      throw makeError('INVALID_ARGUMENT', 'invalid occurrence identity');
    }
    const digest = createHash('sha256')
      .update(JSON.stringify(['chariox.app-occurrence-id.v1', key, ms]))
      .digest('hex');
    return `evt1.${ms}.${digest}`;
  },
  async subscribe(name) {
    const scope = activeCallScope();
    if (scope?.controller.signal.aborted) {
      throw makeError('CANCELLED', String(scope.controller.signal.reason ?? 'cancelled'), false);
    }
    if (subscriptions.size >= MAX_SUBSCRIPTIONS) {
      throw makeError('APP_BUSY', 'too many live subscriptions');
    }
    const subId = nextSubId++;
    const sub = {
      id: subId,
      name: String(name),
      queue: [],
      pullWaiters: [],
      pushWaiters: [],
      closed: false,
    };
    subscriptions.set(subId, sub);
    const closeSub = () => {
      if (sub.closed) return;
      sub.closed = true;
      subscriptions.delete(subId);
      while (sub.pullWaiters.length > 0) {
        sub.pullWaiters.shift().resolve({ value: undefined, done: true });
      }
      while (sub.pushWaiters.length > 0) {
        sub.pushWaiters.shift().reject(makeError('NO_SUBSCRIBER', 'subscription closed'));
      }
    };
    if (scope) {
      scope.controller.signal.addEventListener('abort', closeSub, { once: true });
    }
    return {
      [Symbol.asyncIterator]() {
        return this;
      },
      next() {
        if (sub.queue.length > 0) {
          const item = sub.queue.shift();
          if (sub.pushWaiters.length > 0) {
            const waiter = sub.pushWaiters.shift();
            sub.queue.push(waiter.item);
            waiter.resolve();
          }
          return Promise.resolve({ value: item, done: false });
        }
        if (sub.closed) {
          return Promise.resolve({ value: undefined, done: true });
        }
        return new Promise((resolve) => {
          sub.pullWaiters.push({ resolve });
        });
      },
      return() {
        closeSub();
        return Promise.resolve({ value: undefined, done: true });
      },
    };
  },
});

async function deliverLiveEvent(name, data, signal) {
  const matching = [];
  for (const sub of subscriptions.values()) {
    if (!sub.closed && sub.name === name) {
      matching.push(sub);
    }
  }
  if (matching.length === 0) {
    throw makeError('NO_SUBSCRIBER', 'no live subscription');
  }
  const event = { name, data: typeof data === 'string' ? data : JSON.stringify(data) };
  await Promise.all(
    matching.map((sub) => {
      if (sub.closed) {
        return Promise.reject(makeError('NO_SUBSCRIBER', 'subscription closed'));
      }
      if (sub.pullWaiters.length > 0) {
        sub.pullWaiters.shift().resolve({ value: event, done: false });
        return Promise.resolve();
      }
      if (sub.queue.length < SUBSCRIPTION_BUFFER) {
        sub.queue.push(event);
        return Promise.resolve();
      }
      return new Promise((resolve, reject) => {
        const entry = { item: event, resolve, reject };
        sub.pushWaiters.push(entry);
        const onAbort = () => {
          const idx = sub.pushWaiters.indexOf(entry);
          if (idx >= 0) sub.pushWaiters.splice(idx, 1);
          reject(makeError('CANCELLED', 'live event cancelled', false));
        };
        if (signal) {
          if (signal.aborted) {
            onAbort();
          } else {
            signal.addEventListener('abort', onAbort, { once: true });
          }
        }
      });
    }),
  );
  return null;
}

const connections = Object.freeze({
  async list() {
    const res = await brokerCall('connections.list', {});
    return (res.connections ?? []).map((c) => ({
      generatorId: String(c.generatorId),
      connectionId: String(c.connectionId),
      actions: Array.isArray(c.actions) ? c.actions.map(String) : [],
    }));
  },
  async action(request) {
    const params = {
      connectionId: String(request.connectionId),
      action: String(request.action),
    };
    if (request.input != null) params.input = parseJsonParam(request.input, 'connections.action.input');
    if (request.context != null) params.context = parseJsonParam(request.context, 'connections.action.context');
    if (request.idempotencyKey != null) params.idempotencyKey = String(request.idempotencyKey);
    const res = await brokerCall('connections.action', params);
    return {
      accepted: Boolean(res.accepted),
      result: typeof res.result === 'string' ? res.result : JSON.stringify(res.result),
      idempotencyKey: String(res.idempotencyKey),
    };
  },
});

const files = Object.freeze({
  async atomicReplace(filePath, contents) {
    const chunks = [];
    let total = 0;
    if (contents instanceof Uint8Array) {
      total = contents.byteLength;
      if (total > MAX_ATOMIC_FILE_BYTES) {
        throw makeError('APP_FILE_LIMIT', 'atomic replace exceeds the 512 KiB broker frame limit');
      }
      chunks.push(Buffer.from(contents));
    } else if (typeof contents === 'string') {
      const buf = Buffer.from(contents, 'utf8');
      if (buf.length > MAX_ATOMIC_FILE_BYTES) {
        throw makeError('APP_FILE_LIMIT', 'atomic replace exceeds the 512 KiB broker frame limit');
      }
      chunks.push(buf);
    } else if (contents && typeof contents[Symbol.asyncIterator] === 'function') {
      for await (const part of contents) {
        const buf = Buffer.from(part);
        total += buf.length;
        if (total > MAX_ATOMIC_FILE_BYTES) {
          throw makeError('APP_FILE_LIMIT', 'atomic replace exceeds the 512 KiB broker frame limit');
        }
        chunks.push(buf);
      }
    } else {
      throw makeError('INVALID_ARGUMENT', 'atomicReplace requires bytes or AsyncIterable<Uint8Array>');
    }
    const res = await brokerCall('files.atomic_replace', {
      path: String(filePath),
      contentsBase64: Buffer.concat(chunks).toString('base64'),
    });
    return BigInt(res.bytesWritten);
  },
  async snapshot(name, consistency) {
    const wireConsistency = consistency === 'quiescent' ? 'quiescent' : 'crash_consistent';
    const res = await brokerCall('files.snapshot', {
      name: String(name),
      consistency: wireConsistency,
    });
    return {
      snapshotId: String(res.snapshotId),
      consistency,
      files: BigInt(res.files),
      bytes: BigInt(res.bytes),
    };
  },
  async import(grantId, destination) {
    const res = await brokerCall('files.import', {
      grantId: String(grantId),
      destination: String(destination),
    });
    return [BigInt(res.bytesWritten), String(res.name)];
  },
  async export(filePath) {
    const res = await brokerCall('files.export', { path: String(filePath) });
    return String(res.operationId);
  },
});

const http = Object.freeze({
  async fetch(request, body = null) {
    const scope = activeCallScope();
    const signal = scope?.controller.signal;
    const params = {
      url: String(request.url),
      method: String(request.method ?? 'GET'),
      headers: Array.isArray(request.headers)
        ? request.headers.map(([k, v]) => [String(k), String(v)])
        : [],
      hasBody: body != null,
    };
    if (request.connectionId != null) params.connectionId = String(request.connectionId);
    if (request.operationId != null) params.operationId = String(request.operationId);

    const opened = await brokerCall('http.open', params);
    const streamId = String(opened.streamId);
    let streamCancelled = false;
    const cancelStream = () => {
      if (streamCancelled) return;
      streamCancelled = true;
      cleanupCall('http.cancel', { streamId });
    };

    try {
      if (body != null) {
        const iterable = body instanceof Uint8Array
          ? [body]
          : typeof body === 'string'
            ? [Buffer.from(body, 'utf8')]
            : body;
        for await (const chunk of iterable) {
          const bytes = Buffer.from(chunk);
          for (let i = 0; i < bytes.length; i += HTTP_CHUNK_BYTES) {
            const slice = bytes.subarray(i, i + HTTP_CHUNK_BYTES);
            await brokerCall('http.write', {
              streamId,
              bodyBase64: slice.toString('base64'),
              end: false,
            });
          }
        }
        await brokerCall('http.write', { streamId, bodyBase64: '', end: true });
      }

      let head;
      while (true) {
        const res = await brokerCall('http.headers', { streamId });
        if (res.pending === true) {
          await sleep(10, signal);
          continue;
        }
        head = {
          status: Number(res.status),
          headers: Array.isArray(res.headers) ? res.headers : [],
          url: String(res.url ?? request.url),
        };
        break;
      }

      let done = false;
      const bodyStream = {
        [Symbol.asyncIterator]() {
          return this;
        },
        async next() {
          if (done || streamCancelled) {
            return { value: undefined, done: true };
          }
          while (true) {
            const res = await brokerCall('http.read', { streamId });
            if (res.pending === true) {
              await sleep(10, signal);
              continue;
            }
            if (res.done === true) {
              done = true;
              streamCancelled = true;
              return { value: undefined, done: true };
            }
            const bytes = new Uint8Array(Buffer.from(String(res.chunkBase64), 'base64'));
            return { value: bytes, done: false };
          }
        },
        return() {
          done = true;
          cancelStream();
          return Promise.resolve({ value: undefined, done: true });
        },
      };
      if (signal) {
        signal.addEventListener('abort', cancelStream, { once: true });
      }
      return [head, bodyStream];
    } catch (err) {
      cancelStream();
      throw err;
    }
  },
});

const log = Object.freeze({
  write(level, message, fields = '{}') {
    const normalized = ['debug', 'info', 'warn', 'error'].includes(level) ? level : 'info';
    let parsedFields = {};
    if (typeof fields === 'string') {
      try {
        parsedFields = JSON.parse(fields);
      } catch {
        parsedFields = { raw: fields };
      }
    } else if (fields && typeof fields === 'object') {
      parsedFields = fields;
    }
    cleanupCall('log.write', {
      level: normalized,
      message: String(message).slice(0, 4096),
      fields: parsedFields,
    });
  },
});

function parsePicked(res) {
  if (res.state === 'granted') {
    return { state: 'granted', grantIds: Array.isArray(res.grantIds) ? res.grantIds.map(String) : [] };
  }
  if (res.state === 'pending') {
    return { state: 'pending', operationId: String(res.operationId) };
  }
  if (res.state === 'declined') return { state: 'declined' };
  if (res.state === 'expired') return { state: 'expired' };
  throw makeError('APP_BROKER_PROTOCOL', 'invalid file picker response');
}

function parsePickedFolder(res) {
  if (res.state === 'granted') {
    if (typeof res.grantId !== 'string' || res.grantId.length === 0) {
      throw makeError('APP_BROKER_PROTOCOL', 'invalid folder picker response');
    }
    return { state: 'granted', grantId: String(res.grantId) };
  }
  if (res.state === 'pending') {
    return {
      state: 'pending',
      operationId: String(res.operationId),
      requestedMode: res.requestedMode == null ? 'read_only' : String(res.requestedMode),
    };
  }
  if (res.state === 'declined') return { state: 'declined' };
  if (res.state === 'expired') return { state: 'expired' };
  throw makeError('APP_BROKER_PROTOCOL', 'invalid folder picker response');
}

const host = Object.freeze({
  async openLink(url) {
    const res = await brokerCall('host.open_link', { url: String(url) });
    return { offerId: String(res.operationId), state: String(res.state) };
  },
  async writeClipboard(text) {
    const res = await brokerCall('host.clipboard_write', { text: String(text) });
    return { offerId: String(res.operationId), state: String(res.state) };
  },
  async notifyPerson(opts) {
    const payload = { title: String(opts?.title ?? '') };
    if (opts?.body !== undefined && opts?.body !== null) payload.body = String(opts.body);
    if (opts?.tag !== undefined && opts?.tag !== null) payload.tag = String(opts.tag);
    const res = await brokerCall('host.notify_person', payload);
    return { ok: Boolean(res?.ok), noticeId: String(res?.noticeId ?? '') };
  },
  async requestFile(request) {
    const res = await brokerCall('host.pick_file', {
      multiple: Boolean(request?.multiple),
      accept: Array.isArray(request?.accept) ? request.accept.map(String) : [],
    });
    return parsePicked(res);
  },
  async awaitFile(operationId, waitMs) {
    const scope = activeCallScope();
    const signal = scope?.controller.signal;
    const until = Date.now() + Math.max(0, Number(waitMs ?? 0));
    let pendingId = String(operationId);
    const onAbort = () => cleanupCall('host.pick_file_cancel', { operationId: pendingId });
    if (signal) signal.addEventListener('abort', onAbort, { once: true });
    try {
      while (true) {
        const picked = parsePicked(await brokerCall('host.pick_file_status', { operationId: pendingId }));
        if (picked.state !== 'pending' || Date.now() >= until) {
          return picked;
        }
        await sleep(100, signal);
      }
    } finally {
      if (signal) signal.removeEventListener('abort', onAbort);
    }
  },
  async pickFile(request) {
    const scope = activeCallScope();
    const signal = scope?.controller.signal;
    let stateVal = await host.requestFile(request);
    let pendingId = stateVal.state === 'pending' ? stateVal.operationId : null;
    const onAbort = () => {
      if (pendingId) cleanupCall('host.pick_file_cancel', { operationId: pendingId });
    };
    if (signal) signal.addEventListener('abort', onAbort, { once: true });
    try {
      while (true) {
        if (stateVal.state === 'granted') {
          pendingId = null;
          return stateVal.grantIds;
        }
        if (stateVal.state === 'declined') {
          pendingId = null;
          throw makeError('CANCELLED', 'file selection cancelled', false);
        }
        if (stateVal.state === 'expired') {
          pendingId = null;
          throw makeError('FILE_PICK_EXPIRED', 'file selection expired; pick again', false);
        }
        pendingId = stateVal.operationId;
        await sleep(25, signal);
        stateVal = parsePicked(await brokerCall('host.pick_file_status', { operationId: pendingId }));
      }
    } finally {
      if (signal) signal.removeEventListener('abort', onAbort);
    }
  },
  async requestFolder(request = {}) {
    const params = {
      reason: request?.reason == null ? '' : String(request.reason),
    };
    if (request?.mode != null) {
      params.mode = String(request.mode);
    }
    const res = await brokerCall('host.pick_folder', params);
    return parsePickedFolder(res);
  },
  async awaitFolder(operationId, waitMs) {
    const scope = activeCallScope();
    const signal = scope?.controller.signal;
    const until = Date.now() + Math.max(0, Number(waitMs ?? 0));
    let pendingId = String(operationId);
    const onAbort = () => cleanupCall('host.pick_folder_cancel', { operationId: pendingId });
    if (signal?.aborted) {
      onAbort();
    } else if (signal) {
      signal.addEventListener('abort', onAbort, { once: true });
    }
    try {
      while (true) {
        const picked = parsePickedFolder(
          await brokerCall('host.pick_folder_status', { operationId: pendingId }),
        );
        if (picked.state !== 'pending' || Date.now() >= until) {
          return picked;
        }
        await sleep(100, signal);
      }
    } finally {
      if (signal) signal.removeEventListener('abort', onAbort);
    }
  },
  async pickFolder(request = {}) {
    const scope = activeCallScope();
    const signal = scope?.controller.signal;
    let stateVal = await host.requestFolder(request);
    let pendingId = stateVal.state === 'pending' ? stateVal.operationId : null;
    const onAbort = () => {
      if (pendingId) cleanupCall('host.pick_folder_cancel', { operationId: pendingId });
    };
    if (signal?.aborted) {
      onAbort();
    } else if (signal) {
      signal.addEventListener('abort', onAbort, { once: true });
    }
    try {
      while (true) {
        if (stateVal.state === 'granted') {
          pendingId = null;
          return stateVal.grantId;
        }
        if (stateVal.state === 'declined') {
          pendingId = null;
          throw makeError('CANCELLED', 'folder selection cancelled', false);
        }
        if (stateVal.state === 'expired') {
          pendingId = null;
          throw makeError('FOLDER_PICK_EXPIRED', 'folder selection expired; pick again', false);
        }
        pendingId = stateVal.operationId;
        await sleep(25, signal);
        stateVal = parsePickedFolder(
          await brokerCall('host.pick_folder_status', { operationId: pendingId }),
        );
      }
    } finally {
      if (signal) signal.removeEventListener('abort', onAbort);
    }
  },
});

const validation = Object.freeze({
  async request(req) {
    const params = {
      action: String(req.action),
      parameters: parseJsonParam(req.parameters, 'validation.request.parameters'),
    };
    if (req.operationId != null) params.operationId = String(req.operationId);
    if (req.connectionId != null) params.connectionId = String(req.connectionId);
    const res = await brokerCall('validation.request', params);
    return { operationId: String(res.operationId), state: String(res.state) };
  },
  async status(operationId) {
    const res = await brokerCall('validation.status', { operationId: String(operationId) });
    return { operationId: String(res.operationId), state: String(res.state) };
  },
});

// ---- 1.1.0 Additive Interfaces ----

function mapRoute(r) {
  return {
    routeId: String(r.routeId),
    event: String(r.event),
    repository: String(r.repository),
    sourceEventType: String(r.sourceEventType),
    sourceEventVersion: Number(r.sourceEventVersion),
    active: Boolean(r.active),
    pending: BigInt(r.pending),
    delivered: BigInt(r.delivered),
    failed: BigInt(r.failed),
    expired: BigInt(r.expired),
  };
}

function mapTarget(t) {
  return {
    automationId: String(t.automationId),
    event: String(t.event),
    kind: String(t.kind),
    agentId: t.agentId == null ? null : String(t.agentId),
    state: String(t.state),
  };
}

const eventRouting = Object.freeze({
  async ensureRoute(spec) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.ensure_route', {
      routeId: String(spec.routeId),
      event: String(spec.event),
      repository: String(spec.repository),
      sourceEventType: String(spec.sourceEventType),
      sourceEventVersion: toSafeInt(spec.sourceEventVersion, 'sourceEventVersion'),
    });
    return mapRoute(res);
  },
  async removeRoute(routeId) {
    requireContract11('event-routing');
    await brokerCall('routing.remove_route', { routeId: String(routeId) });
  },
  async setRouteActive(routeId, active) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.set_route_active', {
      routeId: String(routeId),
      active: Boolean(active),
    });
    return mapRoute(res);
  },
  async listRoutes() {
    requireContract11('event-routing');
    const res = await brokerCall('routing.list_routes', {});
    return (res.routes ?? []).map(mapRoute);
  },
  async connectionStatus() {
    requireContract11('event-routing');
    const res = await brokerCall('routing.connection_status', {});
    return {
      generatorId: String(res.generatorId),
      connectionId: res.connectionId == null ? null : String(res.connectionId),
      status: String(res.status),
      maxRoutes: Number(res.maxRoutes),
      routes: Number(res.routes),
    };
  },
  async connectionResources(query = null, cursor = null, limit = 50) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.connection_resources', {
      query: query == null ? null : String(query),
      cursor: cursor == null ? null : String(cursor),
      limit: toSafeInt(limit, 'limit'),
    });
    return typeof res.page === 'string' ? res.page : JSON.stringify(res.page);
  },
  async startAuthorization(returnUrl = null) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.start_authorization', {
      returnUrl: returnUrl == null ? null : String(returnUrl),
    });
    return { authorizationId: String(res.authorizationId), url: String(res.url) };
  },
  async bindAgent(event, agentId = null) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.bind_agent', {
      event: String(event),
      agentId: agentId == null ? null : String(agentId),
    });
    return mapTarget(res);
  },
  async bindWorkflow(event, sessionId, publicationRef, queueRef = null) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.bind_workflow', {
      event: String(event),
      sessionId: String(sessionId),
      publicationRef: String(publicationRef),
      queueRef: queueRef == null ? null : String(queueRef),
    });
    return mapTarget(res);
  },
  async unbindTarget(automationId) {
    requireContract11('event-routing');
    await brokerCall('routing.unbind_target', { automationId: String(automationId) });
  },
  async listTargets() {
    requireContract11('event-routing');
    const res = await brokerCall('routing.list_targets', {});
    return (res.targets ?? []).map(mapTarget);
  },
  async upsertFilterRule(spec) {
    requireContract11('event-routing');
    const res = await brokerCall('routing.upsert_filter_rule', {
      ruleId: String(spec.ruleId),
      repository: String(spec.repository),
      sourceEvent: String(spec.sourceEvent),
      sourceEventVersion: toSafeInt(spec.sourceEventVersion, 'sourceEventVersion'),
      targetEvent: String(spec.targetEvent),
      filter: parseJsonParam(spec.filter, 'filter'),
      enabled: spec.enabled == null ? true : Boolean(spec.enabled),
      attestationRef: spec.attestationRef == null ? null : String(spec.attestationRef),
    });
    return {
      ruleId: String(res.ruleId),
      routeId: String(res.routeId),
      sourceEvent: String(res.sourceEvent),
      targetEvent: String(res.targetEvent),
      enabled: Boolean(res.enabled),
    };
  },
});

function mapSchedule(s) {
  return {
    scheduleId: String(s.scheduleId),
    eventName: String(s.eventName),
    enabled: Boolean(s.enabled),
    nextFireAtMs: BigInt(s.nextFireAtMs),
  };
}

const schedules = Object.freeze({
  async upsertSchedule(spec) {
    requireContract11('schedules');
    const res = await brokerCall('schedules.upsert_schedule', {
      scheduleId: String(spec.scheduleId),
      eventName: String(spec.eventName),
      spec: parseJsonParam(spec.spec, 'spec'),
      enabled: spec.enabled == null ? true : Boolean(spec.enabled),
      attestationRef: spec.attestationRef == null ? null : String(spec.attestationRef),
    });
    return mapSchedule(res);
  },
  async removeSchedule(scheduleId) {
    requireContract11('schedules');
    await brokerCall('schedules.remove_schedule', { scheduleId: String(scheduleId) });
  },
  async listSchedules() {
    requireContract11('schedules');
    const res = await brokerCall('schedules.list_schedules', {});
    return (res.schedules ?? []).map(mapSchedule);
  },
});

const workspace = Object.freeze({
  async changes(worktree) {
    requireContract11('workspace');
    const res = await brokerCall('workspace.changes', { worktree: String(worktree) });
    return typeof res === 'string' ? res : JSON.stringify(res);
  },
  async commit(worktree, fileList, message, branch = null, account = '') {
    requireContract11('workspace');
    const res = await brokerCall('workspace.commit', {
      worktree: String(worktree),
      files: Array.isArray(fileList) ? fileList.map(String) : [],
      message: String(message),
      branch: branch == null ? null : String(branch),
      account: String(account),
    });
    return typeof res === 'string' ? res : JSON.stringify(res);
  },
  async push(worktree, account) {
    requireContract11('workspace');
    const res = await brokerCall('workspace.push', {
      worktree: String(worktree),
      account: String(account),
    });
    return typeof res === 'string' ? res : JSON.stringify(res);
  },
});

const MAX_FOLDER_WRITE_BYTES = 512 * 1024;

const folders = Object.freeze({
  async list(grantId, relPath = '') {
    requireContract11('folders');
    const res = await brokerCall('folders.list', {
      grantId: String(grantId),
      path: relPath == null ? '' : String(relPath),
    });
    return Array.isArray(res?.entries) ? res.entries : [];
  },
  /** The whole file, or with `{ offset, length }` a part of it. */
  async read(grantId, relPath, part = null) {
    requireContract11('folders');
    const res = await brokerCall('folders.read', {
      grantId: String(grantId),
      path: String(relPath),
      ...(part ? { offset: toSafeInt(part.offset ?? 0, 'read.offset'), length: toSafeInt(part.length, 'read.length') } : {}),
    });
    return new Uint8Array(Buffer.from(String(res?.bytesBase64 ?? ''), 'base64'));
  },
  async readText(grantId, relPath) {
    const bytes = await folders.read(grantId, relPath);
    return new TextDecoder().decode(bytes);
  },
  async write(grantId, relPath, contents) {
    requireContract11('folders');
    const buf = typeof contents === 'string'
      ? Buffer.from(contents, 'utf8')
      : Buffer.from(contents instanceof Uint8Array ? contents : new Uint8Array(contents));
    if (buf.length > MAX_FOLDER_WRITE_BYTES) {
      throw makeError('QUOTA_EXCEEDED', 'File exceeds broker write limit', false);
    }
    const res = await brokerCall('folders.write', {
      grantId: String(grantId),
      path: String(relPath),
      bytesBase64: buf.toString('base64'),
    });
    return Number(res?.bytes ?? buf.length);
  },
  async remove(grantId, relPath) {
    requireContract11('folders');
    await brokerCall('folders.remove', {
      grantId: String(grantId),
      path: String(relPath),
    });
  },
});

const harnesses = Object.freeze({
  async launch(request = {}) {
    requireContract11('harnesses');
    const params = {
      provider: String(request?.provider ?? ''),
      requiresWrite: Boolean(request?.requiresWrite ?? false),
      args: Array.isArray(request?.args) ? request.args.map(String) : [],
    };
    if (request?.scope != null) {
      params.scope = String(request.scope);
    }
    if (request?.grantId != null) {
      params.grantId = String(request.grantId);
    }
    if (request?.env && typeof request.env === 'object') {
      const env = {};
      for (const [k, v] of Object.entries(request.env)) {
        env[String(k)] = String(v);
      }
      params.env = env;
    }
    const res = await brokerCall('harnesses.launch', params);
    return {
      runId: String(res.runId),
      scope: String(res.scope),
      grantId: res.grantId ?? null,
    };
  },
  async wait(runId) {
    requireContract11('harnesses');
    const id = String(runId);
    const scope = callScopeStorage.getStore();
    const signal = scope?.controller.signal;
    const onAbort = () => cleanupCall('harnesses.cancel', { runId: id });
    if (signal?.aborted) {
      onAbort();
    } else if (signal) {
      signal.addEventListener('abort', onAbort, { once: true });
    }
    try {
      const res = await brokerCall('harnesses.wait', { runId: id });
      return {
        runId: String(res.runId),
        exitCode: res.exitCode ?? null,
        signal: res.signal ?? null,
        stdout: String(res.stdout ?? ''),
        stderr: String(res.stderr ?? ''),
        stdoutTruncated: Boolean(res.stdoutTruncated),
        stderrTruncated: Boolean(res.stderrTruncated),
        terminatedByRevocation: Boolean(res.terminatedByRevocation),
        workspaceSynced: Boolean(res.workspaceSynced),
      };
    } finally {
      if (signal) signal.removeEventListener('abort', onAbort);
    }
  },
  async cancel(runId) {
    requireContract11('harnesses');
    const res = await brokerCall('harnesses.cancel', { runId: String(runId) });
    return {
      runId: String(res.runId),
      exitCode: res.exitCode ?? null,
      signal: res.signal ?? null,
      stdout: String(res.stdout ?? ''),
      stderr: String(res.stderr ?? ''),
      stdoutTruncated: Boolean(res.stdoutTruncated),
      stderrTruncated: Boolean(res.stderrTruncated),
      terminatedByRevocation: Boolean(res.terminatedByRevocation),
      workspaceSynced: Boolean(res.workspaceSynced),
    };
  },
  async run(request = {}) {
    const handle = await harnesses.launch(request);
    return harnesses.wait(handle.runId);
  },
});

// ---- Broker Contract 1.2.0: Generic Outbound TCP/TLS & DNS (MX/SRV/TXT) ----

const BROKER_SOCKET_SYMBOL = Symbol.for('chariox.app.brokerSocket.v1');

function brokerCallDetached(method, params, timeoutMs = 30_000) {
  if (channelClosed) {
    return {
      id: null,
      promise: Promise.reject(makeError('APP_IPC_CLOSED', 'broker channel closed', false)),
    };
  }
  const id = `node-${++nextRequestSeq}`;
  const deadlineMs = Math.min(Date.now() + timeoutMs, MAX_SAFE_INTEGER);
  const promise = new Promise((resolve, reject) => {
    pendingBrokerCalls.set(id, { resolve, reject, callId: null });
    try {
      sendFrame({
        kind: 'request',
        version: WIRE_VERSION,
        generation,
        id,
        method,
        params: params ?? {},
        deadline_ms: deadlineMs,
      });
    } catch (err) {
      pendingBrokerCalls.delete(id);
      reject(err);
    }
  });
  return { id, promise };
}

/**
 * `node:net.Socket` / `node:tls.TLSSocket`-compatible Duplex stream backed by
 * the kernel `AppTcpBroker` (`tcp.*` RPCs). Enables unmodified Node libraries
 * such as `imapflow` and `nodemailer` to operate inside the network-isolated
 * worker sandbox while keeping TLS termination and Vault secrets in the kernel.
 */
class BrokerSocket extends Duplex {
  constructor(options = {}) {
    super({ allowHalfOpen: false });
    this[BROKER_SOCKET_SYMBOL] = true;
    this.streamId = null;
    this.connecting = true;
    this.encrypted = Boolean(options.tls ?? options.secure ?? false);
    this.authorized = this.encrypted;
    this.authorizationError = null;
    this.remoteAddress = String(options.host ?? '');
    this.remotePort = Number(options.port ?? 0);
    this.remoteFamily = 'IPv4';
    this.localAddress = '127.0.0.1';
    this.localPort = 0;
    this.servername = String(options.servername ?? options.sni ?? options.host ?? '');
    this.bytesRead = 0;
    this.bytesWritten = 0;
    this._connected = false;
    this._closing = false;
    this._upgrading = false;
    this._readingLoop = false;
    this._wantRead = false;
    this._activeReadId = null;
    this._idleTimeoutMs = 0;
    this._idleTimer = null;
    this._writeChain = Promise.resolve();
    this._readyPromise = null;
    this._onTlsEstablished = typeof options.onTlsEstablished === 'function' ? options.onTlsEstablished : null;
  }

  get readyState() {
    if (this._closing || this.destroyed) return 'closed';
    if (this.connecting) return 'opening';
    return 'open';
  }

  address() {
    return { address: this.localAddress, family: this.remoteFamily, port: this.localPort };
  }

  getCipher() {
    if (!this.encrypted) return null;
    return { name: 'TLS_AES_256_GCM_SHA384', standardName: 'TLS_AES_256_GCM_SHA384', version: 'TLSv1.3' };
  }

  setKeepAlive() {
    return this;
  }

  setNoDelay() {
    return this;
  }

  ref() {
    return this;
  }

  unref() {
    return this;
  }

  setTimeout(ms, callback) {
    if (typeof callback === 'function') {
      this.once('timeout', callback);
    }
    this._idleTimeoutMs = Math.max(0, Number(ms) || 0);
    this._armIdleTimer();
    return this;
  }

  _armIdleTimer() {
    if (this._idleTimer) {
      clearTimeout(this._idleTimer);
      this._idleTimer = null;
    }
    if (this._idleTimeoutMs > 0 && !this._closing && !this.destroyed) {
      this._idleTimer = setTimeout(() => {
        this._idleTimer = null;
        this.emit('timeout');
      }, this._idleTimeoutMs);
      this._idleTimer.unref?.();
    }
  }

  _startConnect(options, onConnect) {
    if (typeof onConnect === 'function') {
      this.once(this.encrypted ? 'secureConnect' : 'connect', onConnect);
    }
    const timeoutMs = options.timeoutMs ?? options.timeout ?? 15_000;
    this._readyPromise = brokerCallDetached(
      'tcp.connect',
      {
        host: String(options.host ?? ''),
        port: toSafeInt(options.port ?? 0, 'port'),
        tls: this.encrypted,
        sni: options.servername ?? options.sni ?? null,
        timeoutMs: toSafeInt(timeoutMs, 'timeoutMs'),
      },
      Math.max(timeoutMs + 5_000, 20_000),
    )
      .promise.then(async (res) => {
        if (this._closing || this.destroyed) {
          if (res?.streamId) cleanupCall('tcp.close', { streamId: String(res.streamId) });
          return;
        }
        this.streamId = String(res.streamId);
        this.encrypted = Boolean(res.tls);
        this.authorized = this.encrypted;
        if (res.remoteAddress) this.remoteAddress = String(res.remoteAddress);
        if (res.remotePort) this.remotePort = Number(res.remotePort);
        if (res.servername) this.servername = String(res.servername);
        if (this.encrypted && this._onTlsEstablished) {
          await this._onTlsEstablished(this);
        }
        this.connecting = false;
        this._connected = true;
        this._armIdleTimer();
        this.emit('connect');
        if (this.encrypted) {
          this.emit('secureConnect');
        }
        if (this._wantRead) {
          this._pumpReads();
        }
      })
      .catch((err) => {
        this.connecting = false;
        this.destroy(err);
      });
    return this;
  }

  async bindAccount(accountLabel, username = null, expectedBindingId = null) {
    if (!this.streamId && this._readyPromise) await this._readyPromise;
    if (!this.streamId) {
      throw makeError('STREAM_CLOSED', 'BrokerSocket is not connected', false);
    }
    const params = {
      streamId: this.streamId,
      accountLabel: String(accountLabel),
      username: username == null ? null : String(username),
    };
    if (expectedBindingId != null && String(expectedBindingId).length > 0) {
      params.expectedBindingId = String(expectedBindingId);
    }
    const { promise } = brokerCallDetached('tcp.bind_account', params, 15_000);
    return promise;
  }

  async upgradeTls(serverName = null) {
    if (this._readyPromise) await this._readyPromise;
    if (!this.streamId) {
      throw makeError('STREAM_CLOSED', 'BrokerSocket is not connected', false);
    }
    this._upgrading = true;
    // Wait for any queued writes to flush before initiating kernel STARTTLS.
    await this._writeChain.catch(() => {});
    if (this._activeReadId) {
      cancelBrokerCall(this._activeReadId, 'STARTTLS_UPGRADE');
      this._activeReadId = null;
    }
    const targetName = serverName || this.servername || this.remoteAddress;
    const { promise } = brokerCallDetached(
      'tcp.upgrade_tls',
      {
        streamId: this.streamId,
        serverName: targetName ? String(targetName) : null,
      },
      20_000,
    );
    try {
      await promise;
      this.encrypted = true;
      this.authorized = true;
      if (targetName) this.servername = String(targetName);
      if (this._onTlsEstablished) {
        await this._onTlsEstablished(this);
      }
      this._upgrading = false;
      this._armIdleTimer();
      this.emit('secureConnect');
      if (this._wantRead) {
        this._pumpReads();
      }
      return this;
    } catch (err) {
      this._upgrading = false;
      this.destroy(err);
      throw err;
    }
  }

  _read() {
    this._wantRead = true;
    if (this._connected && !this._upgrading && !this._closing && !this.destroyed) {
      this._pumpReads();
    }
  }

  _pumpReads() {
    if (this._readingLoop || !this._connected || this._upgrading || this._closing || this.destroyed) {
      return;
    }
    this._readingLoop = true;
    (async () => {
      try {
        while (this._wantRead && !this._upgrading && !this._closing && !this.destroyed && this.streamId) {
          const { id, promise } = brokerCallDetached(
            'tcp.read',
            { streamId: this.streamId, maxBytes: 16_384, timeoutMs: 20_000 },
            25_000,
          );
          this._activeReadId = id;
          let res;
          try {
            res = await promise;
          } catch (err) {
            this._activeReadId = null;
            if (this._upgrading || this._closing || this.destroyed) {
              break;
            }
            if (err?.code === 'CANCELLED') {
              continue;
            }
            this.destroy(err);
            return;
          }
          this._activeReadId = null;
          if (this._upgrading || this._closing || this.destroyed) {
            break;
          }
          if (res?.timedOut) {
            continue;
          }
          const chunk = res?.dataBase64 ? Buffer.from(String(res.dataBase64), 'base64') : Buffer.alloc(0);
          if (chunk.length > 0) {
            this.bytesRead += chunk.length;
            this._armIdleTimer();
            const keepGoing = this.push(chunk);
            if (!keepGoing) {
              this._wantRead = false;
              break;
            }
          }
          if (res?.eof) {
            this._wantRead = false;
            this.push(null);
            break;
          }
        }
      } finally {
        this._readingLoop = false;
      }
    })();
  }

  _write(chunk, encoding, callback) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk, encoding);
    this._writeChain = this._writeChain
      .then(async () => {
        if (this._readyPromise) await this._readyPromise;
        if (!this.streamId || this._closing || this.destroyed) {
          throw makeError('STREAM_CLOSED', 'BrokerSocket is closed', false);
        }
        const MAX_WRITE_CHUNK = 256 * 1024;
        for (let offset = 0; offset < buf.length; offset += MAX_WRITE_CHUNK) {
          const slice = buf.subarray(offset, offset + MAX_WRITE_CHUNK);
          const { promise } = brokerCallDetached(
            'tcp.write',
            { streamId: this.streamId, dataBase64: slice.toString('base64') },
            30_000,
          );
          await promise;
        }
        this.bytesWritten += buf.length;
        this._armIdleTimer();
      })
      .then(() => callback(), (err) => callback(err));
  }

  _final(callback) {
    this._writeChain.then(() => callback(), () => callback());
  }

  _destroy(err, callback) {
    this._closing = true;
    this._wantRead = false;
    if (this._idleTimer) {
      clearTimeout(this._idleTimer);
      this._idleTimer = null;
    }
    if (this._activeReadId) {
      cancelBrokerCall(this._activeReadId, 'SOCKET_CLOSED');
      this._activeReadId = null;
    }
    const sid = this.streamId;
    this.streamId = null;
    if (sid) {
      cleanupCall('tcp.close', { streamId: sid });
    }
    callback(err);
  }
}

function isBrokerSocket(candidate) {
  return Boolean(candidate && typeof candidate === 'object' && candidate[BROKER_SOCKET_SYMBOL] === true);
}

const tcp = Object.freeze({
  BrokerSocket,
  async connect(params) {
    requireContract12('tcp');
    return brokerCall('tcp.connect', {
      host: String(params?.host ?? ''),
      port: toSafeInt(params?.port ?? 0, 'port'),
      tls: Boolean(params?.tls ?? true),
      sni: params?.sni == null ? null : String(params.sni),
      timeoutMs: params?.timeoutMs == null ? null : toSafeInt(params.timeoutMs, 'timeoutMs'),
    });
  },
  async upgradeTls(streamId, serverName = null) {
    requireContract12('tcp');
    return brokerCall('tcp.upgrade_tls', {
      streamId: String(streamId),
      serverName: serverName == null ? null : String(serverName),
    });
  },
  async connectAccount(input) {
    requireContract12('tcp');
    return brokerCall('tcp.connect_account', input);
  },
  async connectCalendar(input) {
    requireContract12('tcp');
    return brokerCall('tcp.connect_calendar', input);
  },
  /** Starts one of the App's own sign-ins, inside an action the person confirmed. */
  async startSignIn({ signIn, account, email }) {
    requireContract12('tcp');
    return brokerCall('tcp.start_sign_in', { signIn, account, email });
  },
  /** Answers when the sign-in ends, or after about 20 s with `waiting`. Outlives the call that started it. */
  async signInResult(flowId) {
    requireContract12('tcp');
    return brokerCallDetached('tcp.sign_in_result', { flowId }).promise;
  },
  async disconnectCalendar(account, expected) {
    requireContract12('tcp');
    return brokerCall('tcp.disconnect_calendar', { account, expected });
  },
  async revokeAccount(account, expected) {
    requireContract12('tcp');
    return brokerCall('tcp.revoke_account', { account, expected });
  },
  async calendarAccounts() {
    requireContract12('tcp');
    return brokerCall('tcp.calendar_accounts', {});
  },
  async bindAccount(params) {
    requireContract12('tcp');
    const req = {
      streamId: String(params?.streamId ?? ''),
      accountLabel: String(params?.accountLabel ?? ''),
      username: params?.username == null ? null : String(params.username),
    };
    if (params?.calendar === true) req.calendar = true;
    if (params?.expectedBindingId != null && String(params.expectedBindingId).length > 0) {
      req.expectedBindingId = String(params.expectedBindingId);
    }
    return brokerCall('tcp.bind_account', req);
  },
  async write(streamId, data) {
    requireContract12('tcp');
    const buf = typeof data === 'string' ? Buffer.from(data, 'utf8') : Buffer.from(data);
    return brokerCall('tcp.write', {
      streamId: String(streamId),
      dataBase64: buf.toString('base64'),
    });
  },
  async read(streamId, opts = {}) {
    requireContract12('tcp');
    const res = await brokerCall('tcp.read', {
      streamId: String(streamId),
      maxBytes: opts.maxBytes == null ? null : toSafeInt(opts.maxBytes, 'maxBytes'),
      timeoutMs: opts.timeoutMs == null ? null : toSafeInt(opts.timeoutMs, 'timeoutMs'),
    });
    return {
      data: res?.dataBase64 ? new Uint8Array(Buffer.from(res.dataBase64, 'base64')) : new Uint8Array(0),
      eof: Boolean(res?.eof),
      timedOut: Boolean(res?.timedOut),
    };
  },
  async close(streamId) {
    requireContract12('tcp');
    await brokerCall('tcp.close', { streamId: String(streamId) });
  },
  createConnection(options, connectListener) {
    requireContract12('tcp');
    const opts = typeof options === 'object' && options !== null ? options : {};
    const sock = new BrokerSocket({
      ...opts,
      tls: Boolean(opts.tls ?? opts.secure ?? false),
    });
    return sock._startConnect(opts, connectListener);
  },
  connectTls(options, secureConnectListener) {
    requireContract12('tcp');
    const opts = typeof options === 'object' && options !== null ? options : {};
    if (isBrokerSocket(opts.socket)) {
      const sock = opts.socket;
      if (typeof opts.onTlsEstablished === 'function') {
        sock._onTlsEstablished = opts.onTlsEstablished;
      }
      if (typeof secureConnectListener === 'function') {
        sock.once('secureConnect', secureConnectListener);
      }
      sock.upgradeTls(opts.servername ?? opts.sni ?? opts.host ?? null).catch(() => {
        // Error is emitted on `sock` via `destroy(err)`.
      });
      return sock;
    }
    const sock = new BrokerSocket({ ...opts, tls: true });
    return sock._startConnect(opts, secureConnectListener);
  },
});

function normalizeConnectCallArgs(args) {
  let opts = {};
  let cb;
  if (typeof args[0] === 'number' || (typeof args[0] === 'string' && /^\d+$/.test(args[0]))) {
    opts.port = Number(args[0]);
    if (typeof args[1] === 'string') {
      opts.host = args[1];
      if (typeof args[2] === 'object' && args[2] !== null) {
        opts = { ...args[2], ...opts };
        if (typeof args[3] === 'function') cb = args[3];
      } else if (typeof args[2] === 'function') {
        cb = args[2];
      }
    } else if (typeof args[1] === 'object' && args[1] !== null) {
      opts = { ...args[1], ...opts };
      if (typeof args[2] === 'function') cb = args[2];
    } else if (typeof args[1] === 'function') {
      cb = args[1];
    }
  } else if (args[0] && typeof args[0] === 'object') {
    opts = args[0];
    if (typeof args[1] === 'function') cb = args[1];
  }
  return { opts, cb };
}

// Intercept `node:net` and `node:tls` connection factories when broker contract 1.2.0
// is active so unmodified libraries (`imapflow`, `nodemailer`, etc.) run transparently
// over kernel-brokered `BrokerSocket` streams inside the network-isolated sandbox.
if (supports12) {
  const originalTlsConnect = tls.connect.bind(tls);
  tls.connect = function patchedTlsConnect(...args) {
    const { opts, cb } = normalizeConnectCallArgs(args);
    if (isBrokerSocket(opts.socket) || (opts.host && opts.port)) {
      return tcp.connectTls(opts, cb);
    }
    return originalTlsConnect(...args);
  };
  const originalNetConnect = net.connect.bind(net);
  const patchedNetConnect = function patchedNetConnect(...args) {
    const { opts, cb } = normalizeConnectCallArgs(args);
    if (!opts.path && opts.host && opts.port) {
      return tcp.createConnection({ ...opts, tls: false }, cb);
    }
    return originalNetConnect(...args);
  };
  net.connect = patchedNetConnect;
  net.createConnection = patchedNetConnect;
}

const dns = Object.freeze({
  async resolveSrv(name) {
    requireContract12('dns');
    return brokerCall('dns.resolve_srv', { name: String(name) });
  },
  async resolveMx(domain) {
    requireContract12('dns');
    return brokerCall('dns.resolve_mx', { domain: String(domain) });
  },
  async resolveTxt(name) {
    requireContract12('dns');
    return brokerCall('dns.resolve_txt', { name: String(name) });
  },
});

// Virtualized fetch() routed exclusively through the kernel HTTP broker.
async function brokeredFetch(url, init = {}) {
  const headers = [];
  if (init.headers) {
    if (typeof init.headers.entries === 'function') {
      for (const [k, v] of init.headers.entries()) headers.push([String(k), String(v)]);
    } else if (Array.isArray(init.headers)) {
      for (const [k, v] of init.headers) headers.push([String(k), String(v)]);
    } else if (typeof init.headers === 'object') {
      for (const [k, v] of Object.entries(init.headers)) headers.push([String(k), String(v)]);
    }
  }
  const [head, stream] = await http.fetch(
    {
      url: String(url),
      method: String(init.method ?? 'GET'),
      headers,
      connectionId: init.connectionId ?? null,
      operationId: init.operationId ?? null,
    },
    init.body ?? null,
  );
  let consumed = false;
  async function readAll(limit = 4 * 1024 * 1024) {
    if (consumed) throw makeError('BODY_USED', 'response body already consumed');
    consumed = true;
    const parts = [];
    let size = 0;
    for await (const chunk of stream) {
      size += chunk.byteLength;
      if (size > limit) {
        await stream.return();
        throw makeError('BODY_LIMIT', 'response body exceeds limit');
      }
      parts.push(Buffer.from(chunk));
    }
    return new Uint8Array(Buffer.concat(parts));
  }
  const hdrs = new Headers(head.headers);
  return {
    status: head.status,
    url: head.url,
    ok: head.status >= 200 && head.status < 300,
    headers: hdrs,
    get bodyUsed() {
      return consumed;
    },
    body: Object.assign(stream, { cancel: () => stream.return() }),
    bytes: (opts) => readAll(opts?.limit),
    arrayBuffer: async (opts) => (await readAll(opts?.limit)).buffer,
    text: async (opts) => new TextDecoder().decode(await readAll(opts?.limit)),
    json: async (opts) => JSON.parse(new TextDecoder().decode(await readAll(opts?.limit))),
  };
}

const notifications = Object.freeze({
  async raise({ itemId, title, body = null, itemData = null } = {}) {
    const params = {
      itemId: String(itemId ?? ''),
      title: String(title ?? ''),
    };
    if (body !== null && body !== undefined) {
      params.body = String(body);
    }
    if (itemData !== null && itemData !== undefined) {
      params.itemData = itemData;
    }
    const res = await brokerCall('notifications.raise', params);
    return { cardId: res?.cardId ?? null };
  },
  async clear(itemIds = []) {
    const ids = Array.isArray(itemIds) ? itemIds.map((id) => String(id)) : [];
    const res = await brokerCall('notifications.clear', { itemIds: ids });
    return { cleared: Number(res?.cleared ?? 0) };
  },
});

const WAIT_CHANGE_DEFAULT_MS = 25_000;
const CAMERA_WAIT_CHANGE_MAX_MS = 30_000;
const SOUND_WAIT_CHANGE_MAX_MS = 25_000;

function normalizeWaitSince(sinceRevision) {
  const n = Number(sinceRevision);
  return Number.isFinite(n) && n > 0 ? Math.trunc(n) : 0;
}

function normalizeWaitTimeoutMs(timeoutMs, maxMs, defaultMs = WAIT_CHANGE_DEFAULT_MS) {
  if (timeoutMs == null) return defaultMs;
  const n = Number(timeoutMs);
  if (!Number.isFinite(n)) return defaultMs;
  return Math.max(0, Math.min(Math.trunc(n), maxMs));
}

const deviceCamera = Object.freeze({
  async call(command) {
    return brokerCall('device.camera', { command });
  },
  async previewFrame() {
    return brokerCall('device.camera', { previewFrameOnly: true });
  },
  async readMediaPreview(path, opts = {}) {
    const req = { path: String(path ?? '') };
    if (opts?.maxDimension != null) {
      req.maxDimension = toSafeInt(opts.maxDimension, 'readMediaPreview.maxDimension');
    }
    return brokerCall('device.camera', { readMediaPreview: req });
  },
  async waitChange(sinceRevision, timeoutMs) {
    return brokerCall('device.camera', {
      waitChangeSince: normalizeWaitSince(sinceRevision),
      timeoutMs: normalizeWaitTimeoutMs(timeoutMs, CAMERA_WAIT_CHANGE_MAX_MS),
    });
  },
});

const deviceSound = Object.freeze({
  async call(command) {
    return brokerCall('device.sound', { command });
  },
  async waitChange(sinceRevision, timeoutMs) {
    return brokerCall('device.sound', {
      waitChangeSince: normalizeWaitSince(sinceRevision),
      timeoutMs: normalizeWaitTimeoutMs(timeoutMs, SOUND_WAIT_CHANGE_MAX_MS),
    });
  },
});

// The person's contacts, read only (`capabilities.contacts: "read"`).
const contacts = Object.freeze({
  async search(query, limit) {
    return (await brokerCall('contacts.search', { query: String(query ?? ''), limit })).people;
  },
  async get(id) {
    return (await brokerCall('contacts.get', { id: String(id ?? '') })).person ?? null;
  },
  async lookup({ email, number } = {}) {
    return (await brokerCall('contacts.lookup', { email, number })).people;
  },
});

const agents = Object.freeze({
  async list() {
    const res = await brokerCall('agents.list', {});
    return {
      items: Array.isArray(res?.items) ? res.items : [],
    };
  },
  async prompt(opts) {
    const payload = {
      targetId: String(opts?.targetId ?? ''),
      text: String(opts?.text ?? ''),
    };
    if (opts?.kind !== undefined && opts?.kind !== null) payload.kind = String(opts.kind);
    if (opts?.roomId !== undefined && opts?.roomId !== null) payload.roomId = String(opts.roomId);
    // An agent on another machine, as `chariox.ui.pickAgent` named it.
    if (opts?.machineId !== undefined && opts?.machineId !== null) payload.machineId = String(opts.machineId);
    // The same key again is the same prompt: an App that stopped before it noted the answer may repeat it.
    if (opts?.idempotencyKey !== undefined && opts?.idempotencyKey !== null) {
      payload.idempotencyKey = String(opts.idempotencyKey);
    }
    const res = await brokerCall('agents.prompt', payload);
    return { ok: Boolean(res?.ok), promptId: String(res?.promptId ?? '') };
  },
});

const broker = Object.freeze({
  brokerContract,
  paths: Object.freeze({
    dataDir: CONFIG.dataDir ?? null,
    tmpDir: CONFIG.tmpDir ?? null,
  }),
  registry,
  state,
  schedule,
  events,
  connections,
  files,
  http,
  log,
  host,
  agents,
  validation,
  notifications,
  eventRouting,
  schedules,
  workspace,
  folders,
  harnesses,
  tcp,
  dns,
  deviceCamera,
  deviceSound,
  contacts,
  fetch: brokeredFetch,
});

Object.defineProperty(globalThis, BROKER_SYMBOL, {
  value: broker,
  writable: false,
  configurable: false,
  enumerable: false,
});

globalThis.fetch = brokeredFetch;
globalThis.console = Object.freeze(
  Object.fromEntries(
    ['debug', 'info', 'log', 'warn', 'error'].map((level) => [
      level,
      (...values) => {
        log.write(
          level === 'log' ? 'info' : level,
          values.map((v) => (typeof v === 'string' ? v : String(v))).join(' '),
          '{}',
        );
      },
    ]),
  ),
);

// ---- Virtual ESM Broker Loader Hooks (`chariox:app/*@1.0.0` & `@1.1.0`) ----

const VIRTUAL_MODULES_1_0 = {
  'chariox:app/registry@1.0.0': { prop: 'registry', exports: ['tool', 'event', 'lifecycle'] },
  'chariox:app/state@1.0.0': { prop: 'state', exports: ['get', 'transact'] },
  'chariox:app/schedule@1.0.0': { prop: 'schedule', exports: ['set', 'cancel', 'list'] },
  'chariox:app/events@1.0.0': { prop: 'events', exports: ['emit', 'status', 'retry', 'automations', 'occurrenceId', 'subscribe'] },
  'chariox:app/connections@1.0.0': { prop: 'connections', exports: ['list', 'action'] },
  'chariox:app/files@1.0.0': { prop: 'files', exports: ['atomicReplace', 'snapshot', 'import', 'export'] },
  'chariox:app/http@1.0.0': { prop: 'http', exports: ['fetch'] },
  'chariox:app/log@1.0.0': { prop: 'log', exports: ['write'] },
  'chariox:app/host@1.0.0': { prop: 'host', exports: ['openLink', 'writeClipboard', 'pickFile', 'requestFile', 'awaitFile', 'pickFolder', 'requestFolder', 'awaitFolder'] },
  'chariox:app/validation@1.0.0': { prop: 'validation', exports: ['request', 'status'] },
  'chariox:app/notifications@1.0.0': { prop: 'notifications', exports: ['raise', 'clear'] },
};

const VIRTUAL_MODULES_1_1 = {
  'chariox:app/event-routing@1.1.0': {
    prop: 'eventRouting',
    exports: [
      'ensureRoute', 'removeRoute', 'setRouteActive', 'listRoutes',
      'connectionStatus', 'connectionResources', 'startAuthorization',
      'bindAgent', 'bindWorkflow', 'unbindTarget', 'listTargets',
      'upsertFilterRule',
    ],
  },
  'chariox:app/schedules@1.1.0': {
    prop: 'schedules',
    exports: ['upsertSchedule', 'removeSchedule', 'listSchedules'],
  },
  'chariox:app/workspace@1.1.0': { prop: 'workspace', exports: ['changes', 'commit', 'push'] },
  'chariox:app/folders@1.1.0': { prop: 'folders', exports: ['list', 'read', 'readText', 'write', 'remove'] },
  'chariox:app/harnesses@1.1.0': { prop: 'harnesses', exports: ['launch', 'wait', 'cancel', 'run'] },
};

const VIRTUAL_MODULES_1_2 = {
  'chariox:app/host@1.2.0': {
    prop: 'host',
    exports: [
      'openLink', 'writeClipboard', 'notifyPerson',
      'pickFile', 'requestFile', 'awaitFile',
      'pickFolder', 'requestFolder', 'awaitFolder',
    ],
  },
  'chariox:app/agents@1.2.0': {
    prop: 'agents',
    exports: ['list', 'prompt'],
  },
  'chariox:app/tcp@1.2.0': {
    prop: 'tcp',
    exports: [
      'BrokerSocket', 'connect', 'upgradeTls', 'bindAccount', 'calendarAccounts', 'connectAccount', 'connectCalendar', 'disconnectCalendar', 'revokeAccount',
      'startSignIn', 'signInResult',
      'write', 'read', 'close', 'createConnection', 'connectTls',
    ],
  },
  'chariox:app/dns@1.2.0': {
    prop: 'dns',
    exports: ['resolveSrv', 'resolveMx', 'resolveTxt'],
  },
  'chariox:app/device-camera@1.2.0': {
    prop: 'deviceCamera',
    exports: ['call', 'previewFrame', 'readMediaPreview', 'waitChange'],
  },
  'chariox:app/device-sound@1.2.0': {
    prop: 'deviceSound',
    exports: ['call', 'waitChange'],
  },
  'chariox:app/contacts@1.2.0': { prop: 'contacts', exports: ['search', 'get', 'lookup'] },
};

function virtualModuleSource(specifier) {
  const base = VIRTUAL_MODULES_1_0[specifier];
  const ext11 = VIRTUAL_MODULES_1_1[specifier];
  const ext12 = VIRTUAL_MODULES_1_2[specifier];
  const entry = base ?? (supports11 ? ext11 : null) ?? (supports12 ? ext12 : null);
  if (!entry) {
    if (ext12) {
      throw makeError(
        'INCOMPATIBLE_CONTRACT',
        `module ${specifier} requires brokerContract 1.2.0 (current: ${brokerContract})`,
        false,
      );
    }
    if (ext11) {
      throw makeError(
        'INCOMPATIBLE_CONTRACT',
        `module ${specifier} requires brokerContract 1.1.0 or newer (current: ${brokerContract})`,
        false,
      );
    }
    return null;
  }
  const named = entry.exports
    .filter((name) => name !== 'import' && name !== 'export')
    .map((name) => `export const ${name} = mod.${name};`)
    .join('\n');
  return `const mod = globalThis[Symbol.for('chariox.app.broker.v1')].${entry.prop};\nexport default mod;\n${named}\n`;
}

function installVirtualBrokerLoader() {
  const virtualPrefix = 'chariox-virtual:///';
  if (typeof moduleApi.registerHooks === 'function') {
    moduleApi.registerHooks({
      resolve(specifier, context, nextResolve) {
        if (specifier.startsWith('chariox:app/')) {
          if (Object.hasOwn(VIRTUAL_MODULES_1_2, specifier) && !supports12) {
            throw makeError(
              'INCOMPATIBLE_CONTRACT',
              `module ${specifier} requires brokerContract 1.2.0 (current: ${brokerContract})`,
              false,
            );
          }
          if (Object.hasOwn(VIRTUAL_MODULES_1_1, specifier) && !supports11) {
            throw makeError(
              'INCOMPATIBLE_CONTRACT',
              `module ${specifier} requires brokerContract 1.1.0 or newer (current: ${brokerContract})`,
              false,
            );
          }
          if (
            Object.hasOwn(VIRTUAL_MODULES_1_0, specifier)
            || Object.hasOwn(VIRTUAL_MODULES_1_1, specifier)
            || Object.hasOwn(VIRTUAL_MODULES_1_2, specifier)
          ) {
            return {
              url: `${virtualPrefix}${encodeURIComponent(specifier)}`,
              shortCircuit: true,
            };
          }
        }
        return nextResolve(specifier, context);
      },
      load(url, context, nextLoad) {
        if (url.startsWith(virtualPrefix)) {
          const specifier = decodeURIComponent(url.slice(virtualPrefix.length));
          const source = virtualModuleSource(specifier);
          if (source !== null) {
            return { format: 'module', source, shortCircuit: true };
          }
        }
        return nextLoad(url, context);
      },
    });
    return;
  }
  if (typeof moduleApi.register === 'function') {
    const allowed = {
      ...VIRTUAL_MODULES_1_0,
      ...(supports11 ? VIRTUAL_MODULES_1_1 : {}),
      ...(supports12 ? VIRTUAL_MODULES_1_2 : {}),
    };
    const hookSource = `
      const ALLOWED = ${JSON.stringify(allowed)};
      const PREFIX = ${JSON.stringify(virtualPrefix)};
      const CONTRACT = ${JSON.stringify(brokerContract)};
      const ONLY_1_1 = ${JSON.stringify(Object.keys(VIRTUAL_MODULES_1_1))};
      const ONLY_1_2 = ${JSON.stringify(Object.keys(VIRTUAL_MODULES_1_2))};
      export async function resolve(specifier, context, nextResolve) {
        if (specifier.startsWith('chariox:app/')) {
          if (ONLY_1_2.includes(specifier) && CONTRACT !== '1.2.0') {
            throw new Error('INCOMPATIBLE_CONTRACT: ' + specifier + ' requires brokerContract 1.2.0');
          }
          if (ONLY_1_1.includes(specifier) && CONTRACT !== '1.1.0' && CONTRACT !== '1.2.0') {
            throw new Error('INCOMPATIBLE_CONTRACT: ' + specifier + ' requires brokerContract 1.1.0 or newer');
          }
          if (Object.hasOwn(ALLOWED, specifier)) {
            return { url: PREFIX + encodeURIComponent(specifier), shortCircuit: true };
          }
        }
        return nextResolve(specifier, context);
      }
      export async function load(url, context, nextLoad) {
        if (url.startsWith(PREFIX)) {
          const specifier = decodeURIComponent(url.slice(PREFIX.length));
          const entry = ALLOWED[specifier];
          if (entry) {
            const named = entry.exports
              .filter((n) => n !== 'import' && n !== 'export')
              .map((n) => 'export const ' + n + ' = mod.' + n + ';')
              .join('\\n');
            return {
              format: 'module',
              shortCircuit: true,
              source: "const mod = globalThis[Symbol.for('chariox.app.broker.v1')]." + entry.prop + ";\\nexport default mod;\\n" + named + "\\n",
            };
          }
        }
        return nextLoad(url, context);
      }
    `;
    moduleApi.register(`data:text/javascript;base64,${Buffer.from(hookSource, 'utf8').toString('base64')}`);
  }
}

installVirtualBrokerLoader();

// ---- Incoming Dispatch ----

let appHandlers = null;

function buildInvocationContext(deadlineMs, rawContext, signal) {
  const ctx = rawContext && typeof rawContext === 'object' ? rawContext : {};
  const actor = ctx.actor && typeof ctx.actor === 'object'
    ? { kind: String(ctx.actor.kind), id: String(ctx.actor.id) }
    : null;
  return {
    deadlineMs: BigInt(deadlineMs),
    installationId: typeof ctx.installation_id === 'string' ? ctx.installation_id : null,
    roomId: typeof ctx.room_id === 'string' ? ctx.room_id : null,
    operationId: typeof ctx.operation_id === 'string' ? ctx.operation_id : null,
    agentId: typeof ctx.agent_id === 'string' ? ctx.agent_id : null,
    taskId: typeof ctx.task_id === 'string' ? ctx.task_id : null,
    turnId: typeof ctx.turn_id === 'string' ? ctx.turn_id : null,
    actor,
    signal,
    fetch: brokeredFetch,
    subscribe: (name) => events.subscribe(name),
    broker,
  };
}

function makeCancelFuture(signal) {
  let resolveCancel;
  const promise = new Promise((resolve) => {
    resolveCancel = resolve;
  });
  const onAbort = () => resolveCancel(String(signal.reason ?? 'CANCELLED'));
  if (signal.aborted) {
    resolveCancel(String(signal.reason ?? 'CANCELLED'));
  } else {
    signal.addEventListener('abort', onAbort, { once: true });
  }
  return {
    read: () => promise,
    cancelRead: () => {
      signal.removeEventListener('abort', onAbort);
      resolveCancel('FINISHED');
    },
    drop: () => {
      signal.removeEventListener('abort', onAbort);
    },
  };
}

function wrapAppDefinition(def) {
  if (
    def
    && typeof def.register === 'function'
    && typeof def.callTool === 'function'
    && typeof def.deliverEvent === 'function'
    && typeof def.lifecycle === 'function'
    && typeof def.deliverWake === 'function'
  ) {
    return def;
  }
  return {
    register() {
      for (const name of Object.keys(def.tools ?? {})) registry.tool(name);
      for (const name of Object.keys(def.events ?? {})) registry.event(name);
      for (const name of Object.keys(def.lifecycle ?? {})) registry.lifecycle(name);
    },
    async callTool(name, inputJson, context, cancel) {
      const fn = Object.hasOwn(def.tools ?? {}, name) ? def.tools[name] : null;
      if (!fn) throw makeError('HANDLER_NOT_FOUND', name);
      const parsed = JSON.parse(inputJson);
      const result = await Promise.race([
        Promise.resolve().then(() => fn(parsed, context)),
        cancel.read().then((reason) => {
          throw makeError('CANCELLED', reason, false);
        }),
      ]);
      const encoded = JSON.stringify(result === undefined ? null : result);
      if (typeof encoded !== 'string') throw makeError('INVALID_RESULT', 'handler result is not JSON');
      return encoded;
    },
    async deliverEvent(name, occurrenceId, payloadJson, context, cancel) {
      const fn = Object.hasOwn(def.events ?? {}, name) ? def.events[name] : null;
      if (!fn) throw makeError('HANDLER_NOT_FOUND', name);
      const parsed = JSON.parse(payloadJson);
      const result = await Promise.race([
        Promise.resolve().then(() => fn(parsed, { ...context, occurrenceId })),
        cancel.read().then((reason) => {
          throw makeError('CANCELLED', reason, false);
        }),
      ]);
      const encoded = JSON.stringify(result === undefined ? null : result);
      if (typeof encoded !== 'string') throw makeError('INVALID_RESULT', 'handler result is not JSON');
      return encoded;
    },
    async lifecycle(event, dataJson, context, cancel) {
      const fn = Object.hasOwn(def.lifecycle ?? {}, event) ? def.lifecycle[event] : null;
      if (!fn) return null;
      const parsed = dataJson == null ? null : JSON.parse(dataJson);
      const result = await Promise.race([
        Promise.resolve().then(() => fn(parsed, context)),
        cancel.read().then((reason) => {
          throw makeError('CANCELLED', reason, false);
        }),
      ]);
      if (result === undefined || result === null) return null;
      const encoded = JSON.stringify(result);
      if (typeof encoded !== 'string') throw makeError('INVALID_RESULT', 'handler result is not JSON');
      return encoded;
    },
    async deliverWake(wake, overdue, context, cancel) {
      if (typeof def.wake !== 'function') throw makeError('WAKE_NOT_FOUND', wake.id);
      await Promise.race([
        Promise.resolve().then(() => def.wake(wake, { ...context, overdue })),
        cancel.read().then((reason) => {
          throw makeError('CANCELLED', reason, false);
        }),
      ]);
    },
  };
}

async function handleIncomingRequest(msg) {
  const { id, method, params, deadline_ms: deadlineMs, context } = msg;
  if (activeCalls.has(id)) {
    sendResponse(id, { ok: false, error: makeError('INVALID_ARGUMENT', 'duplicate call id') });
    return;
  }
  if (activeCalls.size >= MAX_CALLS) {
    sendResponse(id, { ok: false, error: makeError('APP_BUSY', 'App has 64 calls in flight', true) });
    return;
  }
  const isLiveEvent = method === 'events.deliver' && params?.data !== undefined && params?.occurrence_id === undefined;
  if (isLiveEvent) {
    let liveCount = 0;
    for (const c of activeCalls.values()) {
      if (c.isLiveEvent) liveCount++;
    }
    if (liveCount >= MAX_LIVE_EVENTS) {
      sendResponse(id, { ok: false, error: makeError('APP_BUSY', 'App has 16 live event deliveries in flight', true) });
      return;
    }
  }
  const remaining = deadlineMs - Date.now();
  if (remaining <= 0) {
    sendResponse(id, { ok: false, error: makeError('DEADLINE_EXCEEDED', 'App call deadline already expired', false) });
    return;
  }

  const controller = new AbortController();
  const callState = {
    id,
    controller,
    deadlineMs,
    isLiveEvent,
    brokerCallIds: new Set(),
    finished: false,
  };
  activeCalls.set(id, callState);
  cancelIdleGc();
  const timer = setTimeout(() => {
    if (!controller.signal.aborted) {
      controller.abort('DEADLINE_EXCEEDED');
      for (const bid of callState.brokerCallIds) {
        cancelBrokerCall(bid, 'DEADLINE_EXCEEDED');
      }
    }
  }, remaining);

  const cancelFuture = makeCancelFuture(controller.signal);
  try {
    const result = await callScopeStorage.run(callState, async () => {
      const ctx = buildInvocationContext(deadlineMs, context, controller.signal);
      if (isLiveEvent) {
        return deliverLiveEvent(String(params.name), params.data, controller.signal);
      }
      if (!appHandlers) {
        throw makeError('APP_UNAVAILABLE', 'App handlers not initialized');
      }
      if (method === 'tools.invoke') {
        const outJson = await appHandlers.callTool(
          String(params.name),
          JSON.stringify(params.input === undefined ? null : params.input),
          ctx,
          cancelFuture,
        );
        return JSON.parse(outJson);
      }
      if (method === 'events.deliver') {
        const outJson = await appHandlers.deliverEvent(
          String(params.name),
          String(params.occurrence_id),
          JSON.stringify(params.payload === undefined ? null : params.payload),
          ctx,
          cancelFuture,
        );
        return JSON.parse(outJson);
      }
      if (method === 'lifecycle.dispatch') {
        const dataJson = params.data === undefined || params.data === null ? null : JSON.stringify(params.data);
        const outJson = await appHandlers.lifecycle(String(params.event), dataJson, ctx, cancelFuture);
        return outJson == null ? null : JSON.parse(outJson);
      }
      if (method === 'schedule.wake') {
        await appHandlers.deliverWake(
          {
            id: String(params.id),
            dueAtMs: BigInt(params.dueAtMs),
            revision: params.revision == null ? null : String(params.revision),
          },
          Boolean(params.overdue),
          ctx,
          cancelFuture,
        );
        return null;
      }
      throw makeError('METHOD_NOT_FOUND', `unknown App handler: ${method}`);
    });
    if (controller.signal.aborted) {
      const reason = String(controller.signal.reason ?? 'CANCELLED');
      const code = reason === 'DEADLINE_EXCEEDED' ? 'DEADLINE_EXCEEDED' : 'CANCELLED';
      sendResponse(id, { ok: false, error: makeError(code, `App call ${code.toLowerCase()}`, false) });
    } else {
      sendResponse(id, { ok: true, value: result });
    }
  } catch (err) {
    if (controller.signal.aborted) {
      const reason = String(controller.signal.reason ?? 'CANCELLED');
      const code = reason === 'DEADLINE_EXCEEDED' ? 'DEADLINE_EXCEEDED' : 'CANCELLED';
      sendResponse(id, { ok: false, error: makeError(code, err?.message ?? code, false) });
    } else {
      sendResponse(id, { ok: false, error: err });
    }
  } finally {
    callState.finished = true;
    clearTimeout(timer);
    cancelFuture.drop();
    activeCalls.delete(id);
    for (const bid of callState.brokerCallIds) {
      cancelBrokerCall(bid, 'FINISHED');
    }
    if (activeCalls.size === 0) {
      scheduleIdleGc();
    }
  }
}

const IDLE_GC_DELAY_MS = 15_000;
let idleGcTimer = null;

function cancelIdleGc() {
  if (idleGcTimer !== null) {
    clearTimeout(idleGcTimer);
    idleGcTimer = null;
  }
}

function scheduleIdleGc() {
  cancelIdleGc();
  if (typeof globalThis.gc !== 'function') return;
  idleGcTimer = setTimeout(() => {
    idleGcTimer = null;
    if (activeCalls.size === 0 && typeof globalThis.gc === 'function') {
      try {
        globalThis.gc();
      } catch {
        // Best-effort idle heap compaction.
      }
    }
  }, IDLE_GC_DELAY_MS);
  if (typeof idleGcTimer.unref === 'function') {
    idleGcTimer.unref();
  }
}

function handleMessage(msg) {
  if (!msg || typeof msg !== 'object' || msg.version !== WIRE_VERSION || msg.generation !== generation) {
    process.stderr.write('chariox-node-host: invalid or stale wire message\n');
    process.exit(4);
  }
  if (msg.kind === 'response') {
    const pending = pendingBrokerCalls.get(msg.id);
    if (!pending) return;
    pendingBrokerCalls.delete(msg.id);
    if (pending.callId) {
      activeCalls.get(pending.callId)?.brokerCallIds.delete(msg.id);
    }
    if ('error' in msg && msg.error != null) {
      pending.reject(makeError(msg.error.code, msg.error.message, msg.error.retryable));
    } else {
      pending.resolve(msg.result);
    }
    return;
  }
  if (msg.kind === 'cancel') {
    const active = activeCalls.get(msg.id);
    if (active && !active.controller.signal.aborted) {
      active.controller.abort('CANCELLED');
      for (const bid of active.brokerCallIds) {
        cancelBrokerCall(bid, 'CANCELLED');
      }
    }
    return;
  }
  if (msg.kind === 'request') {
    void handleIncomingRequest(msg);
  }
}

fd3.on('data', (chunk) => {
  readBuffer = readBuffer.length === 0 ? chunk : Buffer.concat([readBuffer, chunk]);
  while (readBuffer.length >= 4) {
    const length = readBuffer.readUInt32BE(0);
    if (length === 0 || length > MAX_FRAME_BYTES) {
      process.stderr.write('chariox-node-host: frame size limit violated\n');
      process.exit(5);
    }
    if (readBuffer.length < 4 + length) break;
    const payload = readBuffer.subarray(4, 4 + length);
    readBuffer = readBuffer.subarray(4 + length);
    let parsed;
    try {
      parsed = JSON.parse(payload.toString('utf8'));
    } catch (err) {
      process.stderr.write(`chariox-node-host: malformed wire JSON: ${err.message}\n`);
      process.exit(5);
    }
    handleMessage(parsed);
  }
});

fd3.on('close', () => {
  channelClosed = true;
  for (const [id, pending] of pendingBrokerCalls) {
    pendingBrokerCalls.delete(id);
    pending.reject(makeError('APP_IPC_CLOSED', 'broker channel closed', false));
  }
  process.exit(0);
});

fd3.on('error', (err) => {
  channelClosed = true;
  process.stderr.write(`chariox-node-host: FD3 error: ${err.message}\n`);
  process.exit(1);
});

// ---- Startup: Migrations -> Guest Module Import -> register() -> worker.ready ----

async function boot() {
  const migrations = Array.isArray(CONFIG.migrations) ? CONFIG.migrations : [];
  for (const step of migrations) {
    const modPath = path.resolve(CONFIG.releaseRoot, step.entry);
    const mod = await import(pathToFileURL(modPath).href);
    const migrateFn = mod.migrate ?? mod.default?.migrate ?? mod.default;
    if (typeof migrateFn !== 'function') {
      throw makeError('MIGRATION_INVALID', `migration ${step.entry} exports no migrate function`);
    }
    await migrateFn(step.from, step.to, { state });
    await brokerCall('migration.step', { to: step.to }, Date.now() + 120_000);
  }

  const entryMod = await import(pathToFileURL(CONFIG.entryPath).href);
  let target = entryMod.handlers ?? entryMod.default ?? entryMod;
  if (typeof target === 'function') {
    target = await target(broker);
  }
  appHandlers = wrapAppDefinition(target);
  await appHandlers.register();
  registrySealed = true;

  // Keep serving lifecycle.dispatch (e.g. precommit health_check) while
  // worker.ready awaits kernel activation, matching app-wasm-worker.
  const readyPromise = brokerCall(
    'worker.ready',
    {
      tools: [...registered.tools].sort(),
      events: [...registered.events].sort(),
      lifecycle: [...registered.lifecycle].sort(),
    },
    Date.now() + 30_000,
  );
  readyPromise.catch((err) => {
    process.stderr.write(`chariox-node-host: worker.ready rejected: ${err?.code ?? ''} ${err?.message ?? err}\n`);
    process.exit(6);
  });
}

process.on('uncaughtException', (err) => {
  process.stderr.write(`chariox-node-host: uncaughtException: ${err?.stack ?? err}\n`);
  process.exit(1);
});

process.on('unhandledRejection', (reason) => {
  process.stderr.write(`chariox-node-host: unhandledRejection: ${reason?.stack ?? reason}\n`);
  process.exit(1);
});

boot().catch((err) => {
  process.stderr.write(`chariox-node-host: startup failed: ${err?.stack ?? err}\n`);
  process.exit(1);
});
