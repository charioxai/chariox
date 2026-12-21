import assert from "node:assert/strict";
import test from "node:test";
import { sanitizeMirrorTree } from "./kernel-browser-mirror-sanitize.mjs";

const box = { x: 0, y: 0, width: 100, height: 20 };
const tree = () => ({
  fonts: [],
  nodes: [
    { id: "prose", kind: "element", parent: null, box, attributes: {} },
    { id: "prose-text", kind: "text", parent: "prose", box, text: "Your token is ready" },
    { id: "link", kind: "element", parent: null, box, attributes: { href: "https://x.test/keys#key_token_1" } },
  ],
});

test("a short protected value hides prose but leaves a link whose URL contains the word as a DOM node", () => {
  const source = tree();
  assert.equal(sanitizeMirrorTree(source, ["token"]), false);
  const [prose, , link] = source.nodes;
  assert.equal(prose.kind, "tile", "the sentence holds the word as a whole word");
  assert.equal(link.kind, "element");
  assert.equal(link.attributes.href, "https://x.test/keys#key_token_1");
});

test("a long protected value in a URL still turns its link into a tile", () => {
  const source = tree();
  source.nodes[2].attributes.href = "https://x.test/keys#key_vaudit-long-secret-value-12345";
  assert.equal(sanitizeMirrorTree(source, ["vaudit-long-secret-value-12345"]), false);
  assert.equal(source.nodes[2].kind, "tile");
});

test("parent cycles, cyclic attribute objects, and missing/malformed fonts fail safely without hanging or throwing", () => {
  // Non-element parent cycle must fail closed (full compositor fallback) rather than looping forever.
  const cyclicTree = {
    fonts: [],
    nodes: [
      { id: "a", kind: "text", parent: "b", box, text: "Your token is ready" },
      { id: "b", kind: "text", parent: "a", box, text: "other" },
    ],
  };
  assert.equal(sanitizeMirrorTree(cyclicTree, ["token"]), true);

  // Cyclic object inside attributes must not stack-overflow and must still detect protected strings on sibling keys.
  const cyclicAttrs = { href: "https://x.test/ok" };
  cyclicAttrs.self = cyclicAttrs;
  cyclicAttrs.title = "Your token is ready";
  const withCyclicAttrs = {
    fonts: undefined,
    nodes: [{ id: "el", kind: "element", parent: null, box, attributes: cyclicAttrs }],
  };
  assert.equal(sanitizeMirrorTree(withCyclicAttrs, ["token"]), false);
  assert.equal(withCyclicAttrs.nodes[0].kind, "tile");

  // Malformed nodes/fonts fail closed to full compositor fallback instead of throwing TypeError.
  assert.equal(sanitizeMirrorTree({ fonts: "not-an-array", nodes: [] }, ["token"]), true);
  assert.equal(sanitizeMirrorTree({ fonts: [], nodes: null }, ["token"]), true);
});
