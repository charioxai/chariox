// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { providerFamilyId, providerFamilyName } from "../launch/provider-catalog.js";
// What a typed `$name` is: the scanner the picker and the kernel's submit agree on, the picker's rows, the chips and the package groups.
import type { NativeSkillEntry, SkillPackageRecord, SkillProjection, SkillSelection } from "../requests/skills-v2-requests.js"

export type SkillFocus = {
    provider: string;
    account: string;
    execution: string;
};
export type SkillPickerRow = {
    id: string;
    label: string;
    description: string;
    selection: SkillSelection;
};
export type SkillChip = {
    start: number;
    end: number;
    selection: SkillSelection;
    invalid: string | null;
};
export type SkillToken = {
    start: number;
    end: number;
    query: string;
};
export const providerLabel = (provider: string): string => providerFamilyName(provider);
/** The provider's skills belong to its family: the Claude agent modes (`claude-headless`, `claude-p`) read Claude's own skills. The kernel's provider list says which backends are the same provider. */
export const providerFamily = (provider: string): string | null => providerFamilyId(provider);
// One literal-context scanner for submission and the picker: `$` candidates outside code, quotes,
// links and indented blocks, each flagged valid when it is a complete reference (kernel skill/selection.rs).
function scanSkillCandidates(text: string, visit: (start: number, valid: boolean) => boolean): void {
    let fence: { marker: string; length: number } | null = null;
    let span = 0;
    let base = 0;
    const whitespace = (char: string) => /[ \t\r\n\f\v]/.test(char);
    for (const line of text.match(/[^\n]*\n|[^\n]+$/g) ?? []) {
        const lineBase = base;
        base += line.length;
        const indent = /^ */.exec(line)![0].length;
        const block = /^(`{3,}|~{3,})/.exec(line.slice(indent));
        if (!span && indent <= 3 && block) {
            const marker = block[1]![0]!;
            const length = block[1]!.length;
            if (!fence) fence = { marker, length };
            else if (fence.marker === marker && length >= fence.length && !line.slice(indent + length).trim()) fence = null;
            continue;
        }
        if (fence || (indent >= 4 && !span)) continue;
        for (let i = 0; i < line.length;) {
            const char = line[i]!;
            if (span) {
                if (char === "`") {
                    let end = i + 1;
                    while (line[end] === "`") end++;
                    if (end - i === span) span = 0;
                    i = end;
                } else i++;
                continue;
            }
            if (char === "[") {
                const close = line.indexOf("](", i);
                const end = close < 0 ? -1 : line.indexOf(")", close + 2);
                if (end >= 0) { i = end + 1; continue; }
            }
            if (char === "\\") { i += 2; continue; }
            if (char === "`") {
                const start = i++;
                while (line[i] === "`") i++;
                span = i - start;
                continue;
            }
            if ((char === "'" || char === '"') && !(i > 0 && /[a-zA-Z0-9]/.test(line[i - 1]!))) {
                i++;
                while (i < line.length) {
                    if (line[i] === "\\") i += 2;
                    else if (line[i++] === char) break;
                }
                continue;
            }
            if (char !== "$") { i++; continue; }
            const start = i++;
            if (start > 0 && !whitespace(line[start - 1]!) && !"([".includes(line[start - 1]!)) continue;
            const nameStart = i;
            while (i < line.length && /[a-zA-Z0-9_-]/.test(line[i]!)) i++;
            const name = line.slice(nameStart, i);
            const valid = /^[a-zA-Z]/.test(name) && name.length <= 128 && !/^[A-Z0-9_]+$/.test(name)
                && !(i < line.length && !whitespace(line[i]!) && !")],.!?;:".includes(line[i]!))
                && !(line[i] === "]" && line[i + 1] === "(");
            if (visit(lineBase + start, valid)) return;
        }
    }
}
export function hasSkillReferences(text: string): boolean {
    let found = false;
    scanSkillCandidates(text, (_, valid) => (found = valid));
    return found;
}
export function skillPickerRows(skills: readonly SkillProjection[], native: readonly NativeSkillEntry[], revision: number, focus: SkillFocus | null, query = ""): SkillPickerRow[] {
    const duplicateKeys = new Set<string>();
    const rows: SkillPickerRow[] = [];
    for (const p of skills) {
        if (p.effective_state === "off") continue;
        const alsoIn = p.also_in_provider;
        if (alsoIn) duplicateKeys.add(JSON.stringify([alsoIn, p.skill.name.toLowerCase(), p.skill.digest]));
        rows.push({
            id: `chariox:${p.skill.id}`, label: `$${p.skill.name} · ${p.skill.scope.kind === "project" ? "Project" : "Chariox"}${alsoIn ? ` · also in ${providerLabel(alsoIn)}` : ""}`,
            description: p.skill.short_description || p.skill.description,
            selection: { source: "chariox", skill_id: p.skill.id, name: p.skill.name, catalog_revision: revision } as SkillSelection,
        });
    }
    if (focus) {
        for (const n of native) {
            const selection = n.selection;
            if (selection.source !== "native" || selection.provider !== focus.provider || selection.account_profile !== focus.account || selection.execution_id !== focus.execution || n.exposure === "disabled") continue;
            if (duplicateKeys.has(JSON.stringify([selection.provider, selection.name.toLowerCase(), n.digest]))) continue;
            rows.push({ id: `native:${selection.entry_id}`, label: `$${selection.name} · From ${providerLabel(selection.provider)}`, description: n.description, selection });
        }
    }
    const typed = query.toLocaleLowerCase();
    return rows
        .filter(r => !typed || `${r.label} ${r.description}`.toLocaleLowerCase().includes(typed))
        .map((row, order) => ({ row, order, rank: nameRank(row.label, typed) }))
        .sort((a, b) => a.rank - b.rank || a.order - b.order)
        .map(({ row }) => row);
}
/** A skill whose name starts with what was typed comes before one that only mentions it in its name or description. */
function nameRank(label: string, typed: string): number {
    const name = label.slice(1, label.indexOf(" · ")).toLocaleLowerCase();
    return name.startsWith(typed) ? 0 : name.includes(typed) ? 1 : 2;
}
export function skillGroups(skills: readonly SkillProjection[], packages: readonly SkillPackageRecord[]) {
    const byPackage = new Map<string | null, SkillProjection[]>();
    for (const p of skills) {
        const key = p.skill.package_id;
        const bucket = byPackage.get(key);
        if (bucket) bucket.push(p);
        else byPackage.set(key, [p]);
    }
    const group = (id: string | null, name: string, pkg: SkillPackageRecord | null) => ({
        id, name, package: pkg, members: byPackage.get(id) ?? [],
    });
    return [...packages.map(p => group(p.id, p.name, p)), group(null, "Ungrouped", null)];
}
export function skillTokenAtCursor(text: string, cursor: number): SkillToken | null {
    if (!Number.isInteger(cursor) || cursor < 0 || cursor > text.length)
        return null;
    const prefix = text.slice(0, cursor);
    const match = /(?:^|\s)\$([\p{L}\p{N}_-]*)$/u.exec(prefix);
    if (!match || /^[A-Z_][A-Z0-9_]*$/.test(match[1]!) || /^\d/.test(match[1]!))
        return null;
    const start = cursor - match[1]!.length - 1;
    let live = false;
    scanSkillCandidates(text, candidate => (live = candidate === start));
    if (!live)
        return null;
    let end = cursor;
    while (end < text.length && /[\p{L}\p{N}_-]/u.test(text[end]!))
        end++;
    return { start, end, query: match[1]! };
}
export function insertSkillChip(text: string, token: SkillToken, selection: SkillSelection) {
    const value = `$${selection.name}`;
    const suffix = text.slice(token.end);
    return { text: text.slice(0, token.start) + value + (suffix.startsWith(" ") ? "" : " ") + suffix,
        cursor: token.start + value.length + 1, chip: { start: token.start, end: token.start + value.length, selection, invalid: null } as SkillChip };
}
/** Load-history acknowledgements do not change what can be selected. */
export const skillsChangeAffectsCatalog = (change: unknown): boolean => (change as { kind?: string } | null)?.kind !== "loaded";
/** `native` is null while the inventory is reloading: keep selections instead of marking them stale. */
export function reconcileSkillChips(chips: readonly SkillChip[], text: string, native: readonly NativeSkillEntry[] | null, focus: SkillFocus | null): SkillChip[] {
    let enabledNative: Set<string> | null = null;
    const hasEnabledNative = (selection: SkillSelection): boolean => {
        if (native === null) return true;
        if (enabledNative === null) {
            enabledNative = new Set();
            for (const entry of native) {
                if (entry.exposure !== "disabled") enabledNative.add(JSON.stringify(entry.selection));
            }
        }
        return enabledNative.has(JSON.stringify(selection));
    };
    return chips.filter(c => text.slice(c.start, c.end) === `$${c.selection.name}`).map(c => {
        const s = c.selection;
        const valid = s.source === "chariox" || native === null || focus && s.provider === focus.provider && s.account_profile === focus.account && s.execution_id === focus.execution && hasEnabledNative(s);
        return { ...c, invalid: c.invalid ?? (valid ? null : "Reselect this skill for the focused agent and account.") };
    });
}
/** Moves chips with the text around them: a chip before an edit stays, one after it shifts, one the edit touches is gone and its `$name` is plain text again. */
export function shiftSkillChips(chips: readonly SkillChip[], before: string, after: string): SkillChip[] {
    let prefix = 0;
    while (prefix < before.length && prefix < after.length && before[prefix] === after[prefix]) prefix++;
    let suffix = 0;
    while (suffix < before.length - prefix && suffix < after.length - prefix && before[before.length - 1 - suffix] === after[after.length - 1 - suffix]) suffix++;
    const removedEnd = before.length - suffix;
    const delta = after.length - before.length;
    const moved = chips.flatMap(chip => chip.end <= prefix ? [chip] : chip.start >= removedEnd ? [{ ...chip, start: chip.start + delta, end: chip.end + delta }] : []);
    // Text typed against a chip makes it part of a longer word: no longer the skill that was chosen.
    return moved.filter(chip => !/[\p{L}\p{N}_-]/u.test(after[chip.end] ?? "") && !/[^\s(\[]/.test(after[chip.start - 1] ?? " "));
}
/** The provider, account and execution the catalog's provider skills belong to: the agent the catalog was read for. */
export function skillFocusOf(native: readonly NativeSkillEntry[], provider: string | null): SkillFocus | null {
    for (const entry of native) {
        const selection = entry.selection;
        if (selection.source === "native" && provider !== null && selection.provider === providerFamily(provider)) return { provider: selection.provider, account: selection.account_profile, execution: selection.execution_id };
    }
    return null;
}
