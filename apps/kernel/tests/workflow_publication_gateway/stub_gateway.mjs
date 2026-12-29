// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Stands in for the ready-built `workflow-publication-main.mjs` bundle: performs
// the exact credential read (`CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE`, unlink,
// authenticated WebSocket upgrade to `CHARIOX_KERNEL_URL`) and exits cleanly
// when the parent's stdin pipe closes.
import { randomBytes } from 'node:crypto';
import { readFileSync, statSync, unlinkSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';

const host = process.env.HOST ?? '127.0.0.1';
const port = Number(process.env.PORT);
const sessionId = process.env.CHARIOX_PUBLICATION_SESSION_ID;
const publicationId = process.env.CHARIOX_PUBLICATION_ID;
const kernelUrl = process.env.CHARIOX_KERNEL_URL;
if (!Number.isInteger(port) || port < 0 || port > 65535 || !sessionId || !publicationId || !kernelUrl) {
  process.stderr.write('missing required workflow-publication environment variables\n');
  process.exit(2);
}

if (
  process.env.CHARIOX_PUBLICATION_EXIT_ON_STDIN_CLOSE === '1' &&
  process.env.CHARIOX_TEST_SURVIVE_KERNEL_EXIT !== '1'
) {
  process.stdin.resume();
  process.stdin.once('end', () => process.exit(0));
  process.stdin.once('close', () => process.exit(0));
}

const delayMs = Number(process.env.CHARIOX_TEST_AUTH_DELAY_MS ?? '0');
if (delayMs > 0) {
  await new Promise((resolve) => setTimeout(resolve, delayMs));
}

const tokenPath = process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE;
if (tokenPath) {
  if ((statSync(tokenPath).mode & 0o077) !== 0) {
    process.stderr.write('the kernel credential file is not private\n');
    process.exit(12);
  }
  const token = readFileSync(tokenPath, 'utf8').trim();
  unlinkSync(tokenPath);
  const kernel = new URL(kernelUrl);
  // Mirror packages/kernel-client/src/ipc.ts requireCanonicalLoopbackKernelEndpoint:
  // credentials read from CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE require a bare loopback origin without `/kernel`.
  if (
    (kernel.protocol !== 'ws:' && kernel.protocol !== 'wss:') ||
    (kernel.hostname !== '127.0.0.1' && kernel.hostname !== '[::1]') ||
    kernel.pathname !== '/' ||
    kernel.search !== '' ||
    kernel.hash !== ''
  ) {
    process.stderr.write(
      `kernel local auth credentials require an exact canonical loopback kernel endpoint (got ${kernelUrl})\n`,
    );
    process.exit(14);
  }
  const wsSocket = createConnection({ host: kernel.hostname, port: Number(kernel.port) });
  await new Promise((resolve, reject) => {
    wsSocket.once('error', reject);
    wsSocket.once('connect', () => {
      wsSocket.write(
        `GET / HTTP/1.1\r\nHost: ${kernel.hostname}:${kernel.port}\r\n` +
          'Upgrade: websocket\r\nConnection: Upgrade\r\n' +
          `Sec-WebSocket-Key: ${randomBytes(16).toString('base64')}\r\n` +
          `Sec-WebSocket-Version: 13\r\nAuthorization: Bearer ${token}\r\n\r\n`,
      );
    });
    wsSocket.once('data', (chunk) => {
      const firstLine = chunk.toString('utf8').split('\r\n')[0] ?? '';
      if (!firstLine.includes(' 101 ')) {
        process.stderr.write('the kernel refused the gateway credential\n');
        process.exit(13);
      }
      wsSocket.end();
      resolve();
    });
  });
  if (process.env.CHARIOX_TEST_AUTH_OK_MARKER) {
    writeFileSync(process.env.CHARIOX_TEST_AUTH_OK_MARKER, 'ok\n');
  }
}

if (port === 0) {
  setInterval(() => {}, 60_000);
} else {
  const server = createServer((req, res) => {
    if (req.url === '/health') {
      const body = Buffer.from(JSON.stringify({ status: 'ok', publication_id: publicationId, pid: process.pid }), 'utf8');
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': body.length, Connection: 'close' });
      res.end(body);
      return;
    }
    if (req.url === '/.well-known/chariox/publication/status') {
      const payload = {
        status: 'running',
        publication_id: publicationId,
        runtime_session_id: sessionId,
        runtime: { reachable: true },
      };
      const spoofPid = Number(process.env.CHARIOX_TEST_SPOOF_HTTP_PID ?? '');
      if (Number.isInteger(spoofPid) && spoofPid > 1) {
        payload.process_id = spoofPid;
      }
      const body = Buffer.from(JSON.stringify(payload), 'utf8');
      res.writeHead(200, { 'Content-Type': 'application/json', 'Content-Length': body.length, Connection: 'close' });
      res.end(body);
      return;
    }
    res.writeHead(404, { Connection: 'close' });
    res.end();
  });
  server.listen(port, host);
}
