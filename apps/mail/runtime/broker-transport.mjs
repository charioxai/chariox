import { ImapFlow } from 'imapflow';
import nodemailer from 'nodemailer';

/**
 * Builds an unmodified `ImapFlow` client wired through the kernel's generic
 * `node:net`/`node:tls`-compatible `BrokerSocket` (`chariox:app/tcp@1.2.0`),
 * binding the Vault account automatically once TLS is active so plaintext
 * credentials never enter Node memory.
 */
export function createBrokerImapClient(tcp, account, { expectedBindingId = null, disableAutoIdle = false } = {}) {
  const imap = account.imap;
  const user = imap.username || account.email;
  const secure = imap.tls !== false && !imap.starttls;
  const auth = account.authKind === 'oauth2'
    ? { user, accessToken: '' }
    : { user, pass: '' };

  const bindVaultOnTls = async (sock) => {
    const res = await sock.bindAccount(
      account.vaultAccountLabel,
      user,
      expectedBindingId || account.vaultBindingId || null,
    );
    if (account.authKind === 'oauth2') {
      auth.accessToken = res.placeholder;
    } else {
      auth.pass = res.placeholder;
    }
  };

  const transport = {
    connect(opts, onConnect) {
      return tcp.createConnection(
        {
          host: opts.host || imap.host,
          port: opts.port || imap.port,
          tls: Boolean(opts.secure),
          servername: opts.servername || imap.host,
          onTlsEstablished: bindVaultOnTls,
        },
        onConnect,
      );
    },
    upgrade(plainSocket, opts, onSecure) {
      return tcp.connectTls(
        {
          socket: plainSocket,
          servername: opts.servername || imap.host,
          host: opts.host || imap.host,
        },
        onSecure,
      );
    },
  };

  const client = new ImapFlow({
    host: imap.host,
    port: imap.port,
    secure,
    doSTARTTLS: Boolean(imap.starttls),
    auth,
    tls: {
      servername: imap.host,
      onTlsEstablished: bindVaultOnTls,
    },
    transport,
    disableAutoIdle: Boolean(disableAutoIdle),
    disableCompression: true,
    logger: false,
    emitLogs: false,
  });
  // A socket failure after connect (a failed tcp.read, a reset) arrives as an 'error' event. With no
  // listener it throws out of the worker and ends every Mail call in flight; the command in flight
  // fails through its own rejection, so the event itself carries nothing more to act on.
  client.on('error', () => {});
  return client;
}

/**
 * Builds an unmodified `nodemailer` SMTP transport wired through `BrokerSocket`
 * (`getSocket`) and kernel `tcp.bind_account` placeholder substitution.
 */
export function createBrokerSmtpTransport(
  tcp,
  account,
  { expectedBindingId = null, onPhaseChange = null, onMailFromOutcome = null, onRcptOutcome = null } = {},
) {
  const smtp = account.smtp;
  const user = smtp.username || account.email;
  const secure = smtp.tls !== false && !smtp.starttls;
  const authState = account.authKind === 'oauth2'
    ? { type: 'OAuth2', user, accessToken: '' }
    : { user, pass: '' };

  const bindVaultOnTls = async (sock) => {
    const res = await sock.bindAccount(
      account.vaultAccountLabel,
      user,
      expectedBindingId || account.vaultBindingId || null,
    );
    if (account.authKind === 'oauth2') {
      authState.accessToken = res.placeholder;
    } else {
      authState.pass = res.placeholder;
    }
  };

  const transporter = nodemailer.createTransport({
    host: smtp.host,
    port: smtp.port,
    secure,
    requireTLS: Boolean(smtp.starttls),
    logger: false,
    debug: false,
    getSocket(options, callback) {
      let settled = false;
      const done = (err, val) => {
        if (settled) return;
        settled = true;
        callback(err, val);
      };
      const sock = tcp.createConnection({
        host: options.host || smtp.host,
        port: options.port || smtp.port,
        tls: secure,
        servername: smtp.host,
        onTlsEstablished: bindVaultOnTls,
      });

      if (
        typeof onPhaseChange === 'function' ||
        typeof onMailFromOutcome === 'function' ||
        typeof onRcptOutcome === 'function'
      ) {
        const origWrite = sock.write.bind(sock);
        let inDataBody = false;
        let terminatorSent = false;
        let dataTail = '';
        // Queue of ordered pre-DATA envelope commands (`mail_from` / `rcpt`) so
        // RFC 2920 PIPELINING replies map 1-to-1 to their exact command!
        const pendingEnvelopeCmds = [];
        let rxBuf = '';

        sock.write = (chunk, ...rest) => {
          let chunkHasTerminator = false;
          if (chunk != null && !terminatorSent) {
            const text = Buffer.isBuffer(chunk) ? chunk.toString('latin1') : String(chunk);
            if (!inDataBody) {
              for (const line of text.split(/\r?\n/)) {
                const trimmed = line.trim();
                if (/^MAIL\s+FROM:/i.test(trimmed)) {
                  pendingEnvelopeCmds.push({ kind: 'mail_from' });
                } else {
                  const rcptMatch = trimmed.match(/^RCPT\s+TO:\s*<([^>]+)>/i);
                  if (rcptMatch) {
                    pendingEnvelopeCmds.push({ kind: 'rcpt', addr: rcptMatch[1].trim().toLowerCase() });
                  } else if (/^DATA$/i.test(trimmed)) {
                    inDataBody = true;
                    onPhaseChange?.('in_data_body');
                  } else if (/^BDAT\s+\d+\s+LAST$/i.test(trimmed)) {
                    inDataBody = true;
                    chunkHasTerminator = true;
                  }
                }
              }
            } else {
              const combined = dataTail + text;
              if (combined.includes('\r\n.\r\n') || combined.startsWith('.\r\n')) {
                chunkHasTerminator = true;
              }
              dataTail = combined.slice(-8);
            }
          }
          if (!chunkHasTerminator) {
            return origWrite(chunk, ...rest);
          }
          // Only advance to `terminator_sent` once the kernel `tcp.write` carrying
          // `\r\n.\r\n` (or `BDAT ... LAST`) actually completes without error, so a
          // mid-body socket drop never misclassifies known non-delivery as `uncertain`.
          const markTerminatorSent = (writeErr) => {
            if (!writeErr && !terminatorSent) {
              terminatorSent = true;
              onPhaseChange?.('terminator_sent');
            }
          };
          const args = [...rest];
          const lastIdx = args.length - 1;
          if (lastIdx >= 0 && typeof args[lastIdx] === 'function') {
            const userCb = args[lastIdx];
            args[lastIdx] = (writeErr) => {
              markTerminatorSent(writeErr);
              userCb(writeErr);
            };
            return origWrite(chunk, ...args);
          }
          args.push(markTerminatorSent);
          return origWrite(chunk, ...args);
        };

        if (typeof onMailFromOutcome === 'function' || typeof onRcptOutcome === 'function') {
          sock.on('data', (chunk) => {
            if (pendingEnvelopeCmds.length === 0) return;
            rxBuf += Buffer.isBuffer(chunk) ? chunk.toString('latin1') : String(chunk);
            const lines = rxBuf.split('\r\n');
            rxBuf = lines.pop() ?? '';
            for (const line of lines) {
              const m = line.match(/^(\d{3})\s(.*)$/);
              if (m && pendingEnvelopeCmds.length > 0) {
                const cmd = pendingEnvelopeCmds.shift();
                const code = Number(m[1]);
                if (cmd.kind === 'mail_from') {
                  onMailFromOutcome?.({ code, error: m[2] });
                } else if (cmd.kind === 'rcpt') {
                  const status = code >= 200 && code < 300
                    ? 'passed'
                    : code >= 400 && code < 500
                      ? 'rejected_retryable'
                      : 'rejected_permanent';
                  onRcptOutcome?.(cmd.addr, { code, status, error: m[2] });
                }
              }
            }
          });
        }
      }

      sock.once('error', (err) => done(err));
      sock.once(secure ? 'secureConnect' : 'connect', () => {
        done(null, { connection: sock, secured: secure });
      });
    },
  });

  return { transporter, authState };
}

/**
 * Minimal HTTPS/1.1 fetch over the kernel's `BrokerSocket` (`chariox:app/tcp@1.2.0`)
 * for dynamic-domain Thunderbird HTTPS autoconfig (`autoconfig.<domain>`) and
 * RFC 8058 one-click `List-Unsubscribe`, staying strictly inside kernel SSRF/TLS policy.
 */
export async function brokerHttpsFetch(tcp, rawUrl, { method = 'GET', headers = {}, body = null, timeoutMs = 8000 } = {}) {
  const url = new URL(rawUrl);
  if (url.protocol !== 'https:') {
    throw Object.assign(new Error('Only https:// URLs are permitted'), { code: 'HTTPS_REQUIRED' });
  }
  const port = url.port ? Number(url.port) : 443;
  const pathAndQuery = `${url.pathname || '/'}${url.search || ''}`;
  const bodyBuf = body == null ? null : Buffer.isBuffer(body) ? body : Buffer.from(String(body), 'utf8');

  return await new Promise((resolve, reject) => {
    const sock = tcp.createConnection({
      host: url.hostname,
      port,
      tls: true,
      servername: url.hostname,
      timeoutMs,
    });
    const chunks = [];
    let settled = false;
    const finish = (err, val) => {
      if (settled) return;
      settled = true;
      try {
        sock.destroy();
      } catch {
        // ignore
      }
      if (err) reject(err);
      else resolve(val);
    };
    const timer = setTimeout(() => finish(new Error('HTTPS request timed out')), timeoutMs);
    timer.unref?.();

    sock.once('error', (err) => {
      clearTimeout(timer);
      finish(err);
    });
    sock.once('secureConnect', () => {
      const hdrs = {
        Host: url.port ? `${url.hostname}:${port}` : url.hostname,
        'User-Agent': 'CharioxMail/0.1',
        Connection: 'close',
        ...headers,
      };
      if (bodyBuf) hdrs['Content-Length'] = String(bodyBuf.length);
      const headLines = [`${method} ${pathAndQuery} HTTP/1.1`];
      for (const [k, v] of Object.entries(hdrs)) {
        headLines.push(`${k}: ${v}`);
      }
      sock.write(`${headLines.join('\r\n')}\r\n\r\n`);
      if (bodyBuf) sock.write(bodyBuf);
    });
    sock.on('data', (chunk) => {
      chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
    });
    sock.once('end', () => {
      clearTimeout(timer);
      const raw = Buffer.concat(chunks);
      const split = raw.indexOf('\r\n\r\n');
      if (split < 0) {
        finish(new Error('Malformed HTTP response'));
        return;
      }
      const headText = raw.subarray(0, split).toString('latin1');
      const statusMatch = headText.match(/^HTTP\/\d\.\d\s+(\d{3})/);
      const status = statusMatch ? Number(statusMatch[1]) : 0;
      const isChunked = /^transfer-encoding:\s*.*chunked/im.test(headText);
      const rawBodyBuf = raw.subarray(split + 4);
      const bodyRaw = (isChunked ? decodeChunkedBody(rawBodyBuf) : rawBodyBuf).toString('utf8');
      finish(null, {
        ok: status >= 200 && status < 300,
        status,
        text: async () => bodyRaw,
      });
    });
  });
}

export function decodeChunkedBody(buf) {
  const parts = [];
  let offset = 0;
  while (offset < buf.length) {
    const crlf = buf.indexOf('\r\n', offset);
    if (crlf < 0) break;
    const sizeHex = buf.subarray(offset, crlf).toString('ascii').split(';')[0].trim();
    const size = Number.parseInt(sizeHex, 16);
    if (!Number.isFinite(size) || size <= 0) break;
    const start = crlf + 2;
    const end = Math.min(buf.length, start + size);
    parts.push(buf.subarray(start, end));
    offset = end + 2;
  }
  return Buffer.concat(parts);
}
