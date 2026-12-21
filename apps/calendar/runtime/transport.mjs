import { request } from 'node:http';
import { once } from 'node:events';

// Use HTTP framing on the existing TLS broker stream. No redirects, ambient
// proxy, DNS resolution or credentials outside the account's endpoint grant.
export function calendarRequest(tcp) {
  return async (account, raw, { method = 'GET', headers = {}, body = '' } = {}) => {
    let socket, submitted = false;
    try {
      const url = new URL(raw);
      if (url.origin !== 'https://' + account.host || url.username || url.password) {
        throw Error('Calendar address is outside the approved account.');
      }
      socket = tcp.createConnection({ host: url.hostname, port: 443, tls: true, timeoutMs: 10000 });
      await once(socket, 'secureConnect');
      const { username, placeholder } = await tcp.bindAccount({
        streamId: socket.streamId,
        accountLabel: account.account,
        expectedBindingId: account.bindingId,
        calendar: true,
      });
      if (account.authKind === 'secret' && !username)
        throw Error('Add the CalDAV username to the account in Vault.');
      const auth =
        account.authKind === 'oauth2'
          ? 'Bearer ' + placeholder
          : 'Basic ' + Buffer.from(username + ':' + placeholder).toString('base64');
      const req = request({
        host: url.hostname,
        port: 443,
        path: url.pathname + url.search,
        method,
        createConnection: () => socket,
        signal: AbortSignal.timeout(25000),
        headers: {
          ...headers,
          Authorization: auth,
          Connection: 'close',
          'Content-Length': Buffer.byteLength(body),
        },
      });
      const response = once(req, 'response');
      submitted = true;
      req.end(body);
      const [res] = await response;
      const chunks = [];
      let size = 0;
      for await (const chunk of res) {
        size += chunk.length;
        if (size > 16 * 1024 * 1024) throw Error('Calendar response is too large.');
        chunks.push(chunk);
      }
      const status = res.statusCode;
      if (status < 200 || status >= 300) {
        throw Object.assign(
          Error(
            [409, 412].includes(status)
              ? 'Event changed. Sync and retry.'
              : 'Calendar request failed (' + status + '). Check your account in Mail.',
          ),
          { status, location: res.headers.location },
        );
      }
      return { text: Buffer.concat(chunks).toString('utf8'), headers: res.headers, username };
    } catch (error) {
      if (!submitted && method !== 'GET') error.notSent = true;
      throw error;
    } finally {
      socket?.destroy();
    }
  };
}
