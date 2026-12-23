import test from "node:test";
import assert from "node:assert/strict";
import { VisitedLinks } from "./kernel-browser-visited-links.mjs";

const requested = (url, disposition = "currentTab", frameId = "T") => ({ method: "Page.frameRequestedNavigation", params: { frameId, url, disposition } });
const committed = (url, urlFragment, frameId = "T") => ({ method: "Page.frameNavigated", params: { frame: { id: frameId, url, ...(urlFragment ? { urlFragment } : {}) } } });

test("MP-08/MP-10 protocol 629: a visit counts on the origin that followed the link, a typed URL on its own", () => {
  const visited = new VisitedLinks(), seen = [];
  visited.listeners.add((origin, url) => seen.push(`${origin} ${url}`));
  visited.observe("T", requested("https://b.test/b"), "https://a.test/");
  visited.observe("T", committed("https://b.test/b/", "#top"), "https://a.test/");
  assert.deepEqual(visited.from("https://a.test"), ["https://b.test/b", "https://b.test/b/#top"], "a redirected visit marks the asked and the committed URL");
  assert.deepEqual(visited.from("https://b.test"), [], "B's own pages did not start the visit");
  visited.observe("T", committed("https://c.test/"), "https://b.test/b/");
  assert.deepEqual(visited.from("https://c.test"), ["https://c.test/"], "a navigation no page started counts on its own origin");
  visited.observe("T", { method: "Page.navigatedWithinDocument", params: { frameId: "T", url: "https://c.test/#x" } });
  visited.observe("T", requested("https://d.test/", "newTab"), "https://c.test/");
  assert.deepEqual(visited.from("https://c.test"), ["https://c.test/", "https://c.test/#x", "https://d.test/"]);
  visited.observe("T", { method: "Page.navigatedWithinDocument", params: { frameId: "child", url: "https://c.test/#y" } });
  visited.observe("T", { method: "Page.frameNavigated", params: { frame: { id: "child", parentId: "T", url: "https://e.test/" } } });
  assert.deepEqual(visited.from("https://e.test"), [], "child frames do not count");
  visited.observe("T", committed("https://c.test/"), "https://c.test/");
  assert.equal(seen.length, 5, "only a new visit is announced");
});

test("MP-08/MP-10 protocol 629: the visited set keeps the most recent visits", () => {
  const visited = new VisitedLinks(2);
  for (const url of ["https://a.test/1", "https://a.test/2", "https://a.test/1", "https://a.test/3"]) visited.record("https://a.test", url);
  assert.deepEqual(visited.from("https://a.test"), ["https://a.test/1", "https://a.test/3"]);
  visited.record("null", "https://a.test/4"); visited.record("https://a.test", "data:text/html,x");
  assert.deepEqual(visited.from("https://a.test"), ["https://a.test/1", "https://a.test/3"], "opaque origins and non-web URLs are not kept");
});

test("MP-08/MP-10 Row 1449: cancelled/204 navigation, within-document nav, and target detach clear stale requested link", () => {
  const visited = new VisitedLinks();
  // 1. Link click gets 204 / download -> frameStoppedLoading fires without frameNavigated.
  visited.observe("T", requested("https://a.test/download"), "https://a.test/");
  visited.observe("T", { method: "Page.frameStoppedLoading", params: { frameId: "T" } }, "https://a.test/");
  // Later typed navigation to another origin must record under b.test (not a.test) and must NOT mark a.test/download visited.
  visited.observe("T", committed("https://b.test/typed"), "https://a.test/");
  assert.deepEqual(visited.from("https://a.test"), [], "cancelled/204 link must not be recorded as visited");
  assert.deepEqual(visited.from("https://b.test"), ["https://b.test/typed"], "subsequent typed navigation must count on its own origin");

  // 2. Pending request followed by same-document navigation clears requested.
  visited.observe("T", requested("https://b.test/aborted"), "https://b.test/typed");
  visited.observe("T", { method: "Page.navigatedWithinDocument", params: { frameId: "T", url: "https://b.test/typed#sec" } }, "https://b.test/typed");
  visited.observe("T", committed("https://c.test/"), "https://b.test/typed#sec");
  assert.deepEqual(visited.from("https://b.test"), ["https://b.test/typed", "https://b.test/typed#sec"]);
  assert.deepEqual(visited.from("https://c.test"), ["https://c.test/"]);

  // 3. Target detach clears requested entry cleanly.
  visited.observe("T2", requested("https://c.test/pending", "currentTab", "T2"), "https://c.test/");
  assert.equal(visited.requested.has("T2"), true, "pending request must be recorded for T2 before detach");
  visited.dropTarget("T2");
  assert.equal(visited.requested.has("T2"), false, "dropTarget must clear pending request for T2");
  visited.observe("T2", committed("https://d.test/", undefined, "T2"), "https://c.test/");
  assert.deepEqual(visited.from("https://c.test"), ["https://c.test/"]);
  assert.deepEqual(visited.from("https://d.test"), ["https://d.test/"]);
});

test("MP-08/MP-10 protocol 629: aborted/204/download requests do not hijack later typed navigations and URLs canonicalize to a.href", () => {
  const visited = new VisitedLinks();
  // Download disposition is never recorded as a visited page.
  visited.observe("T", requested("https://a.test/report.pdf", "download"), "https://a.test/");
  assert.deepEqual(visited.from("https://a.test"), []);

  // Aborted / 204 navigation ends with Page.frameStoppedLoading; a later omnibox navigation counts on its own origin.
  visited.observe("T", requested("https://a.test/204"), "https://a.test/");
  visited.observe("T", { method: "Page.frameStoppedLoading", params: { frameId: "T" } }, "https://a.test/");
  visited.observe("T", committed("https://b.test/other"), "https://a.test/");
  assert.deepEqual(visited.from("https://a.test"), []);
  assert.deepEqual(visited.from("https://b.test"), ["https://b.test/other"]);

  // An in-flight link request interrupted by an omnibox navigation to a different URL does not hijack the omnibox visit.
  visited.observe("T", requested("https://b.test/slow"), "https://b.test/");
  visited.observe("T", { method: "Page.frameStartedNavigating", params: { frameId: "T", url: "https://c.test/" } }, "https://b.test/");
  visited.observe("T", committed("https://c.test/"), "https://b.test/");
  assert.deepEqual(visited.from("https://b.test"), ["https://b.test/other"]);
  assert.deepEqual(visited.from("https://c.test"), ["https://c.test/"]);

  // Canonical origin + URL normalization matches HTMLAnchorElement.href (trailing slash, lowercased host, default port stripped).
  visited.record("HTTPS://D.TEST:443", "HTTPS://E.TEST:443");
  assert.deepEqual(visited.from("https://d.test"), ["https://e.test/"]);
  assert.deepEqual(visited.from("HTTPS://D.TEST:443"), ["https://e.test/"]);
});
