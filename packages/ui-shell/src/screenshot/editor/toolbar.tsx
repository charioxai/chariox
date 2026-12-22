// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { memo } from "react"
import { IconArrowUpRight, IconLine, IconCrop, IconRectangle, IconOval, IconTypography, IconBlur, IconEraser, IconPointer, IconPencil, IconHighlight, IconSquareFilled, IconArrowBackUp, IconArrowForwardUp } from "@tabler/icons-react"
import { Button, Tooltip } from "../../design-system/index.js"
import type { EditorTool } from "./raster.js"
import { annotationColors, annotationColorNames, annotationWidths } from "./shapes.js"
export type Tool = EditorTool | "pen" | "highlighter" | "line" | "ellipse" | "eraser" | "select"
export const editorTools = [
  { tool: "pen", label: "Pen", shortcut: "P", icon: IconPencil, group: "Draw" },
  { tool: "highlighter", label: "Highlighter", shortcut: "H", icon: IconHighlight, group: "Draw" },
  { tool: "line", label: "Line", shortcut: "L", icon: IconLine, group: "Shapes" },
  { tool: "arrow", label: "Arrow", shortcut: "A", icon: IconArrowUpRight, group: "Shapes" },
  { tool: "box", label: "Rectangle", shortcut: "R", icon: IconRectangle, group: "Shapes" },
  { tool: "ellipse", label: "Ellipse", shortcut: "E", icon: IconOval, group: "Shapes" },
  { tool: "text", label: "Text box", shortcut: "T", icon: IconTypography, group: "Text" },
  { tool: "blur", label: "Blur", shortcut: "B", icon: IconBlur, group: "Hide" },
  { tool: "redact", label: "Redact", shortcut: "X", icon: IconSquareFilled, group: "Hide" },
  { tool: "crop", label: "Crop", shortcut: "C", icon: IconCrop, group: "Edit" },
  { tool: "eraser", label: "Eraser (removes whole annotations)", shortcut: "Q", icon: IconEraser, group: "Edit" },
  { tool: "select", label: "Select and move", shortcut: "V", icon: IconPointer, group: "Edit" },
] as const
const groups = ["Draw", "Shapes", "Text", "Hide", "Edit"] as const
const toolGroups = groups.map(group => ({
  group,
  items: editorTools.filter(item => item.group === group),
}))
const macPlatformPattern = /Mac|iPhone|iPad/
export const ScreenshotEditorToolbar = memo(function ScreenshotEditorToolbar({ tool, color, width, disabled, canUndo, canRedo, choose, restyle, undo, redo }: {
  tool: Tool; color: string; width: number; disabled: boolean; canUndo: boolean; canRedo: boolean
  choose(value: Tool): void; restyle(style: { color?: string; width?: number }): void; undo(): void; redo(): void
}) {
  const mac = macPlatformPattern.test(navigator.platform), mod = mac ? "⌘" : "Ctrl+"
  return <div className="screenshot-editor-tools" role="toolbar" aria-label="Annotation tools">
    <div className="screenshot-editor-tool-group" role="group" aria-label="History">
      <Tooltip label={`Undo (${mod}Z)`} side="bottom"><Button size="sm" aria-label="Undo" disabled={disabled || !canUndo} onClick={undo}><IconArrowBackUp aria-hidden="true" size={20} /></Button></Tooltip>
      <Tooltip label={`Redo (${mac ? "⇧⌘Z" : "Ctrl+Shift+Z"})`} side="bottom"><Button size="sm" aria-label="Redo" disabled={disabled || !canRedo} onClick={redo}><IconArrowForwardUp aria-hidden="true" size={20} /></Button></Tooltip>
    </div>
    {toolGroups.map(({ group, items }) => <div key={group} className="screenshot-editor-tool-group" role="group" aria-label={group}>
      {items.map(({ tool: value, label, shortcut, icon: Icon }) =>
        <Tooltip key={value} label={`${label} (${shortcut})`} side="bottom"><Button size="sm" aria-label={label} disabled={disabled} aria-pressed={tool === value} onClick={() => choose(value)}><Icon aria-hidden="true" size={20} /></Button></Tooltip>)}
    </div>)}
    <div className="screenshot-editor-tool-group" role="group" aria-label="Color palette">
      <span className="screenshot-editor-current-color" aria-label="Current color" style={{ background: color }} />
      <div className="screenshot-editor-swatches">{annotationColors.map((value, index) => <Tooltip key={value} label={annotationColorNames[index]} side="bottom">
        <Button size="sm" aria-label={`Color ${annotationColorNames[index]}`} aria-pressed={color === value} disabled={disabled} onClick={() => restyle({ color: value })}><span className="screenshot-editor-swatch" style={{ background: value }} /></Button>
      </Tooltip>)}</div>
    </div>
    <div className="screenshot-editor-tool-group" role="group" aria-label="Stroke width">{annotationWidths.map(value => <Tooltip key={value} label={`Stroke ${value}`} side="bottom">
      <Button size="sm" aria-label={`Stroke ${value}`} aria-pressed={width === value} disabled={disabled} onClick={() => restyle({ width: value })}><IconLine aria-hidden="true" size={20} stroke={value / 2} /></Button>
    </Tooltip>)}</div>
  </div>
})
