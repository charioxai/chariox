// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Stands in for the ready-built `agent-trigger-main.mjs` bundle: performs the
// exact credential read (`CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE`, unlink, then
// authenticated WebSocket upgrade to `CHARIOX_KERNEL_URL`) before answering
// `/<trigger_id>/health` on its loopback port.
import { randomBytes } from 'node:crypto';
import { readFileSync, statSync, unlinkSync } from 'node:fs';
import { createServer } from 'node:http';
import { createConnection } from 'node:net';

if (process.env.HOST !== '127.0.0.1') {
  process.stderr.write(`expected HOST=127.0.0.1, got ${process.env.HOST}\n`);
  process.exit(10);
}
const port = Number(process.env.PORT);
const trigger = process.env.CHARIOX_AGENT_TRIGGER_ID;
const session = process.env.CHARIOX_AGENT_TRIGGER_SESSION_ID;
const kernelUrl = process.env.CHARIOX_KERNEL_URL;
if (!Number.isInteger(port) || port < 1 || port > 65535 || !trigger || !session || !kernelUrl) {
  process.stderr.write('missing required agent-trigger environment variables\n');
  process.exit(2);
}

const kernel = new URL(kernelUrl);
// The real client binds a credential to an exact, path-free loopback endpoint
// (canonicalLoopbackKernelEndpoint in packages/kernel-client/src/ipc.ts).
if (
  kernel.protocol !== 'ws:' ||
  !['127.0.0.1', '[::1]'].includes(kernel.hostname) ||
  !['', '/'].includes(kernel.pathname) ||
  kernel.username ||
  kernel.password ||
  kernel.search ||
  kernel.hash
) {
  process.stderr.write('the kernel credential needs a canonical loopback endpoint\n');
  process.exit(14);
}

const tokenPath = process.env.CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE;
if (!tokenPath) {
  process.stderr.write('no kernel credential reached the gateway\n');
  process.exit(11);
}
if ((statSync(tokenPath).mode & 0o077) !== 0) {
  process.stderr.write('the kernel credential file is not private\n');
  process.exit(12);
}
const token = readFileSync(tokenPath, 'utf8').trim();
unlinkSync(tokenPath);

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
    resolve();
  });
});

const server = createServer((req, res) => {
  const segment = (req.url ?? '/').split('/')[1] ?? '';
  const body = Buffer.from(segment, 'utf8');
  res.writeHead(200, { 'Content-Length': body.length, Connection: 'close' });
  res.end(body);
});
server.listen(port, '127.0.0.1');

process.stdin.resume();
process.stdin.once('end', () => process.exit(0));
process.stdin.once('close', () => process.exit(0));
