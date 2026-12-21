// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// MP-08 / MP-10 / MP-11 — regression checks, not live acceptance.
import assert from "node:assert/strict";
import { test } from "node:test";
import { skillPickerRows, skillGroups, skillTokenAtCursor, insertSkillChip, reconcileSkillChips, shiftSkillChips, skillFocusOf, skillsChangeAffectsCatalog, type SkillFocus } from "./skills-references.js";
import type { SkillProjection, NativeSkillEntry, SkillSelection } from "../requests/skills-v2-requests.js";
import { registerRecordedKernelProviders } from "../kernel-wire/recorded-kernel-wire.fixture.js"

registerRecordedKernelProviders()
const skill = (state = "auto", delivery: unknown = { kind: "chariox" }): SkillProjection => ({ skill: { id: "s1", name: "review", scope: { kind: "chariox" }, package_id: null, description: "Review", digest: "abc", default_state: "auto", state_override: null, files: [], provenance: {}, compatibility_notes: [] }, effective_state: state, project_override: null, delivery, also_in_provider: delivery && (delivery as {
        kind: string;
    }).kind === "provided_by" ? "codex" : null } as unknown as SkillProjection);
const native = (provider = "codex", entry_id = "n1"): NativeSkillEntry => ({ selection: { source: "native", name: "review", entry_id, provider, account_profile: "acct", execution_id: "local", inventory_revision: "r1" }, description: "Native review", exposure: "confirmed", default_state: "auto", digest: "abc", complete_manifest: true, supports_load_ack: true, discovery_error: null });
test("picker dedupes confirmed equal copies, preserves conflicting explicit sources and hides Off", () => {
    assert.equal(skillPickerRows([skill("off")], [], 3, null).length, 0);
    const rows = skillPickerRows([skill("manual", { kind: "provided_by", provider: "codex", entry_id: "n1" })], [native(), native("claude")], 3, { provider: "codex", account: "acct", execution: "local" });
    assert.equal(rows.length, 1);
    assert.match(rows[0]!.label, /also in Codex/);
    assert.equal(skillPickerRows([skill()], [native()], 3, { provider: "codex", account: "acct", execution: "local" }).length, 2);
    assert.equal(skillPickerRows([skill()], [native()], 3, null).length, 1);
});
test("packages include empty custom groups, Ungrouped and Mixed states", () => {
    const member = skill("manual");
    member.skill = { ...member.skill, id: "s2", package_id: "p" };
    const other = skill();
    other.skill = { ...other.skill, package_id: "p" };
    const groups = skillGroups([member, other, skill()], [{ id: "p", name: "Reviews", custom: true }, { id: "empty", name: "Empty", custom: true }] as never);
    assert.equal(groups.find(g => g.id === "p")!.members.length, 2);
    assert.equal(groups.find(g => g.id === "empty")!.members.length, 0);
    assert.equal(groups.find(g => g.id === null)!.members.length, 1);
});
test("cursor token respects code, escaping, shell variables and suffix text", () => {
    assert.deepEqual(skillTokenAtCursor("Read $rev after", 9), { start: 5, end: 9, query: "rev" });
    assert.deepEqual(skillTokenAtCursor("$review after",3),{start:0,end:7,query:"re"});
    for (const text of ["\\$rev", "`$rev", "```\n$rev", "~~~\n$rev", "``$rev", "$HOME", "cost $20"])
        assert.equal(skillTokenAtCursor(text, text.length), null);
});
test("cursor token ignores the literal contexts that submission ignores", () => {
    for (const [text, caret] of [["    $rev", 8], ["Explain \"echo $rev\"", 15], ["Explain 'echo $rev'", 15], ["[read $rev](https://example.com)", 11], ["~~~\n$rev\n~~~ not a closing fence\n$rev", 8]] as const)
        assert.equal(skillTokenAtCursor(text, caret), null, text);
    assert.deepEqual(skillTokenAtCursor("Explain \"x\" then $rev", 21), { start: 17, end: 21, query: "rev" });
    assert.deepEqual(skillTokenAtCursor("```\n$hidden\n```\n$rev", 20), { start: 16, end: 20, query: "rev" });
});
test("a load acknowledgement keeps the native selection while the inventory reloads", () => {
    assert.equal(skillsChangeAffectsCatalog({ kind: "loaded" }), false);
    assert.equal(skillsChangeAffectsCatalog({ kind: "changed" }), true);
    const focus = { provider: "codex", account: "acct", execution: "local" } as SkillFocus;
    const chip = insertSkillChip("$rev", { start: 0, end: 4, query: "rev" }, native().selection).chip;
    const reloading = reconcileSkillChips([chip], "$review ", null, focus);
    assert.equal(reloading[0]!.invalid, null);
    assert.equal(reconcileSkillChips(reloading, "$review ", [native()], focus)[0]!.invalid, null);
    assert.ok(reconcileSkillChips([chip], "$review ", [], focus)[0]!.invalid, "a loaded inventory without the entry is stale");
});
test("typed chip preserves text and source; focus changes invalidate native chips only", () => {
    const s: SkillSelection = { source: "chariox", skill_id: "s1", name: "review", catalog_revision: 3 };
    const result = insertSkillChip("Read $rev after", { start: 5, end: 9, query: "rev" }, s);
    assert.equal(result.text, "Read $review after");
    assert.equal(result.chip.selection, s);
    assert.equal(reconcileSkillChips([result.chip], result.text, [], null)[0]!.invalid, null);
    const n = insertSkillChip("$", { start: 0, end: 1, query: "" }, native().selection);
    assert.match(reconcileSkillChips([n.chip], n.text, [native("claude")], null)[0]!.invalid!, /Reselect/);
    assert.equal(reconcileSkillChips([result.chip], "Read  after", [], null).length, 0);
});

const chip = (start: number, name: string) => ({ start, end: start + name.length + 1, selection: { source: "chariox", skill_id: name, name, catalog_revision: 1 } as SkillSelection, invalid: null });

test("typing before a chip moves it, and an edit inside a chip turns it back into plain text", () => {
  const text = "use $review now";
  const chips = [chip(4, "review")];
  assert.deepEqual(shiftSkillChips(chips, text, "please use $review now").map(c => [c.start, c.end]), [[11, 18]]);
  assert.deepEqual(shiftSkillChips(chips, text, "use $reviews now"), []);
  assert.deepEqual(shiftSkillChips(chips, text, "use $review now and more").map(c => [c.start, c.end]), [[4, 11]]);
  assert.deepEqual(shiftSkillChips(chips, text, "us"), []);
});

test("the focus is the provider account the catalog's own skills belong to", () => {
  const entry = { selection: { source: "native", entry_id: "e", name: "n", provider: "claude", account_profile: "a", execution_id: "x", inventory_revision: "1" } } as unknown as NativeSkillEntry;
  assert.deepEqual(skillFocusOf([entry], "claude"), { provider: "claude", account: "a", execution: "x" });
  assert.equal(skillFocusOf([entry], "codex"), null);
  assert.equal(skillFocusOf([entry], null), null);
  // The Claude agent modes list their own skills as Claude's.
  assert.deepEqual(skillFocusOf([entry], "claude-headless"), { provider: "claude", account: "a", execution: "x" });
  assert.deepEqual(skillFocusOf([entry], "claude-p"), { provider: "claude", account: "a", execution: "x" });
});
test("typing a name ranks the skills named like it before those that only mention it", () => {
  const named = (name: string, description: string) => ({ ...skill(), skill: { ...skill().skill, id: name, name, description, short_description: description } }) as unknown as SkillProjection;
  const rows = skillPickerRows([named("Hello", "Greets"), named("review", "Looks at a change"), named("pre-release", "Checks")], [], 3, null, "re");
  assert.deepEqual(rows.map(row => row.label.split(" · ")[0]), ["$review", "$pre-release", "$Hello"]);
});
