import assert from "node:assert/strict";
import test from "node:test";
import { admitComputerMutation, CHROME_HANGOUT_SERVICES_ID as builtin, EXTENSIONS_REFUSED } from "./kernel-browser-policy.mjs";

const installed = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const page = { type: "page", url: "https://example.com/" };
const act = (targets, op = "input") => admitComputerMutation({
  chromium: { child: { exitCode: null, signalCode: null } },
  browser: { ensureConnection: async () => ({ isOpen: () => true, send: async () => ({ targetInfos: targets }) }) },
}, { _agent_input: true, op });

test("Row 1591: Chrome's built-in hidden background page does not stop an agent on the Computer", async () => {
  assert.equal(builtin, "nkeimhogjdpnpccoofpliimaahmaaome");
  for (const op of ["input", "target_action", "launch_application"])
    await act([page, { type: "background_page", url: `chrome-extension://${builtin}/background.html` }], op);
});

for (const [name, target] of [
  ["a hidden page of an installed extension", { type: "background_page", url: `chrome-extension://${installed}/background.html` }],
  ["a visible page of an installed extension", { type: "page", url: `chrome-extension://${installed}/options.html` }],
  ["a visible page of the built-in component", { type: "page", url: `chrome-extension://${builtin}/background.html` }],
  ["another kind of page of the built-in component", { type: "other", url: `chrome-extension://${builtin}/background.html` }],
  ["the built-in page on its way to an extension page", { type: "background_page", url: `chrome-extension://${builtin}/background.html`, pendingUrl: `chrome-extension://${installed}/options.html` }],
  ["an installed extension with the id in its path", { type: "background_page", url: `chrome-extension://${installed}/${builtin}/background.html` }],
  ["chrome://extensions", { type: "page", url: "chrome://extensions/" }],
  ["chrome://extensions for the id", { type: "page", url: `chrome://extensions/?id=${builtin}` }],
  ["the Web Store page of the id", { type: "page", url: `https://chromewebstore.google.com/detail/${builtin}` }],
]) test(`Row 1591: ${name} still stops an agent on the Computer`, async () => {
  for (const others of [[], [{ type: "background_page", url: `chrome-extension://${builtin}/background.html` }]])
    await assert.rejects(act([page, ...others, target]), { message: EXTENSIONS_REFUSED });
});

test("Row 1591: the built-in page alone is not a page to act beside", async () => {
  await assert.rejects(act([{ type: "background_page", url: `chrome-extension://${builtin}/background.html` }]), { message: EXTENSIONS_REFUSED });
});
