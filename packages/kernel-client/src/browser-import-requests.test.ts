import assert from "node:assert/strict"
import test from "node:test"
import { prepareBrowserImportRequest, approveBrowserImportRequest, cancelBrowserImportRequest,
  browserImportConsentMinimumProtocolVersion, browserImportSourceMinimumProtocolVersion,
  browserImportDeliveryMinimumProtocolVersion,
  claimBrowserImportSourceRequest, authorizeBrowserImportSourceRequest } from "./browser-import-requests.js"

test("import consent serializes only explicit metadata and requires protocol 317", () => {
  const expected = { session_id: "room-1", attachment_id: "attachment-1", environment_id: "environment-1",
    runtime_generation: 2, tab_id: "tab-1", document_revision: 3, source_store_id: "0",
    domains: ["example.com"], partition_sites: [], overwrite: false }
  const source = { ...expected, cookies: [{ name: "private", value: "must-not-travel" }] }
  assert.equal(browserImportConsentMinimumProtocolVersion, 317)
  const prepared = prepareBrowserImportRequest(source)
  assert.deepEqual(prepared, { PrepareBrowserImport: { selection: expected } })
  assert.deepEqual(approveBrowserImportRequest("request-1", source), {
    ApproveBrowserImport: { request_id: "request-1", selection: expected },
  })
  assert.deepEqual(cancelBrowserImportRequest("room-1", "attachment-1", "request-1"), {
    CancelBrowserImport: { session_id: "room-1", attachment_id: "attachment-1", request_id: "request-1" },
  })
  assert.equal(browserImportSourceMinimumProtocolVersion, 317)
  assert.equal(browserImportDeliveryMinimumProtocolVersion, 321)
  assert.deepEqual(claimBrowserImportSourceRequest("request-1", source), {
    ClaimBrowserImportSource: { request_id: "request-1", selection: expected },
  })
  assert.deepEqual(authorizeBrowserImportSourceRequest("request-1", source), {
    AuthorizeBrowserImportSource: { request_id: "request-1", selection: expected },
  })
  source.domains.push("unapproved.example")
  assert.deepEqual(prepared.PrepareBrowserImport.selection.domains, ["example.com"])
})

test("import consent builders reject malformed selection fields and blank request ids", () => {
  const base = {
    session_id: "room-1", attachment_id: "attachment-1", environment_id: "environment-1",
    runtime_generation: 2, tab_id: "tab-1", document_revision: 3, source_store_id: "0",
    domains: ["example.com"], partition_sites: [], overwrite: false,
  }
  assert.throws(() => prepareBrowserImportRequest(null as never), /selection is required/)
  assert.throws(() => prepareBrowserImportRequest({ ...base, session_id: "   " }), /session_id/)
  assert.throws(() => prepareBrowserImportRequest({ ...base, runtime_generation: -1 }), /runtime_generation/)
  assert.throws(() => prepareBrowserImportRequest({ ...base, document_revision: 1.5 }), /document_revision/)
  assert.throws(() => prepareBrowserImportRequest({ ...base, domains: ["example.com", ""] }), /domains/)
  assert.throws(() => prepareBrowserImportRequest({ ...base, partition_sites: "bad" as never }), /partition_sites/)
  assert.throws(() => prepareBrowserImportRequest({ ...base, overwrite: "no" as never }), /overwrite/)
  assert.throws(() => approveBrowserImportRequest("  ", base), /request_id/)
  assert.throws(() => cancelBrowserImportRequest("room-1", "", "req-1"), /attachment_id/)
})
