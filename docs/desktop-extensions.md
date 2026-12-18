# Status bar and Sessions list extensions

Open **⌘K → Status bar** (also under Settings) to toggle State, Subagents, Model, Effort, Context, Spend and Pull requests. Click a row or press Enter. Changes apply immediately to all chat panes and persist across restarts without changing the Sessions list. Toggling back to the configured default removes the override. Hiding State does not disable read tracking or inference.

Context and Spend control the **…** tooltip in each chat header. Hover to see the selected figures, or click to open session usage. Turning both off hides the shortcut.

For custom layouts, create `~/.ply/extensions.json` on the daemon host (`$PLY_HOME/extensions.json` for a custom home). Reconnect or restart the desktop to load changes. This file overrides any layout imported from your old desktop. Use `{}` to restore the bundled layout.

Each surface has two ordered lists around the title. Omitted lists keep their [defaults](../ui/src/extensions.json); `[]` clears a list. For example, replace the pane dot with a colored label, and show a star for unread sessions instead of a dot:

```json
{
  "status_bar": {
    "before_title": [{"text": "{label}", "color": "state"}]
  },
  "session_list": {
    "before_title": [{"text": "★", "unread": true, "color": "state"}],
    "after_title": ["state_hint", "subagents", "age"]
  },
  "colors": {"waiting_user": "#FFAA44", "done_unread": "#62DFAC"},
  "subagents": {"label": "↳ {count}", "show_working": true}
}
```

- `state_dot` includes the hover label and unread glow. `state_hint` shows a short label, blank for read, completed sessions.
- `subagents` shows a clickable child count when the session has children. Click to search just those children. By default the count appears after the pane title, with a working dot when any child is working. Set `show_working` to `false` to hide that dot. Include `state_dot` and `subagents` at most once each per surface.
- `model_effort`, `steps` and `age` are available in the Sessions list, including Current subagents. `model_effort` shows the model and reasoning effort, including the resolved level for automatic effort when available.
- A text item can contain `{label}`, `{state}` and `{id}`. Use `state` and/or `unread` to restrict when it appears, e.g. `{"text":"Needs you", "state":"waiting_user"}`. `color` accepts `#RRGGBB` or `state`.
- State names are `working`, `waiting_user`, `waiting_other`, `erroring`, `stopped` and `done`. The `colors` map also accepts `done_unread`; to match that combination in a text item use `"state":"done", "unread":true`.

This file is declarative. It cannot run commands or change agent behavior. Remove it to restore all defaults. A malformed layout logs a warning and falls back to the bundled layout.
