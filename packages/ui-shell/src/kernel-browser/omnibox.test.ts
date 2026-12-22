import assert from "node:assert/strict"
import test from "node:test"
import { browserHomeUrl, omniboxUrl } from "./omnibox.js"

test("omniboxUrl preserves recognized browser URL schemes and bare hosts", () => {
  assert.equal(omniboxUrl(""), browserHomeUrl)
  assert.equal(omniboxUrl("   "), browserHomeUrl)
  assert.equal(omniboxUrl("https://example.com/a?b=1#c"), "https://example.com/a?b=1#c")
  assert.equal(omniboxUrl("http://localhost:3000/api"), "http://localhost:3000/api")
  assert.equal(omniboxUrl("about:blank"), "about:blank")
  assert.equal(omniboxUrl("chrome://settings"), "chrome://settings")
  assert.equal(omniboxUrl("example.com"), "https://example.com")
  assert.equal(omniboxUrl("localhost:3000"), "https://localhost:3000")
  assert.equal(omniboxUrl("//example.com/path"), "https://example.com/path")
  assert.equal(omniboxUrl("[::1]:8080/health"), "https://[::1]:8080/health")
})

test("omniboxUrl treats search operators and colon-prefixed phrases as searches instead of unknown schemes", () => {
  assert.equal(
    omniboxUrl("site:github.com chariox"),
    "https://www.google.com/search?q=site%3Agithub.com%20chariox",
  )
  assert.equal(
    omniboxUrl("site:github.com"),
    "https://www.google.com/search?q=site%3Agithub.com",
  )
  assert.equal(
    omniboxUrl("define: ephemeral"),
    "https://www.google.com/search?q=define%3A%20ephemeral",
  )
  assert.equal(
    omniboxUrl("error: cannot find module"),
    "https://www.google.com/search?q=error%3A%20cannot%20find%20module",
  )
  assert.equal(
    omniboxUrl("filetype:pdf rust book"),
    "https://www.google.com/search?q=filetype%3Apdf%20rust%20book",
  )
  assert.equal(
    omniboxUrl("http://foo bar"),
    "https://www.google.com/search?q=http%3A%2F%2Ffoo%20bar",
  )
  assert.equal(
    omniboxUrl("user@example.com"),
    "https://www.google.com/search?q=user%40example.com",
  )
})
