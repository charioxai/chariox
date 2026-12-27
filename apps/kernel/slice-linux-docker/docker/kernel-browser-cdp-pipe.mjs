// Host CDP is a private inherited capability, never a loopback listener.
// Reuse the controller's request/session/event machinery over Chromium's
// NUL-delimited fd 3/4 transport. Bound framing before buffering a whole reply.
import { CdpConnection } from './browser-controller-cdp.mjs';

const MAX_MESSAGE = 16 * 1024 * 1024;
export function connectCdpPipe(input, output, requestTimeoutMs = 5000) {
  const listeners = new Map();
  const emit = (type, event = {}) => {
    for (const listener of listeners.get(type) ?? []) listener(event);
  };
  let pending = [], pendingBytes = 0;
  const flush = () => {
    if (socket.readyState !== 1 || !pending.length) return;
    const bytes = pending.join(''); pending = []; pendingBytes = 0;
    try { input.write(bytes, error => { if (error) socket.close('cdp_pipe_write_error'); }); }
    catch { socket.close('cdp_pipe_write_error'); }
  };
  let closeReason = null;
  const socket = {
    readyState: 1,
    addEventListener(type, listener) {
      const current = listeners.get(type) ?? new Set();
      current.add(listener); listeners.set(type, current);
    },
    send(message) {
      if (socket.readyState !== 1) throw new Error('MD-2: private CDP pipe closed');
      if (typeof message !== 'string') throw new Error('MD-2: private CDP message exceeds limit');
      const messageBytes = Buffer.byteLength(message);
      if (messageBytes + 1 > MAX_MESSAGE || message.includes('\0')) throw new Error('MD-2: private CDP message exceeds limit');
      if (input.writableLength + pendingBytes + messageBytes + 1 > MAX_MESSAGE) {
        socket.close('cdp_pipe_backpressure'); throw new Error('MD-2: private CDP pipe backpressure limit');
      }
      // MP-08/MP-10/MP-11: same ordered CDP messages, one write for the
      // concurrent document/visibility fence. No fence result is cached.
      if (!pending.length) queueMicrotask(flush);
      pending.push(message + '\0'); pendingBytes += messageBytes + 1;
    },
    flush,
    close(reason) {
      if (socket.readyState !== 1) return;
      if (reason && !closeReason) closeReason = reason;
      socket.readyState = 3; pending = []; pendingBytes = 0;
      input.destroy(); output.destroy(); emit('close', { reason: closeReason });
    },
  };
  const connection = new CdpConnection(socket, requestTimeoutMs);
  let buffer = Buffer.alloc(0), size = 0, discarding = null;
  const fail = reason => { buffer = Buffer.alloc(0); size = 0; socket.close(reason); };
  // MP-08/MP-10: a reply above the frame bound (one huge page) fails only its own request:
  // its bytes are skipped to the next delimiter, never buffered. Events and unframed data fail closed.
  const oversizedReply = part => {
    const prefix = Buffer.concat([buffer.subarray(0, Math.min(size, 256)), part.subarray(0, 256)]).toString('latin1');
    const match = /^\{(?:(?:"sessionId":"[^"\\]{1,128}",)?"id":(\d{1,15}),"(?:result|error)"|"id":(\d{1,15}),"sessionId":"[^"\\]{1,128}","(?:result|error)")/.exec(prefix);
    return match?.[1] ?? match?.[2];
  };
  input.on('error', () => fail('cdp_pipe_write_error'));
  output.on('error', () => fail('cdp_pipe_read_error'));
  output.on('end', () => fail('cdp_pipe_eof'));
  output.on('close', () => fail('cdp_pipe_eof'));
  output.on('data', chunk => {
    if (socket.readyState !== 1) return;
    for (let start = 0; start < chunk.length;) {
      const end = chunk.indexOf(0, start);
      const part = chunk.subarray(start, end < 0 ? chunk.length : end);
      if (discarding !== null) {
        if (end < 0) return;
        const id = discarding; discarding = null; start = end + 1;
        emit('message', { data: JSON.stringify({ id: Number(id), error: { message: 'MD-2: private CDP reply exceeds limit' } }) });
        if (socket.readyState !== 1 || !connection.isOpen()) { fail('cdp_pipe_eof'); return; }
        continue;
      }
      const nextSize = size + part.length;
      if (nextSize > MAX_MESSAGE) {
        const id = oversizedReply(part);
        if (id === undefined) { fail('cdp_pipe_oversized_event'); return; }
        discarding = id; size = 0; continue;
      }
      if (nextSize > buffer.length) {
        const grown = Buffer.allocUnsafe(Math.min(MAX_MESSAGE, Math.max(4096, nextSize, buffer.length * 2)));
        buffer.copy(grown, 0, 0, size); buffer = grown;
      }
      part.copy(buffer, size); size = nextSize;
      if (end < 0) return;
      const message = buffer.toString('utf8', 0, size);
      size = 0; start = end + 1;
      emit('message', { data: message });
      if (socket.readyState !== 1 || !connection.isOpen()) { fail('cdp_pipe_eof'); return; }
    }
  });
  return connection;
}
