import assert from "node:assert/strict";
import test from "node:test";
import {
  listSignedInSites,
  normalizeSignOutSite,
  registrableSite,
  signOutSite,
  siteMatches,
  summarizeSignedInSites,
} from "./kernel-browser-sites.mjs";

test("Row 745: registrableSite groups subdomains, preserves 2-label PSL, IPv4 and localhost", () => {
  assert.equal(registrableSite(".github.com"), "github.com");
  assert.equal(registrableSite("gist.github.com"), "github.com");
  assert.equal(registrableSite("API.Sub.GitHub.COM."), "github.com");
  assert.equal(registrableSite("accounts.bbc.co.uk"), "bbc.co.uk");
  assert.equal(registrableSite("127.0.0.1"), "127.0.0.1");
  assert.equal(registrableSite("localhost"), "localhost");
  assert.equal(registrableSite("https://github.com/login"), null);
  assert.equal(registrableSite(""), null);
});

test("Row 745: summarizeSignedInSites skips expired cookies, groups deterministically, and never leaks cookie names or values", () => {
  const now = 2_000_000_000;
  const sites = summarizeSignedInSites([
    { name: "secret_session_cookie", value: "top-secret-token-123", domain: ".github.com", expires: now + 3600 },
    { name: "api_sid", value: "another-secret-456", domain: "api.github.com", expires: -1 },
    { name: "old_cookie", value: "expired-secret", domain: ".expired.example", expires: now - 10 },
    { name: "google_auth", value: "google-secret-789", domain: "mail.google.com", expires: now + 600 },
    { name: "local_sid", value: "local-secret", domain: "127.0.0.1", expires: -1 },
  ], now);

  assert.deepEqual(sites, [
    { site: "127.0.0.1", cookie_count: 1 },
    { site: "github.com", cookie_count: 2 },
    { site: "google.com", cookie_count: 1 },
  ]);
  const serialized = JSON.stringify(sites);
  assert.equal(serialized.includes("top-secret-token-123"), false);
  assert.equal(serialized.includes("secret_session_cookie"), false);
  assert.equal(serialized.includes("google-secret-789"), false);
});

test("Row 745: normalizeSignOutSite rejects URLs, paths, whitespace, and malformed domains", () => {
  assert.equal(normalizeSignOutSite("GitHub.com"), "github.com");
  assert.equal(normalizeSignOutSite("127.0.0.1"), "127.0.0.1");
  for (const bad of ["", "   ", "https://github.com", "github.com/path", "github.com?a=1", "a..b.com", "bad host"]) {
    assert.throws(() => normalizeSignOutSite(bad), /valid domain or host name/);
  }
});

test("Row 745: listSignedInSites and signOutSite clear matching cookies and origins while leaving other sites intact", async () => {
  let cookies = [
    { name: "gh_sess", value: "secret-gh-1", domain: ".github.com", path: "/", expires: -1 },
    { name: "gh_sub", value: "secret-gh-2", domain: "gist.github.com", path: "/u", expires: -1 },
    { name: "other_sess", value: "secret-other", domain: ".example.org", path: "/", expires: -1 },
  ];
  const clearedOrigins = [];
  const deletedCookies = [];
  const connection = {
    async send(method, params, sessionId) {
      if (method === "Storage.getCookies") return { cookies: [...cookies] };
      if (method === "Network.deleteCookies") {
        assert.equal(sessionId, "keepalive-session");
        deletedCookies.push(params);
        cookies = cookies.filter(c => !(c.name === params.name && c.domain === params.domain && c.path === params.path));
        return {};
      }
      if (method === "Storage.clearDataForOrigin") {
        assert.equal(params.storageTypes, "all");
        clearedOrigins.push(params.origin);
        return {};
      }
      if (method === "Storage.clearDataForStorageKey") {
        assert.equal(params.storageTypes, "all");
        return {};
      }
      throw new Error(`unexpected CDP method ${method}`);
    },
  };

  const before = await listSignedInSites(connection);
  assert.deepEqual(before, {
    state: "ready",
    sites: [
      { site: "example.org", cookie_count: 1 },
      { site: "github.com", cookie_count: 2 },
    ],
  });

  const after = await signOutSite(connection, "github.com", {
    keepaliveSession: "keepalive-session",
    tabUrls: ["https://gist.github.com:8443/me", "https://example.org/home", "about:blank"],
  });
  assert.deepEqual(after, {
    state: "ready",
    site: "github.com",
    cleared_cookies: 2,
    sites: [{ site: "example.org", cookie_count: 1 }],
  });
  assert.equal(deletedCookies.length, 2);
  assert.ok(clearedOrigins.includes("https://github.com"));
  assert.ok(clearedOrigins.includes("https://gist.github.com"));
  assert.ok(clearedOrigins.includes("https://gist.github.com:8443"));
  assert.equal(clearedOrigins.includes("https://example.org"), false);
  assert.equal(siteMatches("sub.github.com", "github.com"), true);
  assert.equal(siteMatches("notgithub.com", "github.com"), false);
});

// Like Chromium: Network.deleteCookies removes a cookie only in the partition its partitionKey names (none: unpartitioned).
function chromiumCookieJar(cookies, { failDelete = false } = {}) {
  const deleted = [];
  return {
    deleted,
    get cookies() { return cookies; },
    async send(method, params) {
      if (method === "Storage.getCookies") return { cookies: [...cookies] };
      if (method === "Network.deleteCookies") {
        deleted.push(params);
        if (failDelete) throw new Error("CDP Network.deleteCookies failed");
        const key = JSON.stringify(params.partitionKey ?? null);
        cookies = cookies.filter(c => !(c.name === params.name && c.domain === params.domain && c.path === params.path
          && JSON.stringify(c.partitionKey ?? null) === key));
        return {};
      }
      if (method === "Storage.clearDataForOrigin" || method === "Storage.clearDataForStorageKey") return {};
      throw new Error(`unexpected CDP method ${method}`);
    },
  };
}

test("Row 745: signOutSite removes a site's partitioned (CHIPS) cookies in every partition", async () => {
  const partitionKey = { topLevelSite: "https://news.example", hasCrossSiteAncestor: true };
  const jar = chromiumCookieJar([
    { name: "sid", value: "secret-1", domain: ".github.com", path: "/", expires: -1 },
    { name: "sid", value: "secret-2", domain: ".github.com", path: "/", expires: -1, partitionKey },
    { name: "keep", value: "secret-3", domain: "news.example", path: "/", expires: -1 },
  ]);
  const after = await signOutSite(jar, "github.com", { keepaliveSession: "keepalive-session" });
  assert.deepEqual(after, { state: "ready", site: "github.com", cleared_cookies: 2, sites: [{ site: "news.example", cookie_count: 1 }] });
  assert.deepEqual(jar.deleted.map(params => params.partitionKey ?? null), [null, partitionKey]);
  assert.deepEqual(jar.cookies.map(c => c.domain), ["news.example"]);
});

test("Row 745: signOutSite fails instead of reporting cookies cleared when they remain", async () => {
  const jar = chromiumCookieJar([
    { name: "sid", value: "secret-1", domain: ".github.com", path: "/", expires: -1 },
    { name: "other", value: "secret-2", domain: ".example.org", path: "/", expires: -1 },
  ], { failDelete: true });
  await assert.rejects(signOutSite(jar, "github.com", { keepaliveSession: "keepalive-session" }),
    /1 of 1 cookies of github\.com could not be removed/);
  // No page session to delete through: nothing is removed, so Sign out does not claim it was.
  const unreachable = chromiumCookieJar([{ name: "sid", value: "secret-1", domain: ".github.com", path: "/", expires: -1 }]);
  await assert.rejects(signOutSite(unreachable, "github.com"), /could not be removed/);
});

test("Row 1449: signOutSite clears nameless cookies, canonicalizes partitionKey order, and rejects malformed IPv6", async () => {
  const jar = chromiumCookieJar([
    { name: "", value: "nameless-secret", domain: ".github.com", path: "/", expires: -1 },
  ]);
  const res = await signOutSite(jar, "github.com", { keepaliveSession: "keepalive-session" });
  assert.equal(res.cleared_cookies, 1);
  assert.equal(jar.cookies.length, 0);

  // Different object key order on partitionKey in remaining vs initial snapshot must still detect an unremoved cookie.
  let gets = 0;
  const reorderedConn = {
    async send(method) {
      if (method === "Storage.getCookies") {
        gets++;
        return {
          cookies: [{
            name: "sid",
            domain: ".github.com",
            path: "/",
            partitionKey: gets === 1
              ? { topLevelSite: "https://a.test", hasCrossSiteAncestor: true }
              : { hasCrossSiteAncestor: true, topLevelSite: "https://a.test" },
          }],
        };
      }
      return {};
    },
  };
  await assert.rejects(signOutSite(reorderedConn, "github.com", { keepaliveSession: "s" }), /1 of 1 cookies/);

  // Malformed IPv6 hosts must be rejected while valid IPv6 hosts remain accepted.
  assert.equal(normalizeSignOutSite("[::1]"), "::1");
  assert.equal(normalizeSignOutSite("2001:db8::1"), "2001:db8::1");
  for (const bad of [":::", "1:2::3::4", "[:::1]"]) {
    assert.throws(() => normalizeSignOutSite(bad), /valid domain or host name/, bad);
  }
});

test("Row 1613: unauthenticated start-page consent and anti-abuse cookies do not list google.com as signed in", async () => {
  const now = 2_000_000_000;
  // Exact cookies observed on an unauthenticated https://www.google.com/ load plus EU consent/analytics cookies.
  const anonymousGoogle = [
    { name: "SEARCH_SAMESITE", value: "v1", domain: ".google.com", path: "/", expires: now + 3600 },
    { name: "AEC", value: "v2", domain: ".google.com", path: "/", expires: now + 3600, httpOnly: true, secure: true },
    { name: "__Secure-ENID", value: "v3", domain: ".google.com", path: "/", expires: now + 3600, httpOnly: true, secure: true },
    { name: "__Secure-STRP", value: "v3b", domain: ".google.com", path: "/", expires: now + 3600, httpOnly: true, secure: true },
    { name: "NID", value: "v4", domain: ".google.com", path: "/", expires: now + 3600, httpOnly: true, secure: true },
    { name: "SOCS", value: "v5", domain: ".google.com", path: "/", expires: now + 3600, secure: true },
    { name: "CONSENT", value: "v6", domain: ".google.com", path: "/", expires: now + 3600, secure: true },
    { name: "_ga", value: "v7", domain: ".news.example", path: "/", expires: now + 3600 },
    { name: "_ga_123456", value: "v8", domain: ".news.example", path: "/", expires: now + 3600 },
    { name: "cf_clearance", value: "v9", domain: ".docs.example", path: "/", expires: now + 3600 },
  ];
  assert.deepEqual(summarizeSignedInSites(anonymousGoogle, now), []);

  // Once the person actually signs into Google, google.com is listed and signOutSite clears all cookies (including anonymous ones).
  const jar = chromiumCookieJar([
    ...anonymousGoogle.slice(0, 5),
    { name: "SID", value: "google-real-sid", domain: ".google.com", path: "/", expires: now + 3600 },
    { name: "__Secure-1PSID", value: "google-real-1psid", domain: ".google.com", path: "/", expires: now + 3600, httpOnly: true, secure: true },
  ]);
  const listed = await listSignedInSites(jar, { nowSeconds: now });
  assert.deepEqual(listed, { state: "ready", sites: [{ site: "google.com", cookie_count: 2 }] });

  const signedOut = await signOutSite(jar, "google.com", { keepaliveSession: "keepalive-session", nowSeconds: now });
  assert.equal(signedOut.cleared_cookies, 7);
  assert.deepEqual(signedOut.sites, []);
  assert.equal(jar.cookies.length, 0);
});
