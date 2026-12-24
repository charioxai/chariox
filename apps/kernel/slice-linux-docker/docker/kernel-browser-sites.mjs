// Row 745: list signed-in sites in the kernel browser and sign out per site.
// Never inspect, log, or return cookie values or names; only normalized sites and counts leave this boundary.

const MAX_SITES = 200;

const TWO_LABEL_SUFFIXES = new Set([
  "ac.uk", "co.uk", "gov.uk", "me.uk", "net.uk", "org.uk",
  "com.au", "edu.au", "gov.au", "net.au", "org.au",
  "co.jp", "ed.jp", "go.jp", "ne.jp", "or.jp",
  "com.br", "gov.br", "net.br", "org.br",
  "co.nz", "net.nz", "org.nz",
  "co.in", "net.in", "org.in",
  "co.kr", "ne.kr", "or.kr",
  "com.cn", "net.cn", "org.cn",
  "com.mx", "org.mx",
  "com.tw", "org.tw",
  "com.hk", "org.hk",
  "com.sg", "org.sg",
  "co.za", "org.za",
  "co.il", "org.il",
]);

function isIpv4(host) {
  const parts = host.split(".");
  if (parts.length !== 4) return false;
  return parts.every(part => /^\d{1,3}$/.test(part) && Number(part) <= 255);
}

function isIpv6(host) {
  const bare = host.startsWith("[") && host.endsWith("]") ? host.slice(1, -1) : host;
  if (!bare.includes(":") || !/^[0-9a-f:.]+$/i.test(bare)) return false;
  try {
    return new URL(`http://[${bare}]/`).hostname.startsWith("[");
  } catch {
    return false;
  }
}

export function normalizeSiteHost(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim().replace(/^\.+|\.+$/g, "").toLowerCase();
  if (!trimmed || trimmed.length > 253) return null;
  if (isIpv6(trimmed)) {
    return trimmed.startsWith("[") && trimmed.endsWith("]") ? trimmed.slice(1, -1) : trimmed;
  }
  if (/[/?#@:\s\\]/.test(trimmed) || trimmed.includes("..")) return null;
  const labels = trimmed.split(".");
  if (labels.some(label => !label || label.length > 63 || !/^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label))) {
    return null;
  }
  return trimmed;
}

export function registrableSite(domain) {
  const host = normalizeSiteHost(domain);
  if (!host) return null;
  if (host === "localhost" || isIpv4(host) || isIpv6(host)) return host;
  const labels = host.split(".");
  if (labels.length <= 2) return host;
  const lastTwo = `${labels[labels.length - 2]}.${labels[labels.length - 1]}`;
  if (TWO_LABEL_SUFFIXES.has(lastTwo) && labels.length >= 3) {
    return `${labels[labels.length - 3]}.${lastTwo}`;
  }
  return lastTwo;
}

export function normalizeSignOutSite(raw) {
  const host = normalizeSiteHost(raw);
  if (!host) throw new Error("Row 745: site must be a valid domain or host name");
  return host;
}

export function siteMatches(domain, targetSite) {
  const host = normalizeSiteHost(domain);
  const target = normalizeSiteHost(targetSite);
  if (!host || !target) return false;
  return host === target || host.endsWith(`.${target}`) || registrableSite(host) === target;
}

// Row 1613: anonymous consent, anti-abuse, preference, and analytics cookies set on
// unauthenticated page loads (such as Google's start page) do not mean the person signed in.
// Checked in-process only; cookie names and values never leave this boundary.
const ANONYMOUS_COOKIE_NAMES = new Set([
  "aec",
  "nid",
  "socs",
  "consent",
  "search_samesite",
  "__secure-enid",
  "__secure-bucket",
  "__secure-strp",
  "1p_jar",
  "dv",
  "ogpc",
  "otz",
  "uule",
  "pref",
  "gps",
  "ysc",
  "visitor_info1_live",
  "visitor_privacy_metadata",
  "cf_clearance",
  "__cf_bm",
  "_cfuvid",
  "_ga",
  "_gid",
  "_gat",
  "_fbp",
  "optanonconsent",
  "optanonalertboxclosed",
  "cookieconsent",
  "euconsent-v2",
  "cookieyes-consent",
]);

function isAnonymousCookie(cookie) {
  const name = typeof cookie?.name === "string" ? cookie.name.trim().toLowerCase() : "";
  if (!name) return false;
  if (ANONYMOUS_COOKIE_NAMES.has(name)) return true;
  if (name.startsWith("_ga_") || name.startsWith("_gat_")) return true;
  return false;
}

export function summarizeSignedInSites(cookies, nowSeconds = Date.now() / 1000) {
  const counts = new Map();
  if (Array.isArray(cookies)) {
    for (const cookie of cookies) {
      if (!cookie || typeof cookie !== "object") continue;
      if (typeof cookie.expires === "number" && cookie.expires > 0 && cookie.expires < nowSeconds) continue;
      if (isAnonymousCookie(cookie)) continue;
      const site = registrableSite(cookie.domain);
      if (!site) continue;
      counts.set(site, (counts.get(site) ?? 0) + 1);
    }
  }
  return [...counts.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .slice(0, MAX_SITES)
    .map(([site, cookie_count]) => ({ site, cookie_count }));
}

function cookiePath(cookie) {
  return typeof cookie.path === "string" && cookie.path ? cookie.path : "/";
}

function canonicalPartitionKey(partitionKey) {
  if (partitionKey == null) return null;
  if (typeof partitionKey === "object" && !Array.isArray(partitionKey)) {
    return Object.fromEntries(
      Object.keys(partitionKey).sort().map(key => [key, canonicalPartitionKey(partitionKey[key])]),
    );
  }
  return partitionKey;
}

// A cookie is one (name, domain, path, partition); the same name in another partition is a different cookie.
function cookieIdentity(cookie) {
  return JSON.stringify([cookie.name, cookie.domain, cookiePath(cookie), canonicalPartitionKey(cookie.partitionKey)]);
}

function originForHost(scheme, host) {
  return isIpv6(host) ? `${scheme}://[${host}]` : `${scheme}://${host}`;
}

export async function listSignedInSites(connection, { nowSeconds } = {}) {
  const { cookies = [] } = await connection.send("Storage.getCookies");
  return {
    state: "ready",
    sites: summarizeSignedInSites(cookies, nowSeconds),
  };
}

export async function signOutSite(connection, rawSite, { keepaliveSession = null, tabUrls = [], nowSeconds } = {}) {
  const site = normalizeSignOutSite(rawSite);
  const { cookies = [] } = await connection.send("Storage.getCookies");
  const matching = Array.isArray(cookies)
    ? cookies.filter(cookie => cookie && typeof cookie === "object" && siteMatches(cookie.domain, site))
    : [];

  const hosts = new Set([site]);
  for (const cookie of matching) {
    const host = normalizeSiteHost(cookie.domain);
    if (host) hosts.add(host);
  }

  const origins = new Set();
  for (const host of hosts) {
    origins.add(originForHost("https", host));
    origins.add(originForHost("http", host));
  }
  for (const rawUrl of tabUrls) {
    if (typeof rawUrl !== "string") continue;
    try {
      const parsed = new URL(rawUrl);
      if ((parsed.protocol === "http:" || parsed.protocol === "https:") && siteMatches(parsed.hostname, site)) {
        origins.add(parsed.origin);
      }
    } catch {
      // Ignore non-URL tab entries such as about:blank.
    }
  }

  // A CHIPS cookie lives in its top-level site's partition; without its partitionKey Chromium deletes only the unpartitioned one.
  if (keepaliveSession) {
    for (const cookie of matching) {
      if (typeof cookie.name !== "string") continue;
      await connection.send("Network.deleteCookies", {
        name: cookie.name,
        domain: cookie.domain,
        path: cookiePath(cookie),
        ...(cookie.partitionKey ? { partitionKey: cookie.partitionKey } : {}),
      }, keepaliveSession).catch(() => {});
    }
  }

  for (const origin of origins) {
    await connection.send("Storage.clearDataForOrigin", {
      origin,
      storageTypes: "all",
    }, keepaliveSession ?? undefined).catch(() => {});
    await connection.send("Storage.clearDataForStorageKey", {
      storageKey: `${origin}/`,
      storageTypes: "all",
    }, keepaliveSession ?? undefined).catch(() => {});
  }

  const { cookies: remaining = [] } = await connection.send("Storage.getCookies");
  const deleted = new Set(matching.map(cookieIdentity));
  const left = Array.isArray(remaining)
    ? remaining.filter(cookie => cookie && typeof cookie === "object" && deleted.has(cookieIdentity(cookie))).length
    : 0;
  if (left > 0) throw new Error(`Row 745: ${left} of ${matching.length} cookies of ${site} could not be removed; sign out again`);
  return {
    state: "ready",
    site,
    cleared_cookies: matching.length - left,
    sites: summarizeSignedInSites(remaining, nowSeconds),
  };
}
