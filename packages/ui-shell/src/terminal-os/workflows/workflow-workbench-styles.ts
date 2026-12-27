// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Workflow canvas rules, including styles from @xyflow/react 12.10.2. They load with the Workbench, in the shell’s Workflow style slot.
import { responsibleStyles } from "../responsible-styles.js"

export const workflowWorkbenchStyles = `.terminal-os .react-flow {
  direction: ltr;

  --xy-edge-stroke-default: var(--line);
  --xy-edge-stroke-width-default: 1;
  --xy-edge-stroke-selected-default: var(--muted);

  --xy-connectionline-stroke-default: var(--line);
  --xy-connectionline-stroke-width-default: 1;

  --xy-attribution-background-color-default: color-mix(in srgb, var(--panel) 50%, transparent);

  --xy-minimap-background-color-default: var(--paper);
  --xy-minimap-mask-background-color-default: color-mix(in srgb, var(--paper) 60%, transparent);
  --xy-minimap-mask-stroke-color-default: transparent;
  --xy-minimap-mask-stroke-width-default: 1;
  --xy-minimap-node-background-color-default: var(--accent-soft);
  --xy-minimap-node-stroke-color-default: transparent;
  --xy-minimap-node-stroke-width-default: 2;

  --xy-background-color-default: transparent;
  --xy-background-pattern-dots-color-default: var(--muted);
  --xy-background-pattern-lines-color-default: var(--line);
  --xy-background-pattern-cross-color-default: var(--line);
  background-color: var(--xy-background-color, var(--xy-background-color-default));
  --xy-node-color-default: inherit;
  --xy-node-border-default: var(--rule);
  --xy-node-background-color-default: var(--panel);
  --xy-node-group-background-color-default: color-mix(in srgb, var(--paper) 25%, transparent);
  --xy-node-boxshadow-hover-default: 0 var(--size-1) var(--size-4) var(--size-1) color-mix(in srgb, var(--ink) 8%, transparent);
  --xy-node-boxshadow-selected-default: 0 0 0 calc(var(--px) * 0.5) var(--ink);
  --xy-node-border-radius-default: calc(var(--px) * 3);

  --xy-handle-background-color-default: var(--ink);
  --xy-handle-border-color-default: var(--panel);

  --xy-selection-background-color-default: color-mix(in srgb, var(--accent) 8%, transparent);
  --xy-selection-border-default: var(--size-1) dotted color-mix(in srgb, var(--accent) 80%, transparent);

  --xy-controls-button-background-color-default: var(--panel);
  --xy-controls-button-background-color-hover-default: var(--surface-hover);
  --xy-controls-button-color-default: inherit;
  --xy-controls-button-color-hover-default: inherit;
  --xy-controls-button-border-color-default: var(--line);
  --xy-controls-box-shadow-default: 0 0 var(--size-2) var(--size-1) color-mix(in srgb, var(--ink) 8%, transparent);

  --xy-edge-label-background-color-default: var(--panel);
  --xy-edge-label-color-default: inherit;
  --xy-resize-background-color-default: var(--accent);
}
.terminal-os .react-flow.dark {
  --xy-edge-stroke-default: var(--line);
  --xy-edge-stroke-width-default: 1;
  --xy-edge-stroke-selected-default: var(--muted);

  --xy-connectionline-stroke-default: var(--line);
  --xy-connectionline-stroke-width-default: 1;

  --xy-attribution-background-color-default: color-mix(in srgb, var(--muted) 25%, transparent);

  --xy-minimap-background-color-default: var(--paper);
  --xy-minimap-mask-background-color-default: color-mix(in srgb, var(--paper) 60%, transparent);
  --xy-minimap-mask-stroke-color-default: transparent;
  --xy-minimap-mask-stroke-width-default: 1;
  --xy-minimap-node-background-color-default: var(--accent-soft);
  --xy-minimap-node-stroke-color-default: transparent;
  --xy-minimap-node-stroke-width-default: 2;

  --xy-background-color-default: var(--desktop);
  --xy-background-pattern-dots-color-default: var(--muted);
  --xy-background-pattern-lines-color-default: var(--line);
  --xy-background-pattern-cross-color-default: var(--line);
  --xy-node-color-default: var(--ink);
  --xy-node-border-default: var(--rule);
  --xy-node-background-color-default: var(--panel);
  --xy-node-group-background-color-default: color-mix(in srgb, var(--paper) 25%, transparent);
  --xy-node-boxshadow-hover-default: 0 var(--size-1) var(--size-4) var(--size-1) color-mix(in srgb, var(--ink) 8%, transparent);
  --xy-node-boxshadow-selected-default: 0 0 0 calc(var(--px) * 0.5) var(--muted);

  --xy-handle-background-color-default: var(--muted);
  --xy-handle-border-color-default: var(--panel);

  --xy-selection-background-color-default: color-mix(in srgb, var(--accent) 8%, transparent);
  --xy-selection-border-default: var(--size-1) dotted color-mix(in srgb, var(--accent) 80%, transparent);

  --xy-controls-button-background-color-default: var(--panel);
  --xy-controls-button-background-color-hover-default: var(--surface-hover);
  --xy-controls-button-color-default: var(--ink);
  --xy-controls-button-color-hover-default: var(--ink);
  --xy-controls-button-border-color-default: var(--line);
  --xy-controls-box-shadow-default: 0 0 var(--size-2) var(--size-1) color-mix(in srgb, var(--ink) 8%, transparent);

  --xy-edge-label-background-color-default: var(--panel);
  --xy-edge-label-color-default: var(--ink);
}
@keyframes dashdraw {
  from {
    stroke-dashoffset: 10;
  }
}
.terminal-os .workflow-workbench {
  display: grid;
  width: 100%;
  height: 100%;
  min-width: 0;
  min-height: 0;
  grid-template-rows: auto minmax(0, 1fr) auto;
  overflow: hidden;
  background: var(--desktop);
  color: var(--ink);
  container-type: inline-size;
}
.terminal-os .workflow-node-schema-picker > summary {
  width: 100%;
  justify-content: space-between !important;
  list-style: none;
}
.terminal-os .workflow-node-schema-picker > summary::-webkit-details-marker {
  display: none;
}
.terminal-os .workflow-node-schema-picker > summary > span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-node-schema-picker > .agent-option-choices {
  margin-top: var(--density-pad-block);
  padding: var(--density-pad-block);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--desktop);
}
.terminal-os .workflow-node-schema-picker .agent-option-choice {
  width: 100%;
}
.terminal-os .workflow-endpoint-field {
  display: grid;
  min-width: 0;
  gap: var(--density-pad-block);
  margin: var(--density-gap) 0;
}
.terminal-os .workflow-endpoint-field > span, .terminal-os .workflow-endpoint-advanced > summary {
  color: var(--muted);
}
.terminal-os .workflow-endpoint-inline {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: var(--density-gap);
}
.terminal-os .workflow-endpoint-weekdays {
  display: flex;
  flex-wrap: wrap;
  gap: var(--density-pad-block);
  margin: var(--density-gap) 0;
}
.terminal-os .workflow-endpoint-weekdays button[aria-pressed="true"] {
  background: var(--surface-selected);
}
.terminal-os .workflow-endpoint-record {
  margin: var(--density-gap) 0;
  padding: var(--density-gap);
  border-radius: var(--density-radius);
  background: var(--desktop);
}
.terminal-os .workflow-endpoint-record > span {
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-endpoint-record > header {
  display: flex;
  justify-content: space-between;
  gap: var(--density-pad-block);
}
.terminal-os .workflow-endpoint-record p, .terminal-os .workflow-endpoint-settings .workflow-settings-muted, .terminal-os .workflow-endpoint-settings [data-endpoint-schedule-preview] {
  line-height: 1.5;
  overflow-wrap: anywhere;
}
.terminal-os .workflow-endpoint-advanced {
  margin-top: calc(var(--density-gap) * 1.5);
}
.terminal-os .workflow-endpoint-advanced > summary {
  min-height: var(--density-row-compact);
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-code-page footer button:not(.button-inverted), .terminal-os .workflow-trigger-row button:not(.button-inverted) {
  min-height: var(--density-row);
  padding: var(--density-pad-block) calc(var(--density-pad-inline) + var(--density-pad-block));
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 86%, var(--ink));
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  font-weight: 500;
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-code-page footer button:not(.button-inverted):hover:not(:disabled), .terminal-os .workflow-trigger-row button:not(.button-inverted):hover:not(:disabled) {
  background: var(--surface-hover);
}
.terminal-os .workflow-code-page footer button:not(.button-inverted):disabled, .terminal-os .workflow-trigger-row button:not(.button-inverted):disabled {
  background: color-mix(in srgb, var(--ink) 4%, transparent);
  color: color-mix(in srgb, var(--muted) 74%, var(--panel));
  opacity: 1;
  cursor: var(--cursor-default);
}
.terminal-os .workflow-code-page footer button:nth-child(3) {
  margin-left: auto;
}
.terminal-os .workflow-run-card, .terminal-os .workflow-live-card {
  padding: calc(var(--density-gap) * 2);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
}
.terminal-os .workflow-run-card > header, .terminal-os .workflow-live-card > header, .terminal-os .workflow-trigger-row, .terminal-os .workflow-code-page footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
}
.terminal-os .workflow-run-card > header > span, .terminal-os .workflow-live-card > header > span, .terminal-os .workflow-trigger-row > span:first-child {
  display: flex;
  min-width: 0;
  flex-direction: column;
}
.terminal-os .workflow-run-card strong, .terminal-os .workflow-live-card strong, .terminal-os .workflow-trigger-row strong {
  font-weight: 600;
}
.terminal-os .workflow-run-card small, .terminal-os .workflow-live-card small, .terminal-os .workflow-trigger-row small {
  font-weight: 400;
}
.terminal-os .workflow-run-card small, .terminal-os .workflow-live-card small, .terminal-os .workflow-trigger-row small, .terminal-os .workflow-run-card time {
  color: var(--muted);
}
.terminal-os .workflow-run-card p, .terminal-os .workflow-live-card p {
  margin: var(--density-gap) 0;
  color: var(--muted);
}
.terminal-os .workflow-live-card {
  max-width: calc(var(--workflow-settings-width) * 3.2);
  margin-top: calc(var(--density-gap) + var(--density-pad-block));
}
.terminal-os .workflow-trigger-row {
  min-height: calc(var(--density-row) + var(--density-gap) * 2);
  padding: var(--density-gap) 0;
  border-top: var(--rule);
}
.terminal-os .workflow-trigger-row > span:last-child {
  display: flex;
  gap: var(--density-gap);
}
.terminal-os .workflow-trigger-row button:last-child:not(:first-child):hover:not(:disabled) {
  color: var(--danger);
  border-color: color-mix(in srgb, var(--danger) 42%, var(--line));
}
.terminal-os .react-flow__background {
  background-color: var(--xy-background-color-props, var(--xy-background-color, var(--xy-background-color-default)));
  pointer-events: none;
  z-index: -1;
}
.terminal-os .react-flow__container {
  position: absolute;
  width: 100%;
  height: 100%;
  top: 0;
  left: 0;
}
.terminal-os .react-flow__pane {
  z-index: 1;
}
.terminal-os .react-flow__pane.draggable {
    cursor: var(--cursor-grab);
  }
.terminal-os .react-flow__pane.dragging {
    cursor: var(--cursor-grabbing);
  }
.terminal-os .react-flow__pane.selection {
    cursor: var(--cursor-pointer);
  }
.terminal-os .react-flow__viewport {
  transform-origin: 0 0;
  z-index: 2;
  pointer-events: none;
}
.terminal-os .react-flow__renderer {
  z-index: 4;
}
.terminal-os .react-flow__selection {
  z-index: 6;
}
.terminal-os .react-flow__nodesselection-rect:focus, .terminal-os .react-flow__nodesselection-rect:focus-visible {
  outline: none;
}
.terminal-os .react-flow__edge-path {
  stroke: var(--xy-edge-stroke, var(--xy-edge-stroke-default));
  stroke-width: var(--xy-edge-stroke-width, var(--xy-edge-stroke-width-default));
  fill: none;
}
.terminal-os .react-flow__connection-path {
  stroke: var(--xy-connectionline-stroke, var(--xy-connectionline-stroke-default));
  stroke-width: var(--xy-connectionline-stroke-width, var(--xy-connectionline-stroke-width-default));
  fill: none;
}
.terminal-os .react-flow .react-flow__edges {
  position: absolute;
}
.terminal-os .react-flow .react-flow__edges svg {
    overflow: visible;
    position: absolute;
    pointer-events: none;
  }
.terminal-os .react-flow__edge {
  pointer-events: visibleStroke;
}
.terminal-os .react-flow__edge.selectable {
    cursor: var(--cursor-pointer);
  }
.terminal-os .react-flow__edge.animated path {
    stroke-dasharray: 5;
    animation: dashdraw calc(var(--ms) * 500) linear infinite;
  }
.terminal-os .react-flow__edge.animated path.react-flow__edge-interaction {
    stroke-dasharray: none;
    animation: none;
  }
.terminal-os .react-flow__edge.inactive {
    pointer-events: none;
  }
.terminal-os .react-flow__edge.selected, .terminal-os .react-flow__edge:focus, .terminal-os .react-flow__edge:focus-visible {
    outline: none;
  }
.terminal-os .react-flow__edge.selected .react-flow__edge-path, .terminal-os .react-flow__edge.selectable:focus .react-flow__edge-path, .terminal-os .react-flow__edge.selectable:focus-visible .react-flow__edge-path {
    stroke: var(--xy-edge-stroke-selected, var(--xy-edge-stroke-selected-default));
  }
.terminal-os .react-flow__edge-textwrapper {
    pointer-events: all;
  }
.terminal-os .react-flow__edge .react-flow__edge-text {
    pointer-events: none;
    -webkit-user-select: none;
       -moz-user-select: none;
            user-select: none;
  }
.terminal-os .react-flow__arrowhead polyline {
  stroke: var(--xy-edge-stroke, var(--xy-edge-stroke-default));
}
.terminal-os .react-flow__arrowhead polyline.arrowclosed {
  fill: var(--xy-edge-stroke, var(--xy-edge-stroke-default));
}
.terminal-os .react-flow__connection {
  pointer-events: none;
}
.terminal-os .react-flow__connection .animated {
    stroke-dasharray: 5;
    animation: dashdraw calc(var(--ms) * 500) linear infinite;
  }
.terminal-os svg.react-flow__connectionline {
  z-index: 1001;
  overflow: visible;
  position: absolute;
}
.terminal-os .react-flow__nodes {
  pointer-events: none;
  transform-origin: 0 0;
}
.terminal-os .react-flow__node {
  position: absolute;
  -webkit-user-select: none;
     -moz-user-select: none;
          user-select: none;
  pointer-events: all;
  transform-origin: 0 0;
  box-sizing: border-box;
  cursor: var(--cursor-default);
}
.terminal-os .react-flow__node.selectable {
    cursor: var(--cursor-pointer);
  }
.terminal-os .react-flow__node.draggable {
    cursor: var(--cursor-grab);
    pointer-events: all;
  }
.terminal-os .react-flow__node.draggable.dragging {
      cursor: var(--cursor-grabbing);
    }
.terminal-os .react-flow__nodesselection {
  z-index: 3;
  transform-origin: left top;
  pointer-events: none;
}
.terminal-os .react-flow__nodesselection-rect {
    position: absolute;
    pointer-events: all;
    cursor: var(--cursor-grab);
  }
.terminal-os .react-flow__handle {
  position: absolute;
  pointer-events: none;
  min-width: var(--size-5);
  min-height: var(--size-5);
  width: var(--size-6);
  height: var(--size-6);
  background-color: var(--xy-handle-background-color, var(--xy-handle-background-color-default));
  border: var(--line-1) solid var(--xy-handle-border-color, var(--xy-handle-border-color-default));
  border-radius: 100%;
}
.terminal-os .react-flow__handle.connectingfrom {
    pointer-events: all;
  }
.terminal-os .react-flow__handle.connectionindicator {
    pointer-events: all;
    cursor: crosshair;
  }
.terminal-os .react-flow__handle-bottom {
    top: auto;
    left: 50%;
    bottom: 0;
    transform: translate(-50%, 50%);
  }
.terminal-os .react-flow__handle-top {
    top: 0;
    left: 50%;
    transform: translate(-50%, -50%);
  }
.terminal-os .react-flow__handle-left {
    top: 50%;
    left: 0;
    transform: translate(-50%, -50%);
  }
.terminal-os .react-flow__handle-right {
    top: 50%;
    right: 0;
    transform: translate(50%, -50%);
  }
.terminal-os .react-flow__edgeupdater {
  cursor: move;
  pointer-events: all;
}
.terminal-os .react-flow__pane.selection .react-flow__panel {
  pointer-events: none;
}
.terminal-os .react-flow__panel {
  position: absolute;
  z-index: 5;
  margin: calc(var(--px) * 15);
}
.terminal-os .react-flow__panel.top {
    top: 0;
  }
.terminal-os .react-flow__panel.bottom {
    bottom: 0;
  }
.terminal-os .react-flow__panel.top.center, .terminal-os .react-flow__panel.bottom.center {
      left: 50%;
      transform: translateX(-15px) translateX(-50%);
    }
.terminal-os .react-flow__panel.left {
    left: 0;
  }
.terminal-os .react-flow__panel.right {
    right: 0;
  }
.terminal-os .react-flow__panel.left.center, .terminal-os .react-flow__panel.right.center {
      top: 50%;
      transform: translateY(-15px) translateY(-50%);
    }
.terminal-os .react-flow__attribution {
  background: var(--xy-attribution-background-color, var(--xy-attribution-background-color-default));
  padding: var(--size-2) var(--size-3);
  margin: 0;
}
.terminal-os .react-flow__attribution a {
    text-decoration: none;
    color: var(--muted);
  }
.terminal-os .react-flow__edgelabel-renderer {
  position: absolute;
  width: 100%;
  height: 100%;
  pointer-events: none;
  -webkit-user-select: none;
     -moz-user-select: none;
          user-select: none;
  left: 0;
  top: 0;
}
.terminal-os .react-flow__viewport-portal {
  position: absolute;
  width: 100%;
  height: 100%;
  left: 0;
  top: 0;
  -webkit-user-select: none;
     -moz-user-select: none;
          user-select: none;
}
.terminal-os .react-flow__minimap {
  background: var(
    --xy-minimap-background-color-props,
    var(--xy-minimap-background-color, var(--xy-minimap-background-color-default))
  );
}
.terminal-os .react-flow__minimap-svg {
    display: block;
  }
.terminal-os .react-flow__minimap-mask {
    fill: var(
      --xy-minimap-mask-background-color-props,
      var(--xy-minimap-mask-background-color, var(--xy-minimap-mask-background-color-default))
    );
    stroke: var(
      --xy-minimap-mask-stroke-color-props,
      var(--xy-minimap-mask-stroke-color, var(--xy-minimap-mask-stroke-color-default))
    );
    stroke-width: var(
      --xy-minimap-mask-stroke-width-props,
      var(--xy-minimap-mask-stroke-width, var(--xy-minimap-mask-stroke-width-default))
    );
  }
.terminal-os .react-flow__minimap-node {
    fill: var(
      --xy-minimap-node-background-color-props,
      var(--xy-minimap-node-background-color, var(--xy-minimap-node-background-color-default))
    );
    stroke: var(
      --xy-minimap-node-stroke-color-props,
      var(--xy-minimap-node-stroke-color, var(--xy-minimap-node-stroke-color-default))
    );
    stroke-width: var(
      --xy-minimap-node-stroke-width-props,
      var(--xy-minimap-node-stroke-width, var(--xy-minimap-node-stroke-width-default))
    );
  }
.terminal-os .react-flow__background-pattern.dots {
    fill: var(
      --xy-background-pattern-color-props,
      var(--xy-background-pattern-color, var(--xy-background-pattern-dots-color-default))
    );
  }
.terminal-os .react-flow__background-pattern.lines {
    stroke: var(
      --xy-background-pattern-color-props,
      var(--xy-background-pattern-color, var(--xy-background-pattern-lines-color-default))
    );
  }
.terminal-os .react-flow__background-pattern.cross {
    stroke: var(
      --xy-background-pattern-color-props,
      var(--xy-background-pattern-color, var(--xy-background-pattern-cross-color-default))
    );
  }
.terminal-os .react-flow__controls {
  display: flex;
  flex-direction: column;
  box-shadow: var(--xy-controls-box-shadow, var(--xy-controls-box-shadow-default));
}
.terminal-os .react-flow__controls.horizontal {
    flex-direction: row;
  }
.terminal-os .react-flow__controls-button {
    display: flex;
    justify-content: center;
    align-items: center;
    height: var(--size-26);
    width: var(--size-26);
    padding: var(--size-4);
    border: none;
    background: var(--xy-controls-button-background-color, var(--xy-controls-button-background-color-default));
    border-bottom: var(--line-1) solid
      var(
        --xy-controls-button-border-color-props,
        var(--xy-controls-button-border-color, var(--xy-controls-button-border-color-default))
      );
    color: var(
      --xy-controls-button-color-props,
      var(--xy-controls-button-color, var(--xy-controls-button-color-default))
    );
    cursor: var(--cursor-pointer);
    -webkit-user-select: none;
       -moz-user-select: none;
            user-select: none;
  }
.terminal-os .react-flow__controls-button svg {
      width: 100%;
      max-width: var(--size-12);
      max-height: var(--size-12);
      fill: currentColor;
    }
.terminal-os .react-flow__edge.updating .react-flow__edge-path {
      stroke: var(--muted);
    }
.terminal-os .react-flow__node.selectable:focus, .terminal-os .react-flow__node.selectable:focus-visible {
    outline: none;
  }
.terminal-os .react-flow__node-input, .terminal-os .react-flow__node-default, .terminal-os .react-flow__node-output, .terminal-os .react-flow__node-group {
  padding: var(--size-10);
  border-radius: var(--xy-node-border-radius, var(--xy-node-border-radius-default));
  width: calc(var(--px) * 150);
  color: var(--xy-node-color, var(--xy-node-color-default));
  text-align: center;
  border: var(--xy-node-border, var(--xy-node-border-default));
  background-color: var(--xy-node-background-color, var(--xy-node-background-color-default));
}
.terminal-os .react-flow__node-input.selectable:hover, .terminal-os .react-flow__node-default.selectable:hover, .terminal-os .react-flow__node-output.selectable:hover, .terminal-os .react-flow__node-group.selectable:hover {
      box-shadow: var(--xy-node-boxshadow-hover, var(--xy-node-boxshadow-hover-default));
    }
.terminal-os .react-flow__node-input.selectable.selected, .terminal-os .react-flow__node-input.selectable:focus, .terminal-os .react-flow__node-input.selectable:focus-visible, .terminal-os .react-flow__node-default.selectable.selected, .terminal-os .react-flow__node-default.selectable:focus, .terminal-os .react-flow__node-default.selectable:focus-visible, .terminal-os .react-flow__node-output.selectable.selected, .terminal-os .react-flow__node-output.selectable:focus, .terminal-os .react-flow__node-output.selectable:focus-visible, .terminal-os .react-flow__node-group.selectable.selected, .terminal-os .react-flow__node-group.selectable:focus, .terminal-os .react-flow__node-group.selectable:focus-visible {
      box-shadow: var(--xy-node-boxshadow-selected, var(--xy-node-boxshadow-selected-default));
    }
.terminal-os .react-flow__node-group {
  background-color: var(--xy-node-group-background-color, var(--xy-node-group-background-color-default));
}
.terminal-os .react-flow__nodesselection-rect, .terminal-os .react-flow__selection {
  background: var(--xy-selection-background-color, var(--xy-selection-background-color-default));
  border: var(--xy-selection-border, var(--xy-selection-border-default));
}
.terminal-os .react-flow__nodesselection-rect:focus, .terminal-os .react-flow__nodesselection-rect:focus-visible, .terminal-os .react-flow__selection:focus, .terminal-os .react-flow__selection:focus-visible {
    outline: none;
  }
.terminal-os .react-flow__controls-button:hover {
      background: var(
        --xy-controls-button-background-color-hover-props,
        var(--xy-controls-button-background-color-hover, var(--xy-controls-button-background-color-hover-default))
      );
      color: var(
        --xy-controls-button-color-hover-props,
        var(--xy-controls-button-color-hover, var(--xy-controls-button-color-hover-default))
      );
    }
.terminal-os .react-flow__controls-button:disabled {
      pointer-events: none;
    }
.terminal-os .react-flow__controls-button:disabled svg {
        fill-opacity: 0.4;
      }
.terminal-os .react-flow__controls-button:last-child {
    border-bottom: none;
  }
.terminal-os .react-flow__controls.horizontal .react-flow__controls-button {
    border-bottom: none;
    border-right: var(--line-1) solid
      var(
        --xy-controls-button-border-color-props,
        var(--xy-controls-button-border-color, var(--xy-controls-button-border-color-default))
      );
  }
.terminal-os .react-flow__controls.horizontal .react-flow__controls-button:last-child {
    border-right: none;
  }
.terminal-os .react-flow__resize-control {
  position: absolute;
}
.terminal-os .react-flow__resize-control.left, .terminal-os .react-flow__resize-control.right {
  cursor: ew-resize;
}
.terminal-os .react-flow__resize-control.top, .terminal-os .react-flow__resize-control.bottom {
  cursor: var(--cursor-ns-resize);
}
.terminal-os .react-flow__resize-control.top.left, .terminal-os .react-flow__resize-control.bottom.right {
  cursor: nwse-resize;
}
.terminal-os .react-flow__resize-control.bottom.left, .terminal-os .react-flow__resize-control.top.right {
  cursor: nesw-resize;
}
.terminal-os .react-flow__resize-control.handle {
  width: var(--size-5);
  height: var(--size-5);
  border: var(--line-1) solid var(--panel);
  border-radius: calc(var(--px) * 1);
  background-color: var(--xy-resize-background-color, var(--xy-resize-background-color-default));
  translate: -50% -50%;
}
.terminal-os .react-flow__resize-control.handle.left {
  left: 0;
  top: 50%;
}
.terminal-os .react-flow__resize-control.handle.right {
  left: 100%;
  top: 50%;
}
.terminal-os .react-flow__resize-control.handle.top {
  left: 50%;
  top: 0;
}
.terminal-os .react-flow__resize-control.handle.bottom {
  left: 50%;
  top: 100%;
}
.terminal-os .react-flow__resize-control.handle.top.left {
  left: 0;
}
.terminal-os .react-flow__resize-control.handle.bottom.left {
  left: 0;
}
.terminal-os .react-flow__resize-control.handle.top.right {
  left: 100%;
}
.terminal-os .react-flow__resize-control.handle.bottom.right {
  left: 100%;
}
.terminal-os .react-flow__resize-control.line {
  border-color: var(--xy-resize-background-color, var(--xy-resize-background-color-default));
  border-width: 0;
  border-style: solid;
}
.terminal-os .react-flow__resize-control.line.left, .terminal-os .react-flow__resize-control.line.right {
  width: var(--size-1);
  transform: translate(-50%, 0);
  top: 0;
  height: 100%;
}
.terminal-os .react-flow__resize-control.line.left {
  left: 0;
  border-left-width: var(--line-1);
}
.terminal-os .react-flow__resize-control.line.right {
  left: 100%;
  border-right-width: var(--line-1);
}
.terminal-os .react-flow__resize-control.line.top, .terminal-os .react-flow__resize-control.line.bottom {
  height: var(--size-1);
  transform: translate(0, -50%);
  left: 0;
  width: 100%;
}
.terminal-os .react-flow__resize-control.line.top {
  top: 0;
  border-top-width: var(--line-1);
}
.terminal-os .react-flow__resize-control.line.bottom {
  border-bottom-width: var(--line-1);
  top: 100%;
}
.terminal-os .react-flow__edge-textbg {
  fill: var(--xy-edge-label-background-color, var(--xy-edge-label-background-color-default));
}
.terminal-os .react-flow__edge-text {
  fill: var(--xy-edge-label-color, var(--xy-edge-label-color-default));
}
.terminal-os .workflow-stage {
  display: block;
  grid-template-rows: none;
  position: relative;
  min-height: 100%;
  overflow: hidden;
  background: var(--desktop);
}
.terminal-os .workflow-stage svg.connections {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  pointer-events: none;
}
.terminal-os .workflow-stage .connections path {
  fill: none;
  stroke: color-mix(in srgb, var(--accent) 70%, var(--muted));
  stroke-width: 1.5;
  stroke-dasharray: 5 4;
}
.terminal-os .workflow-command-bar {
  display: flex;
  min-width: 0;
  min-height: var(--top-h);
  align-items: center;
  justify-content: space-between;
  gap: var(--density-gap);
  padding: var(--density-pad-block) var(--density-pad-inline);
  border-bottom: var(--rule);
  background: var(--chrome);
}
.terminal-os .workflow-command-bar nav, .terminal-os .workflow-run-controls {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: var(--density-pad-block);
}
.terminal-os .workflow-view-overflow {
  position: relative;
  display: none;
  flex: 0 0 auto;
}
.terminal-os .workflow-view-overflow-trigger {
  display: grid;
  width: var(--density-row-compact);
  height: var(--density-row-compact);
  padding: 0;
  place-items: center;
  border: var(--rule) !important;
  border-radius: var(--density-radius);
  color: var(--muted) !important;
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-view-overflow-trigger:hover, .terminal-os .workflow-view-overflow-trigger.active {
  background: var(--surface-selected);
  color: var(--ink) !important;
}
.terminal-os .workflow-view-overflow-trigger .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .workflow-view-menu {
  top: calc(100% + var(--tooltip-offset));
  right: auto;
  left: 0;
  width: calc(var(--px) * 144);
}
.terminal-os .workflow-view-menu[hidden] {
  display: none;
}
.terminal-os .workflow-view-menu .agent-option-choice {
  width: 100%;
}
.terminal-os .workflow-command-bar nav button {
  min-height: calc(var(--density-row-compact) - var(--density-pad-block) / 2);
  padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline);
  border: var(--rule);
  border-color: transparent;
  border-radius: var(--density-radius);
  color: var(--muted);
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-command-bar nav button:hover {
  background: var(--surface-hover);
  color: var(--ink);
}
.terminal-os .workflow-command-bar nav button.active {
  border-color: var(--line);
  background: var(--surface-selected);
  color: var(--ink);
  font-weight: 600;
}
.terminal-os .workflow-run-controls > button {
  display: inline-flex;
  width: var(--density-row-compact);
  height: var(--density-row-compact);
  align-items: center;
  justify-content: center;
  padding: 0;
  border: var(--rule);
  border-radius: var(--density-radius);
  color: var(--muted);
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-run-controls > button:hover:not(:disabled) {
  background: var(--surface-hover);
  color: var(--ink);
}
.terminal-os .workflow-run-controls > button:disabled {
  opacity: .42;
  cursor: var(--cursor-default);
}
.terminal-os .workflow-run-controls svg {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
@container (max-width: 312px) {
  .terminal-os .workflow-command-bar .workflow-view-tabs {
    display: none;
  }

  .terminal-os .workflow-view-overflow {
    display: block;
  }
}
.terminal-os .workflow-run-status {
  display: inline-flex;
  align-items: center;
  gap: var(--density-pad-block);
  margin-right: var(--density-pad-block);
  color: var(--muted);
}
.terminal-os .workflow-run-status > span, .terminal-os .workflow-node-state {
  width: var(--size-6);
  height: var(--size-6);
  border-radius: 50%;
  background: var(--muted);
}
.terminal-os .workflow-run-status.running > span, .terminal-os .workflow-node-state.working {
  background: var(--status-idle);
}
.terminal-os .workflow-run-status.paused > span {
  background: var(--accent);
}
.terminal-os .workflow-workbench-content, .terminal-os .workflow-canvas-shell, .terminal-os .workflow-surface-page {
  min-width: 0;
  min-height: 0;
}
.terminal-os .workflow-canvas-shell {
  position: relative;
  display: block;
  height: 100%;
  overflow: hidden;
}
.terminal-os .workflow-react-flow {
  position: absolute;
  inset: 0;
}
.terminal-os .workflow-react-flow .react-flow {
  color: var(--ink);
  font-family: var(--ui-font);
}
.terminal-os .workflow-react-flow .react-flow__pane {
  cursor: var(--cursor-grab);
}
.terminal-os .workflow-react-flow .react-flow__pane:active {
  cursor: var(--cursor-grabbing);
}
.terminal-os .workflow-react-flow .react-flow__edge-path {
  stroke: color-mix(in srgb, var(--muted) 80%, transparent);
}
.terminal-os .workflow-react-flow .react-flow__edge.selected .react-flow__edge-path, .terminal-os .workflow-react-flow .react-flow__edge:focus .react-flow__edge-path {
  stroke: var(--accent);
}
.terminal-os .workflow-react-flow .react-flow__edge-text {
  fill: var(--muted);
  font-weight: 400;
}
.terminal-os .workflow-react-flow .react-flow__controls {
  overflow: hidden;
  border: var(--rule);
  border-radius: var(--density-radius);
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .workflow-react-flow .react-flow__controls-button {
  width: var(--density-row-compact);
  height: var(--density-row-compact);
  border: 0;
  border-bottom: var(--rule);
  background: var(--panel);
  color: var(--muted);
  fill: currentColor;
}
.terminal-os .workflow-react-flow .react-flow__controls-button:last-child {
  border-bottom: 0;
}
.terminal-os .workflow-react-flow .react-flow__controls-button:hover {
  background: var(--surface-hover);
  color: var(--ink);
}
.terminal-os .workflow-react-flow .react-flow__handle {
  width: var(--size-9);
  height: var(--size-9);
  border: calc(var(--px) * 1.5) solid color-mix(in srgb, var(--line) 70%, var(--ink));
  background: var(--panel);
}
.terminal-os .wf-canvas-panel {
  margin: calc(var(--density-gap) + var(--density-pad-block) / 2);
}
.terminal-os .wf-canvas-panel button {
  display: inline-flex;
  width: var(--density-row);
  height: var(--density-row);
  align-items: center;
  justify-content: center;
  padding: 0;
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  box-shadow: var(--window-shadow) !important;
  cursor: var(--cursor-pointer);
  font: inherit;
}
.terminal-os .wf-canvas-panel button:hover {
  background: var(--surface-hover);
}
.terminal-os .workflow-member-picker {
  position: absolute;
  z-index: var(--z-dropdown);
  top: calc(var(--density-row) + var(--density-gap) * 2);
  left: calc(var(--density-gap) + var(--density-pad-block) / 2);
  display: grid;
  gap: calc(var(--density-pad-block) / 2);
  width: var(--workflow-settings-width);
  max-height: calc(var(--workflow-settings-width) * 1.1);
  overflow-y: auto;
  padding: var(--density-pad-block);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .workflow-member-picker > button {
  display: flex;
  align-items: center;
  gap: var(--density-gap);
  width: 100%;
  min-height: var(--density-row);
  padding: var(--density-pad-block) var(--density-pad-inline);
  border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2);
  color: var(--ink);
}
.terminal-os .workflow-member-picker > button > .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
  color: var(--muted);
}
.terminal-os .workflow-member-picker > button > small {
  margin-left: auto;
  color: var(--muted);
}
.terminal-os .wf-agent-node {
  display: grid;
  width: 100%;
  height: 100%;
  min-width: calc(var(--px) * 160);
  min-height: calc(var(--px) * 96);
  grid-template-rows: minmax(0, 1fr) auto;
  overflow: hidden;
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
}
.terminal-os .react-flow__node.selected .wf-agent-node, .terminal-os .react-flow__node-agent.selected .wf-agent-node {
  border-color: var(--accent);
  outline: calc(var(--density-pad-block) / 2) solid color-mix(in srgb, var(--accent) 55%, transparent);
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .wf-agent-main {
  position: relative;
  display: grid;
  min-width: 0;
  grid-template-columns: minmax(0, 1fr) auto;
  grid-template-rows: auto auto;
  align-content: center;
  gap: var(--density-pad-block) var(--density-gap);
  padding: calc(var(--density-gap) + var(--density-pad-block) / 2) calc(var(--density-gap) * 1.5);
}
.terminal-os .wf-agent-main > span {
  min-width: 0;
  overflow: hidden;
  font-weight: 400;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .wf-agent-name {
  color: var(--ink);
  font-weight: 600;
}
.terminal-os .wf-agent-provider, .terminal-os .wf-agent-detail {
  color: var(--muted);
}
.terminal-os .wf-agent-detail {
  grid-column: 1 / -1;
}
.terminal-os .wf-agent-state {
  position: absolute;
  top: var(--size-10);
  right: var(--size-10);
  width: var(--size-6);
  height: var(--size-6);
  border-radius: 50%;
  background: var(--muted);
}
.terminal-os .wf-agent-state.working {
  background: var(--status-idle);
}
.terminal-os .wf-agent-extensions {
  display: flex;
  min-height: calc(var(--px) * 29);
  align-items: center;
  gap: var(--size-8);
  padding: var(--size-4) var(--size-7) var(--size-4) var(--size-10);
  border-top: var(--rule);
  color: var(--muted);
}
.terminal-os .wf-agent-extensions span, .terminal-os .wf-agent-extensions button {
  font-weight: 400;
}
.terminal-os .wf-agent-extension-labels {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .wf-agent-extension-labels span + span {
  margin-left: var(--size-8);
}
.terminal-os .wf-agent-extensions button {
  display: grid;
  place-items: center;
  flex: 0 0 auto;
  width: calc(var(--density-row-compact) - var(--density-pad-block));
  height: calc(var(--density-row-compact) - var(--density-pad-block));
  margin-left: auto;
  padding: 0;
  border: var(--rule);
  border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2);
  background: transparent;
  color: var(--muted);
}
.terminal-os .wf-agent-extensions button:hover {
  background: var(--surface-hover);
  color: var(--ink);
}
.terminal-os .wf-agent-extensions button[data-extensions-active="true"] {
  border-radius: var(--density-radius);
  background: var(--surface-selected);
}
.terminal-os .wf-port-node {
  position: relative;
  display: flex;
  min-width: calc(var(--px) * 152);
  min-height: calc(var(--px) * 54);
  align-items: stretch;
  overflow: visible;
  border: var(--line-1) solid color-mix(in srgb, var(--accent) 68%, var(--line));
  background: color-mix(in srgb, var(--accent-soft) 28%, var(--desktop));
  color: var(--ink);
}
.terminal-os .wf-port-node.entry {
  border-radius: calc(var(--px) * 26) var(--radius-7) var(--radius-7) calc(var(--px) * 26);
}
.terminal-os .wf-port-node.entry .wf-port-kind {
  border-radius: calc(var(--density-row) - var(--density-pad-block) - calc(var(--px) * 1)) 0 0 calc(var(--density-row) - var(--density-pad-block) - calc(var(--px) * 1));
}
.terminal-os .wf-port-node.exit {
  border-radius: var(--radius-7) calc(var(--px) * 26) calc(var(--px) * 26) var(--radius-7);
}
.terminal-os .wf-port-node.exit .wf-port-kind {
  border-radius: 0 calc(var(--density-row) - var(--density-pad-block) - calc(var(--px) * 1)) calc(var(--density-row) - var(--density-pad-block) - calc(var(--px) * 1)) 0;
}
.terminal-os .wf-port-kind {
  display: flex;
  width: calc(var(--px) * 42);
  align-items: center;
  justify-content: center;
  border-right: var(--rule);
  background: color-mix(in srgb, var(--accent-soft) 62%, transparent);
  color: var(--accent);
  font-weight: 600;
  letter-spacing: .05em;
}
.terminal-os .wf-port-node.exit .wf-port-kind {
  order: 2;
  border-right: 0;
  border-left: var(--rule);
}
.terminal-os .wf-port-copy {
  display: grid;
  min-width: 0;
  align-content: center;
  gap: calc(var(--density-pad-block) / 2);
  padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block) / 2);
}
.terminal-os .wf-port-copy span {
  overflow: hidden;
  font-weight: 400;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .wf-port-copy span:first-child {
  font-weight: 600;
}
.terminal-os .wf-port-copy span:last-child {
  color: var(--muted);
}
.terminal-os .workflow-workbench .workflow-stage {
  width: 100%;
  height: 100%;
  min-height: 0;
  background-color: var(--desktop);
  background-image: radial-gradient(circle, color-mix(in srgb, var(--muted) 22%, transparent) calc(var(--px) * 0.7), transparent calc(var(--px) * 0.8));
  background-size: var(--size-18) var(--size-18);
}
.terminal-os .workflow-flow-lines {
  position: absolute;
  inset: 0;
  width: 100%;
  height: 100%;
  pointer-events: none;
}
.terminal-os .workflow-flow-lines path {
  fill: none;
  stroke: color-mix(in srgb, var(--muted) 72%, transparent);
  stroke-width: 1.3;
  stroke-dasharray: 4 3;
}
.terminal-os .workflow-flow-edge-hit {
  position: absolute;
  z-index: 4;
  top: 54%;
  left: 27%;
  width: var(--size-14);
  height: var(--size-14);
  padding: 0;
  transform: translate(-50%, -50%);
  border: var(--rule);
  border-radius: 50%;
  background: var(--panel);
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-flow-edge-hit::after {
  position: absolute;
  inset: var(--size-4);
  border-radius: 50%;
  background: var(--accent);
  content: "";
}
.terminal-os .workflow-canvas-node {
  position: absolute;
  z-index: 3;
  display: flex;
  width: calc(var(--px) * 120);
  min-height: calc(var(--px) * 58);
  flex-direction: column;
  align-items: flex-start;
  gap: var(--size-2);
  padding: var(--size-8) var(--size-9);
  transform: translate(-50%, -50%);
  border: var(--rule);
  border-radius: var(--radius-7);
  background: var(--panel);
  color: var(--ink);
  text-align: left;
}
.terminal-os .workflow-canvas-node:hover, .terminal-os .workflow-canvas-node:focus-visible {
  border-color: color-mix(in srgb, var(--accent) 70%, var(--line));
}
.terminal-os .workflow-canvas-node strong, .terminal-os .workflow-canvas-node span, .terminal-os .workflow-canvas-node small {
  max-width: 100%;
  overflow: hidden;
  font-weight: 400;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-canvas-node strong {
  font-weight: 600;
}
.terminal-os .workflow-canvas-node small, .terminal-os .workflow-canvas-node span {
  color: var(--muted);
}
.terminal-os .workflow-agent-node .workflow-node-state {
  position: absolute;
  top: var(--size-8);
  right: var(--size-8);
}
.terminal-os .workflow-endpoint-node {
  top: 50%;
  left: max(calc(var(--px) * 60), 11%);
  min-height: var(--size-48);
  border-style: dashed;
}
.terminal-os .workflow-exit-node {
  top: 50%;
  left: min(calc(100% - calc(var(--px) * 60)), 89%);
  min-height: var(--size-48);
  background: color-mix(in srgb, var(--panel) 84%, var(--surface-selected));
}
.terminal-os .workflow-canvas-settings, .terminal-os .workflow-canvas-add {
  position: absolute;
  z-index: 5;
  display: inline-flex;
  width: var(--density-row);
  height: var(--density-row);
  align-items: center;
  justify-content: center;
  padding: 0;
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  box-shadow: var(--window-shadow) !important;
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-canvas-settings:hover {
  background: var(--surface-hover);
}
.terminal-os .workflow-canvas-settings {
  top: calc(var(--density-gap) + var(--density-pad-block) / 2);
  right: calc(var(--density-gap) + var(--density-pad-block) / 2);
}
.terminal-os .workflow-canvas-add {
  top: calc(var(--density-gap) + var(--density-pad-block) / 2);
  left: calc(var(--density-gap) + var(--density-pad-block) / 2);
}
.terminal-os .workflow-canvas-settings .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .workflow-canvas-settings svg, .terminal-os .workflow-canvas-add svg {
  width: calc(var(--px) * 15);
  height: calc(var(--px) * 15);
}
.terminal-os .workflow-canvas-controls {
  position: absolute;
  z-index: 5;
  bottom: calc(var(--density-gap) + var(--density-pad-block) / 2);
  left: calc(var(--density-gap) + var(--density-pad-block) / 2);
  display: grid;
  overflow: hidden;
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  box-shadow: var(--window-shadow) !important;
}
.terminal-os .workflow-canvas-controls button {
  display: inline-flex;
  width: var(--density-row-compact);
  height: var(--density-row-compact);
  align-items: center;
  justify-content: center;
  padding: 0;
  border-bottom: var(--rule);
  color: var(--muted);
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-canvas-controls button:hover {
  background: var(--surface-hover);
  color: var(--ink);
}
.terminal-os .workflow-canvas-controls button:last-child {
  border-bottom: 0;
}
.terminal-os .workflow-canvas-controls svg {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .workflow-canvas-shell[data-has-inspector="true"] > .workflow-react-flow { width: auto; right: min(var(--workflow-settings-width), 45%); }
.terminal-os .workflow-settings-tabs {
  position: sticky;
  z-index: 2;
  top: 0;
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 1fr));
  gap: calc(var(--density-pad-block) / 2);
  margin-bottom: var(--density-gap);
  padding: calc(var(--density-pad-block) / 2);
  border-radius: var(--density-radius);
  background: color-mix(in srgb, var(--ink) 6%, var(--paper));
}
.terminal-os .workflow-inspector-body > .workflow-settings > .workflow-settings-tabs {
  isolation: isolate;
  top: calc(var(--density-gap) * -1.5);
  margin: calc(var(--density-gap) * -1.5) calc(var(--density-gap) * -1.5) var(--density-gap);
  padding: calc(var(--density-gap) * 1.5 + var(--density-pad-block) / 2) calc(var(--density-gap) * 1.5 + var(--density-pad-block) / 2) calc(var(--density-pad-block) / 2);
  border-radius: 0;
  background: var(--paper);
}
.terminal-os .workflow-inspector-body > .workflow-settings > .workflow-settings-tabs::before {
  content: "";
  position: absolute;
  z-index: calc(var(--z-raised) * -1);
  inset: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 1.5) 0;
  border-radius: var(--density-radius);
  background: color-mix(in srgb, var(--ink) 6%, var(--paper));
  pointer-events: none;
}
.terminal-os .workflow-settings-tabs button {
  display: flex;
  min-width: 0;
  min-height: calc(var(--density-row-compact) - var(--density-pad-block));
  align-items: center;
  justify-content: center;
  padding: calc(var(--density-pad-block) / 2) var(--density-pad-inline);
  border: var(--rule);
  border-color: transparent;
  border-radius: calc(var(--density-radius) - var(--density-pad-block) / 2);
  color: var(--muted);
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-settings-tabs button:hover {
  color: var(--ink);
}
.terminal-os .workflow-settings-tabs button.active {
  border-color: var(--line);
  background: var(--panel);
  color: var(--ink);
  font-weight: 500;
}
.terminal-os .workflow-settings-tabs button span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-settings-prompt {
  display: grid;
  justify-items: stretch;
}
.terminal-os .workflow-settings-prompt .workflow-inspector-text {
  margin: var(--size-7) 0 var(--size-6);
}
.terminal-os .workflow-settings-prompt textarea {
  min-width: 0;
  min-height: calc(var(--px) * 96);
  max-height: calc(var(--px) * 240);
  line-height: 1.5;
}
.terminal-os .workflow-settings-prompt > button {
  justify-self: end;
}
.terminal-os .workflow-queue-create {
  display: grid;
  grid-template-columns: minmax(0, 1fr) calc(var(--px) * 54) auto;
  gap: var(--size-6);
  margin: var(--size-7) 0;
}
.terminal-os .workflow-queue-list {
  display: grid;
  gap: var(--density-gap);
}
.terminal-os .workflow-queue-row, .terminal-os .workflow-publication {
  min-width: 0;
  padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block) / 2);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: color-mix(in srgb, var(--desktop) 55%, var(--panel));
}
.terminal-os .workflow-queue-row {
  display: block;
}
.terminal-os .workflow-queue-row input:not([type="checkbox"]) {
  background: var(--paper);
  font-variant-numeric: tabular-nums;
}
.terminal-os .workflow-queue-fields {
  display: grid;
  grid-template-columns: minmax(0, 1fr) calc(var(--px) * 54);
  gap: var(--density-gap);
}
.terminal-os .workflow-queue-controls {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--density-pad-block) var(--density-gap);
  margin-top: var(--density-gap);
}
.terminal-os .workflow-queue-controls > span {
  display: flex;
  gap: var(--density-pad-block);
}
.terminal-os .workflow-settings-actions .nav-row {
  width: 100%;
  min-height: var(--density-row);
}
.terminal-os .workflow-settings-actions .nav-row span {
  min-width: 0;
  text-align: left;
}
.terminal-os .workflow-publication {
  margin-top: var(--density-gap);
}
.terminal-os .workflow-publication > header {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--density-pad-block);
}
.terminal-os .workflow-publication > header span {
  color: var(--ink);
  font-weight: 600;
}
.terminal-os .workflow-publication > header small {
  color: var(--muted);
}
.terminal-os .workflow-publication > header span, .terminal-os .workflow-publication > header small {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-node-flags, .terminal-os .workflow-node-schema, .terminal-os .workflow-node-delete {
  margin-top: calc(var(--density-gap) * 2);
  padding-top: calc(var(--density-gap) + var(--density-pad-block));
  border-top: var(--rule);
}
.terminal-os .workflow-node-schema > header {
  margin-bottom: var(--size-5);
  color: var(--muted);
}
.terminal-os .workflow-node-schema > .workflow-settings-tabs {
  position: static;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  padding: var(--size-4) 0;
}
.terminal-os .workflow-node-schema-option {
  display: flex;
  min-width: 0;
  align-items: center;
  gap: var(--size-5);
}
.terminal-os .workflow-node-schema-option > .agent-option-choice {
  flex: 1 1 0;
  min-width: 0;
}
.terminal-os .workflow-node-schema-option > .pane-action {
  flex: 0 0 auto;
}
.terminal-os .workflow-node-schema-test, .terminal-os .workflow-node-traces > header {
  display: flex;
  min-width: 0;
  align-items: center;
  justify-content: space-between;
  gap: var(--size-7);
  margin: var(--size-8) 0;
  color: var(--muted);
}
.terminal-os .workflow-node-settings .workflow-inspector-text textarea, .terminal-os .workflow-exit-settings .workflow-inspector-text textarea, .terminal-os .workflow-edge-settings .workflow-inspector-text textarea {
  min-width: 0;
  width: 100%;
  max-height: calc(var(--px) * 280);
  line-height: 1.5;
}
.terminal-os .workflow-exit-settings > p, .terminal-os .workflow-exit-output {
  margin-top: var(--size-14);
  line-height: 1.5;
}
.terminal-os .workflow-exit-output > header {
  color: var(--muted);
}
.terminal-os .workflow-exit-output pre[data-empty="true"] {
  color: var(--muted);
}
.terminal-os .workflow-edge-policy {
  display: grid;
  gap: var(--size-5);
  margin-top: var(--size-14);
}
.terminal-os .workflow-edge-policy > span, .terminal-os .workflow-edge-turn-schema > span {
  color: var(--muted);
}
.terminal-os .workflow-edge-history {
  margin-top: calc(var(--density-gap) * 2);
  line-height: 1.5;
}
.terminal-os .workflow-edge-history > header {
  color: var(--muted);
  font-weight: 500;
}
.terminal-os .workflow-edge-history > header, .terminal-os .workflow-edge-turn > header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: var(--density-pad-block);
}
.terminal-os .workflow-edge-turn > header small {
  color: var(--muted);
  font-variant-numeric: tabular-nums;
}
.terminal-os .workflow-edge-turn {
  margin-top: var(--density-gap);
  padding: var(--density-gap) calc(var(--density-gap) + var(--density-pad-block) / 2);
  border: var(--rule);
  border-radius: var(--density-radius);
  background: color-mix(in srgb, var(--desktop) 55%, var(--panel));
}
.terminal-os .workflow-edge-turn-schema {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  gap: var(--size-8);
  margin-top: var(--size-6);
}
.terminal-os .workflow-edge-turn-schema code, .terminal-os .workflow-edge-warning, .terminal-os .workflow-edge-turn pre {
  overflow-wrap: anywhere;
}
.terminal-os .workflow-edge-warning, .terminal-os .workflow-edge-turn [data-validation="warning"] {
  color: var(--danger);
}
.terminal-os .workflow-extensions-preview-note {
  margin-top: var(--size-14);
  line-height: 1.5;
}
.terminal-os .workflow-node-delete p {
  color: var(--muted);
  line-height: 1.5;
}
.terminal-os .workflow-node-traces > header > span:first-child {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ink);
}
.terminal-os .workflow-node-transcript article {
  margin: var(--size-12) 0;
  padding: var(--size-8);
  border-radius: var(--density-radius);
  background: var(--desktop);
}
.terminal-os .workflow-node-transcript p {
  margin: var(--size-5) 0;
  line-height: 1.5;
  overflow-wrap: anywhere;
}
.terminal-os .workflow-node-trace-config {
  display: flex;
  flex-wrap: wrap;
  gap: var(--size-5) var(--size-8);
  padding: var(--size-5) 0;
  color: var(--muted);
}
.terminal-os .workflow-node-trace-status {
  flex: 0 0 auto;
}
.terminal-os .workflow-node-file-input {
  display: none;
}
.terminal-os .workflow-node-attachments {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--density-pad-block);
  color: var(--muted);
}
.terminal-os .workflow-node-attachments > span {
  display: inline-flex;
  align-items: center;
  gap: var(--density-pad-block);
}
.terminal-os .workflow-node-attachments .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .workflow-endpoint-settings .workflow-node-schema-picker summary > span, .terminal-os .workflow-endpoint-settings .agent-option-choice > span {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-endpoint-settings .workflow-node-schema-picker > .agent-option-choices {
  max-height: calc(var(--px) * 180);
  overflow: auto;
}
.terminal-os .workflow-endpoint-settings .agent-option-choice {
  display: flex;
  min-width: 0;
}
.terminal-os .workflow-endpoint-settings textarea {
  width: 100%;
  min-width: 0;
  max-height: calc(var(--px) * 240);
  line-height: 1.5;
}
.terminal-os .workflow-endpoint-automation {
  margin-top: calc(var(--density-gap) * 2);
  padding-top: var(--density-gap);
  border-top: var(--rule);
}
.terminal-os .workflow-endpoint-automation > .workflow-settings-tabs {
  position: static;
  padding-bottom: 0;
}
.terminal-os .workflow-endpoint-help {
  display: inline-flex;
  align-items: center;
  gap: var(--density-pad-block);
}
.terminal-os .workflow-endpoint-help .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .workflow-endpoint-services {
  display: grid;
  gap: var(--density-gap);
}
.terminal-os .workflow-endpoint-services > button {
  display: grid !important;
  grid-template-columns: minmax(0, 1fr) auto;
  justify-items: start;
  text-align: left;
}
.terminal-os .workflow-endpoint-services small {
  grid-row: 2;
  font: inherit;
  color: var(--muted);
}
.terminal-os .workflow-endpoint-services .icon {
  grid-column: 2;
  grid-row: 1 / 3;
}
.terminal-os .workflow-endpoint-settings [hidden] {
  display: none !important;
}
.terminal-os .workflow-endpoint-events span {
  min-width: 0;
  overflow-wrap: anywhere;
}
.terminal-os .workflow-endpoint-preview-note {
  margin-top: var(--size-14);
}
.terminal-os .workflow-endpoint-settings button[data-danger="true"] {
  color: var(--danger);
}
@container workflow-settings (max-width: 230px) {
  .terminal-os .workflow-queue-create {
    grid-template-columns: minmax(0, 1fr) var(--size-48);
  }
  .terminal-os .workflow-queue-create > button {
    grid-column: 1 / -1;
    justify-self: end;
  }
  .terminal-os .workflow-public-traces > header {
    align-items: start;
    flex-direction: column;
    gap: var(--size-3);
  }
}
.terminal-os .workflow-surface-page {
  height: 100%;
  padding: var(--size-12);
  overflow: auto;
  background: var(--desktop);
}
.terminal-os .workflow-surface-page > header small, .terminal-os .workflow-surface-page > header h3 {
  display: block;
  margin: 0;
  font-weight: 400;
}
.terminal-os .workflow-surface-page > header small {
  color: var(--muted);
  text-transform: uppercase;
}
.terminal-os .workflow-surface-page > header h3 {
  margin-top: var(--size-2);
}
.terminal-os .workflow-run-list {
  display: grid;
  gap: calc(var(--density-gap) + var(--density-pad-block));
  max-width: calc(var(--workflow-settings-width) * 3.2);
  margin-top: calc(var(--density-gap) + var(--density-pad-block));
}
.terminal-os .workflow-run-card.marked {
  border-color: color-mix(in srgb, var(--accent) 52%, var(--line));
  outline: calc(var(--density-pad-block) / 4) solid color-mix(in srgb, var(--accent) 22%, transparent);
}
.terminal-os .workflow-run-card dl, .terminal-os .workflow-code-facts {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: var(--density-gap) calc(var(--density-gap) * 2);
  margin: var(--density-gap) 0;
}
.terminal-os .workflow-run-card dl > div, .terminal-os .workflow-code-facts > div {
  display: grid;
  gap: calc(var(--density-pad-block) / 2);
}
.terminal-os .workflow-run-card dt, .terminal-os .workflow-code-facts dt {
  color: var(--muted);
  text-transform: uppercase;
}
.terminal-os .workflow-run-card dd, .terminal-os .workflow-code-facts dd {
  margin: 0;
  font-variant-numeric: tabular-nums;
}
.terminal-os .workflow-run-card pre, .terminal-os .workflow-code-page > pre {
  margin: var(--density-gap) 0 0;
  padding: var(--density-pad-inline) calc(var(--density-gap) + var(--density-pad-block));
  overflow: auto;
  border: var(--rule);
  border-color: color-mix(in srgb, var(--line) 65%, transparent);
  border-radius: var(--density-radius);
  background: color-mix(in srgb, var(--desktop) 70%, var(--panel));
  color: var(--ink);
  font-family: "SFMono-Regular", Consolas, monospace;
  line-height: 1.5;
  white-space: pre-wrap;
}
.terminal-os .workflow-code-page {
  display: flex;
  flex-direction: column;
  gap: var(--density-gap);
  padding: calc(var(--density-gap) * 2) calc(var(--density-gap) * 3);
  box-sizing: border-box;
}
.terminal-os .workflow-code-facts {
  margin-top: var(--density-pad-block);
  padding-bottom: var(--density-gap);
  border-bottom: var(--rule);
}
.terminal-os .workflow-code-page > pre {
  flex: 1 1 auto;
  min-height: calc(var(--px) * 220);
  max-height: none;
  padding: calc(var(--density-gap) * 2);
  border-radius: var(--density-radius);
  background: var(--panel);
  line-height: 1.55;
  white-space: pre;
}
.terminal-os .workflow-code-page footer {
  flex: 0 0 auto;
  justify-content: flex-start;
  margin-top: var(--density-pad-block);
  flex-wrap: wrap;
}
.terminal-os .workflow-console {
  min-height: var(--density-row);
  border-top: var(--rule);
  background: var(--chrome);
}
.terminal-os .workflow-console-toggle {
  display: grid;
  width: 100%;
  height: var(--density-row);
  grid-template-columns: var(--nav-compact-icon-size) auto auto 1fr;
  align-items: center;
  gap: var(--density-gap);
  padding: 0 var(--density-pad-inline);
  color: color-mix(in srgb, var(--ink) 74%, var(--muted));
  text-align: left;
}
.terminal-os .workflow-console-toggle svg {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .workflow-console-toggle small {
  padding: 0 var(--density-pad-inline);
  border: var(--rule);
  border-radius: var(--radius-999);
  font-variant-numeric: tabular-nums;
}
.terminal-os .workflow-console-chevron {
  justify-self: end;
}
.terminal-os .workflow-console-body {
  display: block;
  height: calc(var(--density-row) * 5 + var(--density-gap));
  min-height: 0;
  overflow: auto;
  border-top: var(--rule);
  background: var(--panel);
  color: var(--ink);
  font-family: "SFMono-Regular", Consolas, monospace;
}
.terminal-os .workflow-console-body > header, .terminal-os .workflow-console-row {
  display: grid;
  min-height: var(--density-row-compact);
  grid-template-columns: 11ch 18ch 12ch minmax(0, 1fr);
  align-items: center;
  gap: calc(var(--density-gap) * 2);
  padding: var(--density-pad-block) var(--density-pad-inline);
  border-bottom: var(--rule);
  border-bottom-color: color-mix(in srgb, var(--line) 55%, transparent);
  color: var(--ink);
  font-variant-numeric: tabular-nums;
}
.terminal-os .workflow-console-body > header {
  display: flex;
  justify-content: space-between;
  color: var(--muted);
  text-transform: uppercase;
}
.terminal-os .workflow-console-row span {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.terminal-os .workflow-console-row span:first-child, .terminal-os .workflow-console-row span:nth-child(2) {
  color: var(--muted);
}
@media (max-width: 760px) {

  .terminal-os .workflow-run-status {
    display: none;
  }

  .terminal-os .workflow-command-bar nav button {
    padding-inline: var(--size-5);
  }

  .terminal-os .workflow-run-card dl, .terminal-os .workflow-code-facts {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@container (max-width: 520px) {

  .terminal-os .workflow-run-status {
    display: none;
  }

  .terminal-os .workflow-command-bar nav button {
    padding-inline: var(--size-5);
  }

  .terminal-os .workflow-canvas-node {
    width: calc(var(--px) * 78);
  }

  .terminal-os .workflow-endpoint-node {
    left: calc(var(--px) * 40);
  }

  .terminal-os .workflow-exit-node {
    left: calc(100% - calc(var(--px) * 40));
  }
}
.terminal-os .workflow-shell {
  grid-template-columns: min(var(--inner-panel-width, var(--workflow-panel-w)), calc(100% - calc(var(--px) * 120))) minmax(0, 1fr);
}
.terminal-os .workflow-stage-empty {
  display: grid;
  place-items: center;
  background-color: var(--desktop);
}
.terminal-os .workflow-canvas-add {
  position: absolute;
  z-index: 2;
  top: calc(var(--density-gap) + var(--density-pad-block) / 2);
  left: calc(var(--density-gap) + var(--density-pad-block) / 2);
  display: grid;
  width: var(--density-row);
  height: var(--density-row);
  padding: 0;
  place-items: center;
  border: var(--rule);
  border-radius: var(--density-radius);
  background: var(--panel);
  color: var(--ink);
  box-shadow: var(--window-shadow) !important;
  cursor: var(--cursor-pointer);
}
.terminal-os .workflow-canvas-add:hover {
  background: var(--surface-hover);
}
.terminal-os .workflow-canvas-add .icon {
  width: var(--nav-compact-icon-size);
  height: var(--nav-compact-icon-size);
}
.terminal-os .room-workflow-triggers {
  color: color-mix(in srgb, var(--ink) 68%, var(--muted));
}
.terminal-os .window-card.room-menu-open {
  z-index: 12;
}
@media (max-width: 760px) {
  .terminal-os .workflow-command-bar {
    min-height: calc(var(--density-row) + var(--density-gap));
    padding: var(--density-pad-block) var(--density-gap);
    gap: var(--density-pad-block);
  }
  .terminal-os .workflow-command-bar nav button {
    min-height: var(--density-row-compact);
    padding: var(--density-pad-block) var(--density-pad-inline);
  }
  .terminal-os .workflow-run-controls > button,
  .terminal-os .workflow-view-overflow-trigger {
    width: var(--density-row-compact);
    height: var(--density-row-compact);
  }
  .terminal-os .workflow-surface-page {
    padding: calc(var(--density-gap) * 1.5) calc(var(--density-gap) * 2);
  }
  .terminal-os .workflow-run-card,
  .terminal-os .workflow-live-card {
    padding: calc(var(--density-gap) * 1.75);
  }
  .terminal-os .workflow-run-card > header {
    flex-wrap: wrap;
    align-items: flex-start;
    gap: var(--density-pad-block) var(--density-gap);
  }
  .terminal-os .workflow-run-card time {
    white-space: nowrap;
    flex-shrink: 0;
  }
  .terminal-os .workflow-run-card p {
    overflow-wrap: anywhere;
    line-height: 1.45;
  }
  .terminal-os .workflow-run-card dl {
    grid-template-columns: repeat(2, minmax(0, 1fr));
    padding-top: var(--density-gap);
    border-top: var(--rule);
  }
  .terminal-os .workflow-run-card dl > div {
    min-width: 0;
  }
  .terminal-os .workflow-run-card dd {
    overflow-wrap: anywhere;
  }
  .terminal-os .workflow-run-card pre {
    max-height: calc(var(--px) * 256);
    overflow-wrap: anywhere;
  }
  .terminal-os .workflow-console-row {
    grid-template-columns: auto minmax(0, 1fr);
    gap: calc(var(--density-pad-block) / 2) var(--density-gap);
  }
  .terminal-os .workflow-console-row span:nth-child(4) {
    grid-column: 1 / -1;
    white-space: normal;
    overflow-wrap: anywhere;
  }
}
@media (max-width: 700px) {
  .terminal-os .workflow-canvas-add {
    width: var(--touch-target);
    height: var(--touch-target);
    min-width: var(--touch-target);
    min-height: var(--touch-target);
  }
  .terminal-os .workflow-code-page footer,
  .terminal-os .workflow-trigger-row,
  .terminal-os .workflow-trigger-row > span:last-child {
    flex-wrap: wrap;
  }
  .terminal-os .workflow-code-page footer button:nth-child(3) {
    margin-left: 0;
  }
  .terminal-os :is(.workflow-code-page footer, .workflow-trigger-row) :is(button.button-secondary.button-compact.button-compact, button.button-inverted.button-compact.button-compact, button.button-danger.button-compact.button-compact, button:not(.button-inverted)),
  .terminal-os .workflow-endpoint-weekdays button.button-secondary.button-compact.button-compact,
  .terminal-os .workflow-node-schema-picker > summary.button-secondary.button-secondary,
  .terminal-os .workflow-node-schema-picker .agent-option-choice {
    height: auto;
    min-height: var(--touch-target);
    box-sizing: border-box;
  }
  .terminal-os .workflow-endpoint-weekdays button.button-secondary.button-compact.button-compact {
    min-width: var(--touch-target);
  }
  .terminal-os .workflow-endpoint-advanced > summary {
    display: flex;
    align-items: center;
    min-height: var(--touch-target);
  }
  .terminal-os .workflow-node-schema-option .pane-action {
    width: var(--touch-target);
    height: var(--touch-target);
    min-width: var(--touch-target);
    min-height: var(--touch-target);
  }
}
` + responsibleStyles
