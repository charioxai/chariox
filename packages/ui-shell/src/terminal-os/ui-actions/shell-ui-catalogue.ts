// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell actions an agent may run, exactly as the kernel declares them (chariox `apps/kernel/src/runtime/ui_surface/shell-ui-actions.json`).
// The kernel refuses a registration that differs from its copy; `shell-ui-catalogue.test.ts` keeps the two the same.
export const shellUiDeclarations = [
  {
    "name": "app.open",
    "description": "Open any built-in Chariox app or service (desktop, apps, room, machines, workflows, files, vault, terminal, notifications, browser, settings, phone, messages, contacts, store) or any installed Chariox App (by display name, app id, or installation id, such as Mail or GitHub) and bring its window forward on desktop or phone. The Vault opens locked. machine is an optional kernel id or name when the same App is installed on several machines.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "app": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "query": {
          "type": "string",
          "maxLength": 200
        }
      },
      "required": [
        "app"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "app.open_installed",
    "description": "Open an App installed on a machine (Camera, Mail, Todo, ...) or bring its window forward, as its tile in the Apps launcher does. app is the App's name or id as the launcher lists it; machine is a kernel id or name, the current machine if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "app": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "app"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.open",
    "description": "Open a Room, or bring its window forward, at one of its agents if named. room and agent are an id or a name; machine is a kernel id or name, the current machine if absent. With at_sequence and text (words of that line) it shows that line of the agent's conversation, as a search hit in the agents panel does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "at_sequence": {
          "type": "integer",
          "minimum": 0
        },
        "text": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "room"
      ],
      "dependencies": {
        "at_sequence": [
          "agent",
          "text"
        ],
        "text": [
          "at_sequence"
        ]
      },
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.star",
    "description": "Star or unstar a Room, as its star in the agents panel does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "starred": {
          "type": "boolean"
        }
      },
      "required": [
        "room",
        "starred"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "project.open",
    "description": "Open a Project window, as its header in the agents panel does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "project": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "project"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "project.pin",
    "description": "Pin a Project to the Desktop or take it off, as its star does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "project": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "pinned": {
          "type": "boolean"
        }
      },
      "required": [
        "project",
        "pinned"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.focus",
    "description": "Focus a window of the current Desk by the id ui_state lists.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "window"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.close",
    "description": "Close a window by the id ui_state lists. With force true, closes a multi-tab window without waiting for the confirmation dialog.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "force": {
          "type": "boolean"
        }
      },
      "required": [
        "window"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.minimize",
    "description": "Minimize a window by the id ui_state lists.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "window"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.maximize",
    "description": "Maximize a window, or restore it when it is maximized.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "window"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.move",
    "description": "Move a window earlier or later in its Desk tiling.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "direction": {
          "type": "string",
          "enum": [
            "earlier",
            "later"
          ]
        }
      },
      "required": [
        "window",
        "direction"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "desk.switch",
    "description": "Show a Desk by the id ui_state lists.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "desk": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "desk"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "desk.add",
    "description": "Add a new empty Desk and show it.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "dock.keep",
    "description": "Keep an app in the dock.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "app": {
          "type": "string",
          "enum": [
            "desktop",
            "apps",
            "room",
            "machines",
            "workflows",
            "files",
            "vault",
            "terminal",
            "notifications",
            "browser",
            "settings"
          ]
        }
      },
      "required": [
        "app"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "dock.remove",
    "description": "Remove an app from the dock; its open windows stay.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "app": {
          "type": "string",
          "enum": [
            "desktop",
            "apps",
            "room",
            "machines",
            "workflows",
            "files",
            "vault",
            "terminal",
            "notifications",
            "browser",
            "settings"
          ]
        }
      },
      "required": [
        "app"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "dock.hide",
    "description": "Hide the dock or show it again.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "hidden": {
          "type": "boolean"
        }
      },
      "required": [
        "hidden"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.open",
    "description": "Open or close the agents panel.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "open": {
          "type": "boolean"
        }
      },
      "required": [
        "open"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.pin",
    "description": "Pin the agents panel or unpin it.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "pinned": {
          "type": "boolean"
        }
      },
      "required": [
        "pinned"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.width",
    "description": "Make the agents panel compact or expanded.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "width": {
          "type": "string",
          "enum": [
            "compact",
            "expanded"
          ]
        }
      },
      "required": [
        "width"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.filter",
    "description": "Filter and group the agents panel. Machines, Projects and Rooms are ids or names; an empty or absent list is All. Absent fields stay as they are.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machines": {
          "type": "array",
          "items": {
            "type": "string",
            "minLength": 1,
            "maxLength": 200
          },
          "maxItems": 64
        },
        "projects": {
          "type": "array",
          "items": {
            "type": "string",
            "minLength": 1,
            "maxLength": 200
          },
          "maxItems": 64
        },
        "rooms": {
          "type": "array",
          "items": {
            "type": "string",
            "minLength": 1,
            "maxLength": 200
          },
          "maxItems": 64
        },
        "group": {
          "type": "string",
          "enum": [
            "status",
            "room",
            "project",
            "machine"
          ]
        },
        "clear": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.search",
    "description": "Search the agents panel; an empty query clears the search.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "query": {
          "type": "string",
          "maxLength": 200
        }
      },
      "required": [
        "query"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.focus_previous",
    "description": "Focus the previous window of the current Desk, as the Previous window in Desk key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.focus_next",
    "description": "Focus the next window of the current Desk, as the Next window in Desk key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.float",
    "description": "Float a window over the tiling, or tile it again, as the Float or tile key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "floating": {
          "type": "boolean"
        }
      },
      "required": [
        "floating"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.float_move",
    "description": "Move a floating window one step, as the Move floating window keys do. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "direction": {
          "type": "string",
          "enum": [
            "left",
            "right",
            "up",
            "down"
          ]
        }
      },
      "required": [
        "direction"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.float_resize",
    "description": "Resize a floating window one step, as the Make floating window narrower, wider, shorter or taller keys do. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "change": {
          "type": "string",
          "enum": [
            "narrower",
            "wider",
            "shorter",
            "taller"
          ]
        }
      },
      "required": [
        "change"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.previous",
    "description": "Select the previous tab of a window, as the Previous tab in window key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.next",
    "description": "Select the next tab of a window, as the Next tab in window key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.close",
    "description": "Close a tab of a window (the selected tab when tab is omitted), as the tab's close button or key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.to_previous_window",
    "description": "Move the selected tab of a window into the previous window, as the Move tab to the previous window key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.to_next_window",
    "description": "Move the selected tab of a window into the next window, as the Move tab to the next window key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.detach",
    "description": "Move the selected tab of a window to a window of its own, as the Move tab to a window of its own key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "desk.previous",
    "description": "Show the previous Desk, as the Previous Desk key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "desk.next",
    "description": "Show the next Desk, as the Next Desk key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "desk.overview",
    "description": "Show the Desks overview, as the Desks key and the top bar's Desks button do.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "desk.remove",
    "description": "Remove a Desk by the id ui_state lists, with its windows, as Remove in the Desks overview does. The last Desk stays.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "desk": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "desk"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.view_previous",
    "description": "Select the previous view of a Room window, as the Previous view in Room key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.view_next",
    "description": "Select the next view of a Room window, as the Next view in Room key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.view_close",
    "description": "Close the selected view of a Room window, as the Close view key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.views_arrange",
    "description": "Arrange the views of a Room window, as the Arrange views key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.views_fullscreen",
    "description": "Show the secondary views of a Room window full screen, or return, as the Full screen for the secondary views key does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.pane_previous",
    "description": "Select the agent left of the selected one in the focused Room window, as the Previous agent in Room key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.pane_next",
    "description": "Select the agent right of the selected one in the focused Room window, as the Next agent in Room key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.pane_above",
    "description": "Select the pane above in a stack of the focused Room window, as the Focus the pane above key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.pane_below",
    "description": "Select the pane below in a stack of the focused Room window, as the Focus the pane below key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.column_width",
    "description": "Cycle the selected column's width in the focused Room window (1/3, 1/2, 2/3, Full), as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.column_left",
    "description": "Move the selected column left in the focused Room window, as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.column_right",
    "description": "Move the selected column right in the focused Room window, as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.stack_left",
    "description": "Stack the selected pane into the column on its left, or pull it out to the left, in the focused Room window, as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.stack_right",
    "description": "Stack the selected pane into the column on its right, or pull it out to the right, in the focused Room window, as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.pane_hide",
    "description": "Hide the selected agent's pane in the focused Room window, as its key does; the agent keeps running.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.agent_new",
    "description": "Create an agent in a pane right of the selected one in the focused Room window, as the Create an agent key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.overview",
    "description": "Show all agents of the focused Room window, or return to the canvas, as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.panes_fullscreen",
    "description": "Show the agent panes of the focused Room window full screen, or return, as its key does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.rename",
    "description": "Rename a Room, as Rename in its menu does. room is an id or a name; machine is a kernel id or name.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "name": {
          "type": "string",
          "minLength": 1,
          "maxLength": 120
        }
      },
      "required": [
        "room",
        "name"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.open",
    "description": "Open a workflow in its own window, as a workflow in a Room's menu does. workflow and room are an id or a name; machine is a kernel id or name.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "workflow": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "workflow"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.new",
    "description": "Start a new workflow: in the focused Room, or on an empty canvas where the person picks the Room, as New workflow does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "environment.open",
    "description": "Open a Project's Environment window, as Environment in the Project's menu does. project is an id or a name; machine is a kernel id or name.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "project": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "project"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "bar.fixed",
    "description": "Keep the top bar fixed, or let it collapse, as the Toggle fixed top bar key does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "fixed": {
          "type": "boolean"
        }
      },
      "required": [
        "fixed"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "headers.show",
    "description": "Show or hide the window, pane and view headers, as their key does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "shown": {
          "type": "boolean"
        }
      },
      "required": [
        "shown"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "shortcuts.open",
    "description": "Show the keyboard shortcuts, as the Keyboard shortcuts key and Settings do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "query": {
          "type": "string",
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "settings.open",
    "description": "Open Settings at a section on desktop or phone, as Settings and its section links do. machine (a kernel id or name) picks the machine for Accounts or device settings.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "section": {
          "type": "string",
          "enum": [
            "appearance",
            "machines",
            "lock",
            "updates",
            "apps",
            "accounts",
            "dictation",
            "archived",
            "extensions",
            "skills",
            "slices",
            "wifi",
            "mobile",
            "bluetooth",
            "sound",
            "display",
            "power",
            "about"
          ]
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "dock.reorder",
    "description": "Move an app kept in the dock to a place (0 is first), as dragging its tile does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "app": {
          "type": "string",
          "enum": [
            "desktop",
            "apps",
            "room",
            "machines",
            "workflows",
            "files",
            "vault",
            "terminal",
            "notifications",
            "browser",
            "settings"
          ]
        },
        "index": {
          "type": "integer",
          "minimum": 0,
          "maximum": 64
        }
      },
      "required": [
        "app",
        "index"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.group",
    "description": "Group the agents panel by status, Room, Project or machine, as its group choice does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "group": {
          "type": "string",
          "enum": [
            "status",
            "room",
            "project",
            "machine"
          ]
        }
      },
      "required": [
        "group"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "dock.show",
    "description": "Reveal or dismiss an auto-hidden dock over the content, as resting the pointer at the left edge does. shown defaults to true.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "shown": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.popout",
    "description": "Open a window in its own browser tab, as its Pop-out button does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "window.arrange_tabs",
    "description": "Arrange a multi-tab window's tabs into sub-windows, or back to a single tab (freeform), as Arrange tabs does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "preset": {
          "type": "string",
          "enum": [
            "freeform",
            "1-1",
            "1-2",
            "2-1",
            "2-2",
            "custom"
          ]
        },
        "left": {
          "type": "integer",
          "minimum": 1,
          "maximum": 4
        },
        "right": {
          "type": "integer",
          "minimum": 1,
          "maximum": 4
        },
        "tabs": {
          "type": "array",
          "items": {
            "type": "string",
            "minLength": 1,
            "maxLength": 200
          },
          "maxItems": 8
        }
      },
      "required": [
        "preset"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "tab.select",
    "description": "Select a tab in a window by its id or title (ui_state lists a window's tabs). window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "tab"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.new",
    "description": "Focus the prompt bar to start a new Room, as the New Room button and shortcut do.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "shell.fullscreen",
    "description": "Enter or exit full-screen mode for the Chariox window, as the top bar's Full screen button does. Toggles when fullscreen is omitted.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "fullscreen": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "shell.reload",
    "description": "Reload the Chariox page, as the Reload Chariox button does when a view fails to load.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "shortcuts.rebind",
    "description": "Change a keyboard shortcut's key binding, as the Shortcuts sheet does. action is the shortcut name (for example toggleDock); binding is the key chord (for example Alt+Shift+D).",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "minLength": 1,
          "maxLength": 100
        },
        "binding": {
          "type": "string",
          "minLength": 1,
          "maxLength": 100
        }
      },
      "required": [
        "action",
        "binding"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notice.dismiss",
    "description": "Dismiss the notice currently shown in the shell, as its Dismiss button does.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notice.download",
    "description": "Open a downloaded file or reveal it in its folder from the download notice, as its Open and Show in folder buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "enum": [
            "open",
            "reveal"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "owner_view.end",
    "description": "End an active owner-view screen share for an agent, as the End view button does. agent is the watcher's id or name (the only active watcher if absent).",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "panel.hidden",
    "description": "Expand or collapse the Hidden agents section in the agents panel, as its Hidden toggle does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "open": {
          "type": "boolean"
        }
      },
      "required": [
        "open"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.panel",
    "description": "Expand or collapse the Room's inner panel (or toggle it when collapsed is omitted), as its panel toggle button does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "collapsed": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.view_select",
    "description": "Focus a view inside a Room window (agents, workflows, collaborators, sub-agents, or an open view such as browser, terminal, files, vault, history, extensions, notifications, slices).",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "view": {
          "type": "string",
          "minLength": 1,
          "maxLength": 80
        }
      },
      "required": [
        "view"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.view_open",
    "description": "Open a view in a Room window, as the Room panel's Open menu does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "view": {
          "type": "string",
          "enum": [
            "browser",
            "terminal",
            "files",
            "vault",
            "history",
            "extensions",
            "notifications",
            "slices"
          ]
        }
      },
      "required": [
        "view"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.view_remove",
    "description": "Remove an opened view from a Room window, as its close button in the Room panel does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "view": {
          "type": "string",
          "enum": [
            "browser",
            "terminal",
            "files",
            "vault",
            "history",
            "extensions",
            "notifications",
            "slices"
          ]
        }
      },
      "required": [
        "view"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.app_open",
    "description": "Open an installed App's view window for a Room, as the Room panel's Open menu does. app is its installation id or display name.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "app": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "room",
        "app"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.agent_select",
    "description": "Focus an agent's pane inside a Room window, as clicking its row in the Room panel does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "agent"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.agent_hide",
    "description": "Hide or unhide an agent in a Room without interrupting its work, as the Room panel's Hide and Hidden menus do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "hidden": {
          "type": "boolean"
        }
      },
      "required": [
        "room",
        "agent",
        "hidden"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.carry",
    "description": "Carry the focused Room's selected agent across Desks or control the carried agent (start, toggle, collapse, maximize, return, stop).",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "start",
            "toggle",
            "collapse",
            "maximize",
            "return",
            "stop"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.setup_step",
    "description": "Retry or dismiss a failed Room setup step in the focused Room window, as its setup row button does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "retry",
            "dismiss"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.terminal",
    "description": "Open, select, close or retry a terminal tab inside a Room's Terminal view.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "new",
            "select",
            "close",
            "retry"
          ]
        },
        "terminal": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "force": {
          "type": "boolean"
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.retry",
    "description": "Retry reconnecting a Room whose connection was lost, as the Retry button in the agent pane does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.scroll",
    "description": "Scroll the focused agent pane to the latest output or the previous prompt, as its Jump to latest and Previous prompt buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "to": {
          "type": "string",
          "enum": [
            "latest",
            "previous_prompt"
          ]
        }
      },
      "required": [
        "to"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.continue",
    "description": "Continue a failed retryable turn in the focused agent pane, as the Continue button in the transcript does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.plan",
    "description": "Copy, save or implement the latest proposed plan card in the focused agent pane, as its Copy, Save and Implement buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "copy",
            "save",
            "implement"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.queue",
    "description": "Steer, edit or remove a queued prompt for an agent in a Room, as the queued-prompt row controls do. text is required when action is edit.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "prompt_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "steer",
            "cancel",
            "edit"
          ]
        },
        "text": {
          "type": "string",
          "minLength": 1,
          "maxLength": 16000
        }
      },
      "required": [
        "room",
        "agent",
        "prompt_id",
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.trigger",
    "description": "Enable, disable or delete an agent trigger in a Room, as the trigger row's Turn on/off and Delete buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "trigger_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "enable",
            "disable",
            "delete"
          ]
        }
      },
      "required": [
        "room",
        "trigger_id",
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.job",
    "description": "Show a queued or running Room process in Machines, run it on a remote VM, or stop it, as the process stripe buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "process_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "show_in_machines",
            "run_remotely",
            "stop"
          ]
        }
      },
      "required": [
        "room",
        "process_id",
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.run_action",
    "description": "Open, retry or acknowledge a workflow run stripe in a Room, as the workflow stripe's Open run, Retry and OK buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "workflow": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "open",
            "retry",
            "acknowledge"
          ]
        },
        "run_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "endpoint_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "prompt": {
          "type": "string",
          "maxLength": 4000
        }
      },
      "required": [
        "room",
        "workflow",
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.reparent",
    "description": "Move a sub-agent under another agent in its Room, or make it a Room agent of its own when parent is omitted.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "parent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "room",
        "agent"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.sub_agents",
    "description": "Open or close the sub-agents list dialog in the focused agent pane, as the sub-agents stripe does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "open": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "agent.wait_cancel",
    "description": "Cancel a waiting agent's wait (by task_id and started_at_ms) or one wake event (by wake_id) in a Room, as the wait row's Remove button does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "task_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "started_at_ms": {
          "type": "integer",
          "minimum": 0
        },
        "wake_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "room"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.offer",
    "description": "Copy offered clipboard text or dismiss an App offer notice in the focused agent pane.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "copy",
            "dismiss"
          ]
        },
        "notice": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "pane.disclosure",
    "description": "Expand, collapse or toggle a tool call, call run, wait list or truncated code block in the focused agent pane.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "expand",
            "collapse",
            "toggle"
          ]
        },
        "target": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "pane.copy",
    "description": "Copy a code or output block from the focused agent pane to the clipboard, as its Copy button does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "index": {
          "type": "integer",
          "minimum": 0
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "pane.image_preview",
    "description": "Open, navigate, toggle 100%/fit zoom or close an image preview in the focused agent pane.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "open",
            "close",
            "previous",
            "next",
            "toggle_zoom"
          ]
        },
        "index": {
          "type": "integer",
          "minimum": 0
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.choose_room",
    "description": "Choose the Room for an open empty New Workflow canvas, or open New Room from it, as the Room chooser on an empty workflow canvas does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "new_room": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.select",
    "description": "Select a workflow in the focused Room window Workflows view, as clicking a workflow row in the Room Workflows panel does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "workflow": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "workflow"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.surface",
    "description": "Switch the workflow workbench surface between Canvas, Runs, Live, and Code, as the workflow command bar tabs and view menu do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "surface": {
          "type": "string",
          "enum": [
            "canvas",
            "runs",
            "live",
            "code"
          ]
        }
      },
      "required": [
        "surface"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.logs",
    "description": "Open, close, or toggle the workflow workbench Kernel logs console, as its Logs toggle button does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "open": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.inspect",
    "description": "Open or close the workflow canvas inspector for the workflow, a node, node extensions, an edge, an entry point, or an exit, and optionally select its Configuration or Traces tab.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "target": {
          "type": "string",
          "enum": [
            "none",
            "workflow",
            "node",
            "node_extensions",
            "edge",
            "endpoint",
            "exit"
          ]
        },
        "id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab": {
          "type": "string",
          "enum": [
            "configuration",
            "traces"
          ]
        }
      },
      "required": [
        "target"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.run",
    "description": "Start, pause, resume, or stop a workflow run from the focused workflow workbench or an entry point, as the Run, Pause/Resume, Stop, and Run from entry point controls do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "start",
            "pause",
            "resume",
            "stop"
          ]
        },
        "endpoint": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "prompt": {
          "type": "string",
          "maxLength": 16000
        },
        "queue": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "run_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.configure",
    "description": "Update workflow-level prompt or flush-agent-context-before-run setting, as the Workflow Configuration inspector does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "prompt": {
          "type": "string",
          "maxLength": 16000
        },
        "flush_agent_context_before_run": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.responsible",
    "description": "Set who is responsible for a workflow: the person (target \"person\") or a specific agent (target \"agent\" with target_room and target_agent, optional target_machine), as the Responsible picker does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "workflow": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "target": {
          "type": "string",
          "enum": [
            "person",
            "agent"
          ]
        },
        "target_machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "target_room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "target_agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "target"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.node",
    "description": "Add a node (creating a new Room agent or attaching an existing Room agent), update a node alias, instructions, max_turns (0 clears the limit), or completion/output flags (including removing an exit by setting can_complete_workflow_run to false), or delete a node.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "add",
            "update",
            "delete"
          ]
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "node": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "label": {
          "type": "string",
          "maxLength": 200
        },
        "instructions": {
          "type": "string",
          "maxLength": 16000
        },
        "max_turns": {
          "type": "integer",
          "minimum": 0,
          "maximum": 10000
        },
        "can_complete_workflow_run": {
          "type": "boolean"
        },
        "can_emit_intermediate_run_output": {
          "type": "boolean"
        },
        "wait_for_all_inputs": {
          "type": "boolean"
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.node_steer",
    "description": "Steer a workflow node agent with a prompt, stop its active turn, or clear pending draft attachments, as the Node Traces inspector does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "steer",
            "stop",
            "clear_attachments"
          ]
        },
        "node": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "prompt": {
          "type": "string",
          "maxLength": 16000
        }
      },
      "required": [
        "action",
        "node"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.edge",
    "description": "Add an edge between two nodes, update an edge validation policy (none, warn, halt), or remove an edge, as the workflow canvas and Edge inspector do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "add",
            "update",
            "delete"
          ]
        },
        "edge": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "from_node": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "to_node": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "source_side": {
          "type": "string",
          "enum": [
            "top",
            "right",
            "bottom",
            "left"
          ]
        },
        "target_side": {
          "type": "string",
          "enum": [
            "top",
            "right",
            "bottom",
            "left"
          ]
        },
        "validation_policy": {
          "type": "string",
          "enum": [
            "none",
            "warn",
            "halt"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.endpoint",
    "description": "Add an entry point to a node, update its entry node or alias, select its active queue, or delete it, as the Node and Entry point inspectors do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "add",
            "update",
            "delete",
            "select_queue"
          ]
        },
        "node": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "endpoint": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "alias": {
          "type": "string",
          "maxLength": 200
        },
        "queue": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.queue",
    "description": "Refresh, create, update, clear, or delete prompt queues on the focused workflow, as the Queues section in Workflow Configuration does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "refresh",
            "create",
            "update",
            "clear",
            "delete"
          ]
        },
        "queue": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "alias": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "priority": {
          "type": "integer",
          "minimum": -2147483648,
          "maximum": 2147483647
        },
        "enabled": {
          "type": "boolean"
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.schema",
    "description": "Assign (or unassign with schema_id \"none\"), create, update, delete, or test a JSON schema on workflow final output, node intermediate output, or edge handoff, as the Schema control does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "assign",
            "create",
            "update",
            "delete",
            "test"
          ]
        },
        "scope": {
          "type": "string",
          "enum": [
            "final_output",
            "intermediate_output",
            "handoff"
          ]
        },
        "target_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "schema_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "name": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "description": {
          "type": "string",
          "maxLength": 1000
        },
        "schema_json": {
          "type": "string",
          "maxLength": 65536
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.schedule",
    "description": "Create, preview, enable, disable, or delete a schedule trigger on the focused workflow, as the Entry point Schedule trigger section and Live surface do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "create",
            "preview",
            "enable",
            "disable",
            "delete"
          ]
        },
        "endpoint": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "schedule": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "queue": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "mode": {
          "type": "string",
          "enum": [
            "every-minute",
            "every-5-minutes",
            "every-hour",
            "daily",
            "weekdays",
            "weekly",
            "monthly",
            "custom-interval",
            "advanced-cron"
          ]
        },
        "cron": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "timezone": {
          "type": "string",
          "minLength": 1,
          "maxLength": 100
        },
        "time": {
          "type": "string",
          "minLength": 1,
          "maxLength": 20
        },
        "weekdays": {
          "type": "array",
          "items": {
            "type": "string",
            "enum": [
              "0",
              "1",
              "2",
              "3",
              "4",
              "5",
              "6"
            ]
          },
          "maxItems": 7
        },
        "month_day": {
          "type": "string",
          "minLength": 1,
          "maxLength": 2
        },
        "interval_value": {
          "type": "string",
          "minLength": 1,
          "maxLength": 20
        },
        "interval_unit": {
          "type": "string",
          "enum": [
            "minutes",
            "hours"
          ]
        },
        "overlap": {
          "type": "string",
          "enum": [
            "skip",
            "queue"
          ]
        },
        "max_runs": {
          "type": "integer",
          "minimum": 0,
          "maximum": 1000000
        },
        "prompt": {
          "type": "string",
          "maxLength": 16000
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.publication",
    "description": "Create an HTTP trigger publication on an entry point, or start, stop, or disable an existing workflow publication, as the HTTP trigger form and Publication controls do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "create",
            "start",
            "stop",
            "disable"
          ]
        },
        "endpoint": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "queue": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "publication": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "name": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "route": {
          "type": "string",
          "minLength": 1,
          "maxLength": 500
        },
        "method": {
          "type": "string",
          "enum": [
            "GET",
            "POST",
            "GET_POST"
          ]
        },
        "parser": {
          "type": "string",
          "enum": [
            "path_template",
            "json",
            "query_params",
            "webhook"
          ]
        },
        "mode": {
          "type": "string",
          "enum": [
            "async",
            "sync"
          ]
        },
        "input_schema": {
          "type": "string",
          "maxLength": 65536
        },
        "trace_exposure": {
          "type": "string",
          "maxLength": 16000
        },
        "sync_timeout_ms": {
          "type": "integer",
          "minimum": 1,
          "maximum": 600000
        },
        "poll_ms": {
          "type": "integer",
          "minimum": 1,
          "maximum": 60000
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.notification",
    "description": "Subscribe an entry point to a workflow or app notification source, unsubscribe a binding, or enable/disable notifications emitted by an exit node.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "subscribe",
            "unsubscribe",
            "set_exit_enabled"
          ]
        },
        "endpoint": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "queue": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "source_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "installation_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "event_name": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "binding_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "node": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "enabled": {
          "type": "boolean"
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "workflow.code",
    "description": "Rebuild a workflow from its bound code source, update the bound code source from the workflow, copy the generated code, or download it, as the Code surface buttons do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "rebuild",
            "update",
            "copy",
            "download"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "kernel.select",
    "description": "Select a listed kernel in an open kernel picker or Settings > Machines & kernels, as choosing a row in KernelChooser does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "machine"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "kernel.offload_retry",
    "description": "Retry saving a failed machine offload setting change in Settings > Machines & kernels, as its Retry button does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "key": {
          "type": "string",
          "enum": [
            "enabled",
            "classes",
            "max_machines",
            "daily_cap_micros"
          ]
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "machine.view",
    "description": "Control the Machines window view: switch between the Machines and Images tabs, expand/collapse/toggle a machine, tree node or Offline group, or set disk-usage sorting.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "tab": {
          "type": "string",
          "enum": [
            "machines",
            "images"
          ]
        },
        "expand": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "collapse": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "toggle": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "sort_by_disk": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "settings.theme",
    "description": "Choose the shell appearance theme, as the Theme cards in Settings > Appearance do.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "theme": {
          "type": "string",
          "enum": [
            "original",
            "neutral",
            "catppuccin-latte",
            "catppuccin-mocha",
            "tokyonight",
            "gruvbox",
            "nord",
            "dracula"
          ]
        }
      },
      "required": [
        "theme"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "settings.add_machine",
    "description": "Open or close the Add this machine dialog in Settings > Machines & kernels. Submitting pairing links or relay client tokens requires the person and is refused.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "enum": [
            "open",
            "close",
            "pair"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "dictation.configure",
    "description": "Configure dictation on a machine (choose the dictation service or download the local Whisper speech model), as Settings > Dictation does. Unlocking the Vault and saving dictation API keys require the person and are refused.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "set_service",
            "download_model",
            "unlock_vault",
            "save_key"
          ]
        },
        "service": {
          "type": "string",
          "enum": [
            "none",
            "local",
            "openai",
            "elevenlabs"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notifications.view",
    "description": "Switch the Notification center tab (Inbox, Subscriptions or Sources), toggle grouping by machine and Room, or retry loading the Notification center chunk.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "tab": {
          "type": "string",
          "enum": [
            "inbox",
            "subscriptions",
            "sources"
          ]
        },
        "grouped": {
          "type": "boolean"
        },
        "retry": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notifications.card",
    "description": "Act on a Notification center Inbox card or agent pane notice: mark read/unread, mark all read, snooze for 1 hour or until tomorrow, mute/unmute the notice's agent, open in Room, or open/close a notice's full text.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "enum": [
            "mark_read",
            "mark_unread",
            "mark_all_read",
            "snooze_hour",
            "snooze_tomorrow",
            "mute",
            "unmute",
            "open_in_room",
            "read_detail",
            "close_detail"
          ]
        },
        "card_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notifications.subscription",
    "description": "Inspect or manage a notification subscription in the Notification center's Subscriptions tab: inspect, close_inspector, pause, resume, test, set_mode (queue/steer), change_subscriber, remove, or open_turn.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "enum": [
            "inspect",
            "close_inspector",
            "pause",
            "resume",
            "test",
            "set_mode",
            "change_subscriber",
            "remove",
            "open_turn"
          ]
        },
        "subscription_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "mode": {
          "type": "string",
          "enum": [
            "queue",
            "steer"
          ]
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "occurrence_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notifications.source",
    "description": "Create or finish building a notification watcher source in the Notification center's Sources tab: open new source prompt, fill an example, start building, send a change, turn on/keep it, discard a draft, or return to the sources list.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "enum": [
            "new",
            "example",
            "start",
            "cancel",
            "send_change",
            "turn_on",
            "discard"
          ]
        },
        "prompt": {
          "type": "string",
          "minLength": 1,
          "maxLength": 4000
        },
        "example": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "name": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "subscribers": {
          "type": "array",
          "items": {
            "type": "string",
            "minLength": 1,
            "maxLength": 200
          },
          "maxItems": 64
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "notifications.subscribe_source",
    "description": "Subscribe an agent in a Room to a notification source (App event or Workflow source), as picking a source in the Notification source menu does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "agent": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "source": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "room",
        "agent",
        "source"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "extensions.open_app",
    "description": "Open an installed App in its own window, as choosing a row in Extensions does. app is an installation id or name; machine is a kernel id or name, the current machine if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "app": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "app"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "skills.view",
    "description": "Switch tabs in the Skills window (Chariox, Project or Providers), inspect a skill's details, or close the detail panel.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "tab": {
          "type": "string",
          "enum": [
            "chariox",
            "project",
            "providers"
          ]
        },
        "action": {
          "type": "string",
          "enum": [
            "inspect",
            "close_detail"
          ]
        },
        "skill": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "provider": {
          "type": "string",
          "minLength": 1,
          "maxLength": 100
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "provider.usage",
    "description": "Open or close a provider's usage menu in the system bar (e.g., claude, codex or opencode).",
    "inputSchema": {
      "type": "object",
      "properties": {
        "provider": {
          "type": "string",
          "minLength": 1,
          "maxLength": 64
        },
        "open": {
          "type": "boolean"
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "developer.inspector",
    "description": "Close an open App or Link developer tool inspector panel.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "target": {
          "type": "string",
          "enum": [
            "app",
            "link"
          ]
        },
        "action": {
          "type": "string",
          "enum": [
            "close"
          ]
        }
      },
      "required": [
        "target",
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "developer.link_carrier",
    "description": "Choose the link carrier mode (auto, direct or relay) for a machine, as the Link developer tool does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "mode": {
          "type": "string",
          "enum": [
            "auto",
            "direct",
            "relay"
          ]
        }
      },
      "required": [
        "mode"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.machine",
    "description": "Switch the machine shown in a Files window, as its machine selector does. machine is a kernel id or name; window is the id ui_state lists, or the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "machine"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.view",
    "description": "Switch a Files window between Finder and Editor views or change its Finder layout (columns, list or icons). window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "view": {
          "type": "string",
          "enum": [
            "finder",
            "editor"
          ]
        },
        "mode": {
          "type": "string",
          "enum": [
            "columns",
            "list",
            "icons"
          ]
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.navigate",
    "description": "Navigate a Files window to a folder path, or reveal and open a file path (optionally at a line number). window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "path": {
          "type": "string",
          "minLength": 1,
          "maxLength": 1000
        },
        "open": {
          "type": "boolean"
        },
        "line": {
          "type": "integer",
          "minimum": 1
        }
      },
      "required": [
        "path"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.tab",
    "description": "Select or close an open file tab in a Files window's Editor view. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "select",
            "close"
          ]
        },
        "path": {
          "type": "string",
          "minLength": 1,
          "maxLength": 1000
        }
      },
      "required": [
        "action",
        "path"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.entry",
    "description": "Run a file action in a Files window: open, copy, cut, paste, download, trash or undo_trash (upload opens the OS file picker and requires the person). paths defaults to the current selection or open file; folder defaults to the current folder. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "open",
            "copy",
            "cut",
            "paste",
            "download",
            "trash",
            "undo_trash",
            "upload"
          ]
        },
        "paths": {
          "type": "array",
          "items": {
            "type": "string",
            "minLength": 1,
            "maxLength": 1000
          },
          "maxItems": 100
        },
        "folder": {
          "type": "string",
          "minLength": 1,
          "maxLength": 1000
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.conflict",
    "description": "Answer or cancel an open paste or upload name-conflict prompt in a Files window, as Replace, Keep both, Skip or Apply to all does. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "choice": {
          "type": "string",
          "enum": [
            "replace",
            "keep_both",
            "skip",
            "cancel"
          ]
        },
        "all": {
          "type": "boolean"
        }
      },
      "required": [
        "choice"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.transfers",
    "description": "Open, close or toggle the Transfers panel of a Files window, or cancel a running transfer. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "open",
            "close",
            "toggle",
            "cancel"
          ]
        },
        "transfer_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "files.viewer",
    "description": "Control the active file viewer in a Files window: switch Markdown between rendered and source tabs, or jump to an offered line or the end of a paged text file. window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "mode": {
          "type": "string",
          "enum": [
            "rendered",
            "source"
          ]
        },
        "action": {
          "type": "string",
          "enum": [
            "go_to_line",
            "go_to_end"
          ]
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "environment.machine",
    "description": "Switch the machine shown in an Environment window, as its machine menu does. machine is a kernel id or name; window is the id ui_state lists, or the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "machine"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "environment.operation",
    "description": "Run or stop an Environment operation: run_setup, stop, update (import all missing entries from a peer machine), draft (draft with agent) or check (check if up to date with agent). window is the id ui_state lists; the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "run_setup",
            "stop",
            "update",
            "draft",
            "check"
          ]
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "vault.machine",
    "description": "Switch which machine a Vault window displays, as its machine selector does. Does not unlock the Vault or expose any secret. machine is a kernel id or name; window is the id ui_state lists, or the focused window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "machine"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "pane.find",
    "description": "Open, search, step through matches (next/previous), or close Find in thread in the active agent pane of a Room window, as Ctrl/Cmd+F does.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "action": {
          "type": "string",
          "enum": [
            "open",
            "close",
            "next",
            "previous"
          ]
        },
        "query": {
          "type": "string",
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.tab_open",
    "description": "Open a new tab in the Browser window or a Room's Browser view, optionally at a url (http, https, or about:blank; defaults to the browser home page). window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "url": {
          "type": "string",
          "minLength": 1,
          "maxLength": 2000
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.tab_show",
    "description": "Bring an existing kernel browser tab (for example an agent's tab, or an interaction card's browser region) into the person's Browser view. Pass tab_id to show that tab in an open Browser view or open the machine's Browser window on it, or pass region (or omit both while an interaction card's browser region is shown) to run Open full tab.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "region": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.tab_focus",
    "description": "Focus a tab in the Browser's tab strip by tab_id or 0-based index, as clicking the tab does. window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "index": {
          "type": "integer",
          "minimum": 0,
          "maximum": 500
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.tab_close",
    "description": "Close a tab in the Browser (by tab_id, 0-based index, or the currently selected tab if neither is given), as the tab's close button does. window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "index": {
          "type": "integer",
          "minimum": 0,
          "maximum": 500
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.navigate",
    "description": "Navigate the active Browser tab (or a named tab_id) to url (http, https, about:blank, or a search query via the address bar). Dangerous schemes such as javascript: or file: are refused. window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "tab_id": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "url": {
          "type": "string",
          "minLength": 1,
          "maxLength": 2000
        }
      },
      "required": [
        "url"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.back",
    "description": "Go back one page in the active Browser tab's history, as the Back button does. window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.forward",
    "description": "Go forward one page in the active Browser tab's history, as the Forward button does. window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.reload",
    "description": "Reload the active Browser tab, as the Reload button does. window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "browser.view",
    "description": "Switch a Room Browser between its Room browser tabs (room) and a bound interaction card's page (card). window is the id ui_state lists; the focused Browser or Room window if absent.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "window": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "mode": {
          "type": "string",
          "enum": [
            "room",
            "card"
          ]
        }
      },
      "required": [
        "mode"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "account.sign_in",
    "description": "Start signing this device in to Chariox Cloud from Settings -> Machines and return the approval code and URL for the person's browser session.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "account.cancel_sign_in",
    "description": "Cancel an in-progress Chariox Cloud sign-in on this device's page.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "account.sign_out",
    "description": "Sign this device out of Chariox Cloud directly without a second confirmation dialog.",
    "inputSchema": {
      "type": "object",
      "properties": {},
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.delete",
    "description": "Delete a Room with its Undo toast. room is the Room's id or title; machine narrows it when two machines share a title.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "room"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "room.undo_delete",
    "description": "Undo a Room delete during its Undo window. room and machine narrow it when several deletes are pending.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "room": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "kernel.remove",
    "description": "Remove or unlink a machine from this account or paired list. machine is its id or name.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [
        "machine"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "kernel.undo_remove",
    "description": "Undo a pending machine removal within its Undo window in the Machines window. machine is its id or name when several are listed.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        }
      },
      "required": [],
      "additionalProperties": false
    },
    "effect": "write"
  },
  {
    "name": "settings.kernel",
    "description": "Remove, confirm, cancel, undo, or retry a machine removal in Settings -> Machines. Pass confirm: true with action: remove to remove immediately without a second prompt.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "action": {
          "type": "string",
          "enum": [
            "remove",
            "confirm_remove",
            "cancel_remove",
            "undo_remove",
            "retry"
          ]
        },
        "machine": {
          "type": "string",
          "minLength": 1,
          "maxLength": 200
        },
        "confirm": {
          "type": "boolean"
        }
      },
      "required": [
        "action"
      ],
      "additionalProperties": false
    },
    "effect": "write"
  }
] as const

// Person-only controls that stay off the agent-callable catalogue; `<ActionControl>` still labels them
// so an agent can point to or highlight them for the person without invoking them.
export const personOnlyControlNames = [
  "interaction.answer",
  "room.extensions",
  "room.invite",
  "room.sudo",
  "skills.review",
  "skills.manage",
  "kernel.copy",
  "environment.proposal",
  "environment.entry",
  "room.archive",
  "room.restore",
  "room.agent_delete",
  "agent.undo_delete",
  "kernel.restart",
  "settings.restart_browser",
  "agent.setting",
  "agent.usage_limit",
  "room.remote_jobs",
  "machine.action",
  "machine.process"
] as const

export type ShellUiActionName =
  | (typeof shellUiDeclarations)[number]["name"]
  | (typeof personOnlyControlNames)[number]
