/**
 * Bundled Thunderbird ISPDB snapshot for instant zero-latency provider lookup
 * and MX-domain matching (docs/MAIL.md §4.5–4.6).
 */
export const ISPDB_PROVIDERS = {
  google: {
    providerId: 'google',
    displayName: 'Gmail / Google Workspace',
    domains: ['gmail.com', 'googlemail.com'],
    mxSuffixes: ['google.com', 'googlemail.com', 'smtp.google.com'],
    authModes: ['oauth2', 'app_password'],
    recommendedAuth: 'oauth2',
    imap: { host: 'imap.gmail.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.gmail.com', port: 465, tls: true, starttls: false },
  },
  microsoft: {
    providerId: 'microsoft',
    displayName: 'Outlook / Microsoft 365',
    domains: [
      'outlook.com', 'hotmail.com', 'live.com', 'msn.com',
      'outlook.es', 'hotmail.es', 'live.co.uk', 'hotmail.co.uk',
    ],
    mxSuffixes: ['mail.protection.outlook.com', 'olc.protection.outlook.com'],
    authModes: ['oauth2'],
    recommendedAuth: 'oauth2',
    imap: { host: 'outlook.office365.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.office365.com', port: 587, tls: false, starttls: true },
  },
  yahoo: {
    providerId: 'yahoo',
    displayName: 'Yahoo Mail',
    domains: ['yahoo.com', 'ymail.com', 'rocketmail.com', 'yahoo.co.uk', 'yahoo.es'],
    mxSuffixes: ['yahoodns.net'],
    authModes: ['oauth2', 'app_password'],
    recommendedAuth: 'oauth2',
    imap: { host: 'imap.mail.yahoo.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.mail.yahoo.com', port: 465, tls: true, starttls: false },
  },
  aol: {
    providerId: 'aol',
    displayName: 'AOL Mail',
    domains: ['aol.com', 'aim.com'],
    mxSuffixes: ['aol.com'],
    authModes: ['oauth2', 'app_password'],
    recommendedAuth: 'oauth2',
    imap: { host: 'imap.aol.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.aol.com', port: 465, tls: true, starttls: false },
  },
  icloud: {
    providerId: 'icloud',
    displayName: 'iCloud Mail',
    domains: ['icloud.com', 'me.com', 'mac.com'],
    mxSuffixes: ['mail.icloud.com'],
    authModes: ['app_password'],
    recommendedAuth: 'app_password',
    imap: { host: 'imap.mail.me.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.mail.me.com', port: 587, tls: false, starttls: true },
  },
  fastmail: {
    providerId: 'fastmail',
    displayName: 'Fastmail',
    domains: ['fastmail.com', 'fastmail.fm', 'messagingengine.com'],
    mxSuffixes: ['messagingengine.com'],
    authModes: ['app_password'],
    recommendedAuth: 'app_password',
    imap: { host: 'imap.fastmail.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.fastmail.com', port: 465, tls: true, starttls: false },
  },
  gmx: {
    providerId: 'gmx',
    displayName: 'GMX Mail',
    domains: ['gmx.com', 'gmx.net', 'gmx.de', 'gmx.es'],
    mxSuffixes: ['gmx.net'],
    authModes: ['app_password'],
    recommendedAuth: 'app_password',
    imap: { host: 'imap.gmx.net', port: 993, tls: true, starttls: false },
    smtp: { host: 'mail.gmx.net', port: 587, tls: false, starttls: true },
  },
  webde: {
    providerId: 'webde',
    displayName: 'WEB.DE',
    domains: ['web.de'],
    mxSuffixes: ['web.de'],
    authModes: ['app_password'],
    recommendedAuth: 'app_password',
    imap: { host: 'imap.web.de', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.web.de', port: 587, tls: false, starttls: true },
  },
  zoho: {
    providerId: 'zoho',
    displayName: 'Zoho Mail',
    domains: ['zoho.com', 'zohomail.com'],
    mxSuffixes: ['zoho.com', 'zoho.eu', 'zoho.in'],
    authModes: ['app_password'],
    recommendedAuth: 'app_password',
    imap: { host: 'imap.zoho.com', port: 993, tls: true, starttls: false },
    smtp: { host: 'smtp.zoho.com', port: 465, tls: true, starttls: false },
  },
  proton: {
    providerId: 'proton',
    displayName: 'Proton Mail',
    domains: ['proton.me', 'protonmail.com', 'pm.me'],
    mxSuffixes: ['protonmail.ch'],
    unsupportedV1: true,
    unsupportedReason: 'Proton Mail requires Proton Bridge on desktop and is out of v1 scope.',
  },
};

export function lookupIspdbByDomain(domain) {
  const normalized = String(domain || '').trim().toLowerCase();
  for (const entry of Object.values(ISPDB_PROVIDERS)) {
    if (entry.domains.includes(normalized)) {
      return entry;
    }
  }
  return null;
}

export function lookupIspdbByMxHost(mxHost) {
  const normalized = String(mxHost || '').trim().toLowerCase().replace(/\.$/, '');
  for (const entry of Object.values(ISPDB_PROVIDERS)) {
    for (const suffix of entry.mxSuffixes ?? []) {
      if (normalized === suffix || normalized.endsWith(`.${suffix}`)) {
        return entry;
      }
    }
  }
  return null;
}
