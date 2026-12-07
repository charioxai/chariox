import { lookupIspdbByDomain, lookupIspdbByMxHost } from './ispdb-snapshot.mjs';

/**
 * Parses Mozilla Thunderbird autoconfig v1.1 XML (`clientConfig`).
 */
export function parseAutoconfigXml(xml) {
  if (!xml || typeof xml !== 'string' || !xml.includes('<clientConfig')) {
    return null;
  }
  const incomingBlock = matchAllBlocks(xml, 'incomingServer').find((b) =>
    /type\s*=\s*["']imap["']/i.test(b.attrs),
  );
  const outgoingBlock = matchAllBlocks(xml, 'outgoingServer').find((b) =>
    /type\s*=\s*["']smtp["']/i.test(b.attrs),
  );
  if (!incomingBlock || !outgoingBlock) return null;

  const imap = parseServerBlock(incomingBlock.body, 993);
  const smtp = parseServerBlock(outgoingBlock.body, 465);
  if (!imap || !smtp) return null;

  const displayName = extractTag(xml, 'displayName') || 'IMAP/SMTP';
  const authTypes = [...xml.matchAll(/<authentication>([^<]+)<\/authentication>/gi)].map((m) =>
    m[1].trim().toLowerCase(),
  );
  const supportsOauth = authTypes.includes('oauth2');
  return {
    providerId: extractAttr(xml, 'emailProvider', 'id') || 'autoconfig',
    displayName,
    authModes: supportsOauth ? ['oauth2', 'app_password'] : ['app_password'],
    recommendedAuth: supportsOauth ? 'oauth2' : 'app_password',
    imap,
    smtp,
  };
}

function matchAllBlocks(xml, tag) {
  const re = new RegExp(`<${tag}([^>]*)>([\\s\\S]*?)<\\/${tag}>`, 'gi');
  const results = [];
  for (const match of xml.matchAll(re)) {
    results.push({ attrs: match[1] || '', body: match[2] || '' });
  }
  return results;
}

function extractTag(xml, tag) {
  const m = xml.match(new RegExp(`<${tag}>([\\s\\S]*?)<\\/${tag}>`, 'i'));
  return m ? m[1].trim() : null;
}

function extractAttr(xml, tag, attr) {
  const m = xml.match(new RegExp(`<${tag}[^>]*\\b${attr}\\s*=\\s*["']([^"']+)["']`, 'i'));
  return m ? m[1].trim() : null;
}

function parseServerBlock(body, defaultPort) {
  const host = extractTag(body, 'hostname');
  const portRaw = extractTag(body, 'port');
  const socketType = (extractTag(body, 'socketType') || 'SSL').toUpperCase();
  if (!host) return null;
  const port = Number(portRaw) || defaultPort;
  const tls = socketType === 'SSL' || socketType === 'TLS';
  const starttls = socketType === 'STARTTLS';
  return { host: host.toLowerCase(), port, tls, starttls };
}

/**
 * Parses an Exchange POX Autodiscover XML response into IMAP/SMTP settings.
 */
export function parseExchangeAutodiscoverXml(xml) {
  if (!xml || typeof xml !== 'string' || !xml.includes('<Autodiscover')) {
    return null;
  }
  const protocols = matchAllBlocks(xml, 'Protocol');
  let imap = null;
  let smtp = null;
  for (const proto of protocols) {
    const type = (extractTag(proto.body, 'Type') || '').toUpperCase();
    const host = extractTag(proto.body, 'Server');
    if (!host) continue;
    const port = Number(extractTag(proto.body, 'Port')) || (type === 'IMAP' ? 993 : 587);
    const enc = (extractTag(proto.body, 'Encryption') || '').toUpperCase();
    const ssl = (extractTag(proto.body, 'SSL') || 'on').toLowerCase() !== 'off';
    const starttls = enc === 'TLS' || (!ssl && port === 587) || (port === 587 && enc !== 'SSL');
    const tls = !starttls && ssl;
    if (type === 'IMAP' && !imap) {
      imap = { host: host.toLowerCase(), port, tls, starttls };
    } else if (type === 'SMTP' && !smtp) {
      smtp = { host: host.toLowerCase(), port, tls, starttls };
    }
  }
  if (!imap || !smtp) return null;
  return {
    providerId: 'exchange',
    displayName: 'Exchange / Autodiscover',
    authModes: ['oauth2', 'app_password'],
    recommendedAuth: 'oauth2',
    imap,
    smtp,
  };
}

/**
 * 6-step Thunderbird autoconfig pipeline (docs/MAIL.md §4.5):
 * 1. Bundled ISPDB
 * 2. Provider HTTPS autoconfig / .well-known
 * 3. MX-domain ISPDB + autoconfig
 * 4. Microsoft Autodiscover (hinted by MX/domain)
 * 5. DNS SRV (RFC 6186)
 * 6. Manual fallback
 */
export async function discoverMailConfig(email, { fetchFn, dns }) {
  const trimmed = String(email || '').trim().toLowerCase();
  const at = trimmed.lastIndexOf('@');
  if (at <= 0 || at === trimmed.length - 1) {
    return { found: false, source: 'invalid', error: 'Invalid email address' };
  }
  const domain = trimmed.slice(at + 1);

  // Step 1: Bundled Thunderbird ISPDB
  const ispdb = lookupIspdbByDomain(domain);
  if (ispdb) {
    if (ispdb.unsupportedV1) {
      return {
        found: false,
        source: 'ispdb',
        providerId: ispdb.providerId,
        displayName: ispdb.displayName,
        unsupportedV1: true,
        error: ispdb.unsupportedReason,
      };
    }
    return { found: true, source: 'ispdb', email: trimmed, ...ispdb };
  }

  // Step 2: Provider HTTPS Autoconfig & .well-known
  if (fetchFn) {
    const urls = [
      `https://autoconfig.${domain}/mail/config-v1.1.xml?emailaddress=${encodeURIComponent(trimmed)}`,
      `https://${domain}/.well-known/autoconfig/mail/config-v1.1.xml`,
    ];
    for (const url of urls) {
      try {
        const res = await fetchFn(url, { method: 'GET' });
        if (res && res.ok) {
          const text = await res.text();
          const parsed = parseAutoconfigXml(text);
          if (parsed) {
            return { found: true, source: 'https_autoconfig', email: trimmed, ...parsed };
          }
        }
      } catch {
        // Continue to next discovery step
      }
    }
  }

  // Step 3: MX-domain ISPDB lookup
  let mxRecords = [];
  if (dns?.resolveMx) {
    try {
      const mxRes = await dns.resolveMx(domain);
      mxRecords = mxRes?.records ?? [];
    } catch {
      mxRecords = [];
    }
  }
  for (const mx of mxRecords) {
    const match = lookupIspdbByMxHost(mx.host);
    if (match && !match.unsupportedV1) {
      return {
        found: true,
        source: 'mx_ispdb',
        email: trimmed,
        mxHost: mx.host,
        ...match,
      };
    }
  }

  // Step 4: Microsoft Exchange Autodiscover (MX hint + POX XML POST over brokered TLS 443)
  if (
    mxRecords.some(
      (r) =>
        r.host.includes('outlook') ||
        r.host.includes('office365') ||
        r.host.includes('exchange'),
    )
  ) {
    return {
      found: true,
      source: 'autodiscover',
      email: trimmed,
      providerId: 'microsoft',
      displayName: 'Microsoft 365 / Exchange',
      authModes: ['oauth2'],
      recommendedAuth: 'oauth2',
      imap: { host: 'outlook.office365.com', port: 993, tls: true, starttls: false },
      smtp: { host: 'smtp.office365.com', port: 587, tls: false, starttls: true },
    };
  }
  if (fetchFn) {
    const poxXml =
      `<?xml version="1.0" encoding="utf-8"?>` +
      `<Autodiscover xmlns="http://schemas.microsoft.com/exchange/autodiscover/outlook/requestschema/2006">` +
      `<Request><EMailAddress>${trimmed.replace(/[<>&]/g, '')}</EMailAddress>` +
      `<AcceptableResponseSchema>http://schemas.microsoft.com/exchange/autodiscover/outlook/responseschema/2006a</AcceptableResponseSchema>` +
      `</Request></Autodiscover>`;
    const autodiscoverUrls = [
      `https://autodiscover.${domain}/autodiscover/autodiscover.xml`,
      `https://${domain}/autodiscover/autodiscover.xml`,
    ];
    for (const url of autodiscoverUrls) {
      try {
        const res = await fetchFn(url, {
          method: 'POST',
          headers: { 'Content-Type': 'text/xml; charset=utf-8' },
          body: poxXml,
        });
        if (res && res.ok) {
          const parsed = parseExchangeAutodiscoverXml(await res.text());
          if (parsed) {
            return { found: true, source: 'autodiscover', email: trimmed, ...parsed };
          }
        }
      } catch {
        // Continue to DNS SRV fallback
      }
    }
  }

  // Step 5: DNS SRV (RFC 6186)
  if (dns?.resolveSrv) {
    const pickSrv = async (prefixes) => {
      for (const { prefix, tls, starttls } of prefixes) {
        try {
          const res = await dns.resolveSrv(`${prefix}${domain}`);
          const rec = (res?.records ?? []).find((r) => r.host && r.host !== '.' && r.port > 0);
          if (rec) {
            return { host: rec.host, port: rec.port, tls, starttls };
          }
        } catch {
          // Try next SRV prefix
        }
      }
      return null;
    };
    const [imapSrv, smtpSrv] = await Promise.all([
      pickSrv([
        { prefix: '_imaps._tcp.', tls: true, starttls: false },
        { prefix: '_imap._tcp.', tls: false, starttls: true },
      ]),
      pickSrv([
        { prefix: '_submissions._tcp.', tls: true, starttls: false },
        { prefix: '_submission._tcp.', tls: false, starttls: true },
      ]),
    ]);
    if (imapSrv && smtpSrv) {
      return {
        found: true,
        source: 'dns_srv',
        email: trimmed,
        providerId: 'generic',
        displayName: domain,
        authModes: ['app_password'],
        recommendedAuth: 'app_password',
        imap: imapSrv,
        smtp: smtpSrv,
      };
    }
  }

  // Step 6: Manual fallback
  return {
    found: false,
    source: 'manual',
    email: trimmed,
    suggestedImap: { host: `imap.${domain}`, port: 993, tls: true, starttls: false },
    suggestedSmtp: { host: `smtp.${domain}`, port: 465, tls: true, starttls: false },
    authModes: ['app_password'],
  };
}
