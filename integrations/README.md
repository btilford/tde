# Integrations

Agent-side pieces that report status to `tde hook` (decision 25). Each one is
installed by `tde setup <agent>`, which writes the file into the agent's own plugin
directory and leaves everything else there alone.

| Agent    | File               | Installed as                              |
| -------- | ------------------ | ----------------------------------------- |
| opencode | `opencode/tde.js`  | `~/.config/opencode/plugins/tde.js`       |
| pi       | `pi/tde.ts`        | `~/.pi/agent/extensions/tde.ts`           |

Claude Code and Hermes need no file: `tde setup claude` and `tde setup hermes` merge
hook entries into `~/.claude/settings.json` and `~/.hermes/config.yaml`.

Both files carry a `tde-integration` marker on their first line. `tde setup <agent>
--uninstall` deletes a file only when the marker is there, so a file you replaced
with your own is never removed.

The opencode plugin also forwards `todo.updated`, the agent's whole todo list, which
the context sidebar's Checks tab grows from ([docs/context.md](../docs/context.md)).
pi has no todo tool or event, so its agents add no checks.
