// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-10 / MP-11: a request deadline does not start reconnection.
import assert from "node:assert/strict"
import test from "node:test"
import { isKernelAwayMessage, plainFailureText, plainKernelFailure } from "./plain-kernel-failure.js"
test("a healthy transport request timeout remains an actionable failure", () => {
  assert.equal(isKernelAwayMessage("kernel request timed out"), false)
  assert.equal(plainKernelFailure("kernel request timed out"), "kernel request timed out")
})


test("E-01 refusals lose nested transport wrappers and internal failure metadata", () => {
  assert.equal(plainKernelFailure("Could not rename Work: local transport `validate account profile` failed: an account profile labeled `work` already exists for codex (code=local_transport_error retryable=true)"), "Could not rename Work: an account profile labeled `work` already exists for codex.")
  assert.equal(plainKernelFailure("kernel transport `handle kernel response` failed: The Room is closed."), "The Room is closed.")
  assert.equal(plainKernelFailure("Release: session `18e20ac18a2bac75` was not found (code=session_not_found retryable=false)"), "This Room is no longer available. Close it and reopen it from the Sidebar.")
})


test("A-03 alias refusals explain the normalization that the kernel actually accepts", () => {
  assert.equal(plainKernelFailure("session alias `bad: name!` is invalid: alias must use lowercase letters, digits, `-`, or `_` (code=kernel_request_failed retryable=false)"), "Use A-Z, 0-9, spaces, - or _. Capital letters become lowercase and spaces become underscores.")
})


test("R-02 a local relay losing its kernel target is a reconnectable outage", () => {
  const message = "No local relay kernel target matches the requested daemon id or alias."
  assert.equal(isKernelAwayMessage(message), true)
  assert.equal(plainKernelFailure(message), "Reconnecting to the machine…")
})


test("MP-08 the normalized reconnect notice remains a transient outage", () => {
  assert.equal(isKernelAwayMessage("Reconnecting to the machine…"), true)
  assert.equal(isKernelAwayMessage("Reconnecting to the kernel…"), true)
})


test("MP-08 normalized reconnect errors remain transient inside transport wrappers", () => {
  assert.equal(isKernelAwayMessage("local transport `read workflow nodes` failed: Reconnecting to the machine… (code=kernel_not_ready retryable=true)"), true)
})

test("a failure reads as its own sentence only when it is one; machine text becomes the caller's plain words", () => {
  const fallback = "It did not work. Try again."
  assert.equal(plainFailureText(new Error("The Vault is locked. Unlock it, then try again."), fallback), "The Vault is locked. Unlock it, then try again.")
  assert.equal(plainFailureText(new Error("/home/me/notes.txt is on a different drive than your home folder. Nothing was moved."), fallback), "/home/me/notes.txt is on a different drive than your home folder. Nothing was moved.", "a file name the person chose is part of the sentence")
  assert.equal(plainFailureText(new Error("local transport `submit prompt` failed: The Room is closed. (code=session_closed retryable=false)"), fallback), "The Room is closed.")
  for (const raw of [
    "local transport kernel_browser failed: browser controller host.browser failed with kernel_browser_failed: kernel request timed out at browser-controller-frames.mjs:224:13",
    "install failed: app_wasm_runtime",
    "the model list of opencode account x could not be read: helper exited during startup: exit status: 1; stderr_bytes=57",
    "ENOENT: no such file or directory, open '/var/x'",
    "Request failed with status 500",
    "kernel request timed out",
    "",
  ]) assert.equal(plainFailureText(new Error(raw), fallback), fallback, raw)
  assert.equal(plainFailureText("Reconnecting to the kernel…", fallback), "Reconnecting to the machine…")
  assert.equal(plainFailureText("Reconnecting to the machine…", fallback), "Reconnecting to the machine…")
  assert.equal(plainFailureText({ code: "x" }, fallback), fallback)
})

test("row 1038 a kernel service refusal relayed as `relay transport ... failed with code` reads as its own sentence", () => {
  const relayed = "relay transport `calls` failed with code `call_busy` (retryable=true): Another action on this call is still running. (code=local_transport_error retryable=true)"
  assert.equal(plainKernelFailure(relayed), "Another action on this call is still running.")
  assert.equal(plainFailureText(new Error(relayed), "The phone request failed."), "Another action on this call is still running.")
})

test("row 1888 a folder of the machine's own data is refused in plain words, however the refusal arrives", () => {
  const refused = "`/home/me/.chariox/state` is part of this kernel's own state or Vault, which Files never lists, reads or writes"
  const words = "Files does not show this folder: Chariox keeps its own data and the Vault here."
  for (const raw of [
    refused,
    `local transport \`list directory\` failed: ${refused} (code=file_state_protected retryable=false)`,
    `${refused} (code=file_state_protected retryable=false)`,
    `relay transport \`files\` failed with code \`file_state_protected\` (retryable=false): ${refused}`,
  ]) {
    assert.equal(plainKernelFailure(raw), words, raw)
    assert.equal(plainFailureText(new Error(raw), "This folder could not be opened."), words, raw)
  }
  assert.equal(plainKernelFailure("`/home/me` holds this kernel's own state or Vault, which Files never replaces or deletes (code=file_state_protected retryable=false)"),
    "Files does not replace or delete this folder: Chariox keeps its own data and the Vault in it.")
  // Of several items the person still reads how many and which one; an upload still says what to do.
  assert.equal(plainKernelFailure("local transport `trash files` failed: None of the 3 items could be done; /home/me/data: `/home/me/data` holds this kernel's own state or Vault, which Files never replaces or deletes (code=file_state_protected retryable=false)"),
    "None of the 3 items could be done. data: Files does not replace or delete this folder: Chariox keeps its own data and the Vault in it.")
  assert.equal(plainKernelFailure("The upload for /home/me/a.txt overlaps the kernel's own state or Vault. Choose another file path. (code=file_state_protected retryable=false)"),
    "Chariox keeps its own data and the Vault there. Choose another file path.")
  // Another refusal of Files keeps its own sentence.
  assert.equal(plainKernelFailure("`/home/me/a` is not a folder (code=file_not_a_directory retryable=false)"), "`/home/me/a` is not a folder.")
})

test("row 2579 busy local browser backpressure keeps plain wording after stripping transport metadata", () => {
  const words = "This machine is busy. Try again."
  for (const raw of [
    `${words} (code=target_backpressure retryable=true)`,
    `local transport \`list skills\` failed: ${words} (code=target_backpressure retryable=true)`,
  ]) {
    assert.equal(plainKernelFailure(raw), words, raw)
    assert.equal(plainFailureText(new Error(raw), "Could not load skills."), words, raw)
  }
})

test("non-upload disk-full failures keep their own wording without leaking file-upload phrasing", () => {
  assert.equal(plainKernelFailure("Disk full"), "Disk full")
  assert.equal(plainFailureText(new Error("Disk full"), "Could not save."), "Disk full")
})
