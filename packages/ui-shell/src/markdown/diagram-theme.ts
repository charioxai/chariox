// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// A diagram is drawn as an image, so it cannot read the page's colours: one palette per polarity, each slice and label checked against
// the light and dark skins' panes (diagram-theme.test.ts). Mermaid's own palettes draw neon lime slices on light and near-black ones on dark.
const light = {
  slices: ["#4372ca", "#a3660c", "#27835b", "#c54a63", "#7666cb", "#1c7f91", "#ab6236", "#66778c", "#3d6f6a", "#8c4f9a", "#5b6f2a", "#9a4a2a"],
  ink: "#2b2a27", line: "#6b6558", node: "#e9eefb", nodeBorder: "#4372ca", cluster: "#f3f0e4", gap: "#fbf9f0",
  done: "#d5d9e2", doneBorder: "#6b6558", active: "#bcd0f5", crit: "#f4c4cc", critBorder: "#c54a63",
}
const dark = {
  slices: ["#7aa2f7", "#e0af68", "#9ece6a", "#f7768e", "#bb9af7", "#7dcfff", "#ff9e64", "#9aa5ce", "#5fb3a8", "#c47bd0", "#a9b84a", "#e08a6a"],
  ink: "#d8dcec", line: "#8f98bd", node: "#2c3250", nodeBorder: "#7aa2f7", cluster: "#252a42", gap: "#1f2335",
  done: "#3a4060", doneBorder: "#8f98bd", active: "#34407a", crit: "#6b2b3a", critBorder: "#f7768e",
}

// darkMode matters: Mermaid's base theme derives row stripes, borders and label backgrounds from it, so a palette without it draws a dark page's tables near-white.
export function diagramTheme(isDark: boolean) {
  const palette = isDark ? dark : light
  const sliceInk = isDark ? "#1a1b26" : "#ffffff"
  const [pie1, pie2, pie3, pie4, pie5, pie6, pie7, pie8, pie9, pie10, pie11, pie12] = palette.slices as [string, string, string, string, string, string, string, string, string, string, string, string]
  return {
    pie1, pie2, pie3, pie4, pie5, pie6, pie7, pie8, pie9, pie10, pie11, pie12,
    pieStrokeColor: palette.gap, pieStrokeWidth: "2px", pieOuterStrokeColor: palette.gap, pieOuterStrokeWidth: "0px", pieOpacity: "1",
    pieTitleTextColor: palette.ink, pieSectionTextColor: sliceInk, pieLegendTextColor: palette.ink,
    darkMode: isDark, background: palette.gap,
    // Mermaid lightens (dark) or darkens (light) the branch colours from their base and prints the branch name in black on dark, so give it our slices and their ink.
    git0: pie1, git1: pie2, git2: pie3, git3: pie4, git4: pie5, git5: pie6, git6: pie7, git7: pie8, branchLabelColor: sliceInk,
    // Gantt bars take stock colours (lightgrey, red) that no ink reads on in both polarities.
    doneTaskBkgColor: palette.done, doneTaskBorderColor: palette.doneBorder, activeTaskBkgColor: palette.active, activeTaskBorderColor: palette.nodeBorder,
    critBkgColor: palette.crit, critBorderColor: palette.critBorder,
    textColor: palette.ink, primaryTextColor: palette.ink, primaryColor: palette.node, primaryBorderColor: palette.nodeBorder,
    secondaryColor: palette.cluster, tertiaryColor: palette.cluster, lineColor: palette.line,
    mainBkg: palette.node, nodeBorder: palette.nodeBorder, clusterBkg: palette.cluster, clusterBorder: palette.line,
    edgeLabelBackground: palette.gap, noteBkgColor: palette.cluster, noteTextColor: palette.ink, noteBorderColor: palette.line,
  }
}
