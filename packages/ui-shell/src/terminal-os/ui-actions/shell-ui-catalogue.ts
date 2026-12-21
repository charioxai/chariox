// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
// The shell actions an agent may run, exactly as the kernel declares them (chariox `apps/kernel/src/runtime/ui_surface/shell-ui-actions.json`).
// The kernel refuses a registration that differs from its copy; `shell-ui-catalogue.test.ts` keeps the two the same.
export const shellUiDeclarations = [
  {
    "name": "app.open",
    "description": "Open an app of the dock or bring its window forward, as a click on its dock tile does. The Vault opens locked.",
    "inputSchema": {
      "type": "object",
      "properties": {
        "app": {
          "type": "string",
          "enum": [
            "desktop",
            "apps",
            "machines",
            "workflows",
            "files",
            "vault",
            "terminal",
            "notifications",
            "browser",
            "settings",
            "phone",
            "messages",
            "contacts",
            "store"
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
    "description": "Open a Room, or bring its window forward, at one of its agents if named. room and agent are an id or a name; machine is a kernel id or name, the current machine if absent.",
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
    "description": "Close a window by the id ui_state lists.",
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
  }
] as const

export type ShellUiActionName = (typeof shellUiDeclarations)[number]["name"]
