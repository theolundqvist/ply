# Plugins and dashboards

## Plugin panes

Open `/plugins` or **⌘K → Browse plugins** to search the host's local catalog by name and preview each plugin. Select one to start an installer agent. Ply reuses an empty pane or opens a new one without touching an existing chat or draft. The agent can customize the code and open the installed plugin alongside its chat.

On iPhone, choose **Tabs → Plugins → Browse plugins**. Installation affects the connected host, not just that phone. Devices using that host share its installed plugins. Pull to refresh after installation.

Link to a resource from a chat with `[Open report](ply://plugin/reports/weekly-7)`. Clicking opens the installed `reports` plugin with `state.resource` set to `weekly-7` and no action. Use one resource identifier (letters, digits, `.`, `_`, `~`, `-`, up to 1,024 bytes). Treat identifiers as untrusted data and keep initial renders read-only. Links never install plugins.

With `scape-staging` configured in MCP, `[Review draft](ply://plugin/scape-draft/DRAFT_ID)` reads the existing Scape draft and its delivery status on demand. **Refresh** checks again. The viewer cannot create, edit or send mail.

On desktop, open `/prs` or click **PRs** in the status bar. The picker starts on **This session**. Pick **All sessions** to see other chats too, with the current chat first. Press **⌘S** (**Ctrl+S** on Linux) to switch without losing your search or status filter. Ply remembers the last scope you chose. Search by session title, PR title or `owner/repo#number`. Alongside links from open chats, the picker includes up to 500 PRs tracked by the daemon from recent sessions, even after you close their tabs. Update the daemon as well as the desktop for closed tabs.

[Install PR Cockpit](../plugins/README.md) on your Ply host to enable **Tabs → PR Cockpit** on iPhone and `ply ui plugin pr-cockpit` on desktop. Plain and Markdown `prcockpit://pr/owner/repo/42` links open in the native PR reader on iPhone and the PR Cockpit app on desktop. With the plugin installed, GitHub pull request links go there too. Otherwise they open normally. Opening a PR is read-only; only a separate confirmation changes safe-merge approval.

`ply ui plugin pr-triage --right` opens an installed plugin beside the calling agent. `ply split-window -v -t ID --plugin pr-triage` puts it below another agent. Both the daemon and the desktop must support plugin panes. Older desktops leave these requests queued without blocking ordinary tabs or splits.

The `plugins` Cargo feature is on by default. To build without plugin execution, the desktop renderer or the SDK dependency, pass `--no-default-features` to Cargo for both the root package and `ui/Cargo.toml`. A desktop without plugins preserves saved plugin panes as inactive placeholders. Invalid plugin state also stays local to that pane.

A plugin is a **trusted executable on the host**. Its Rust code reads files, calls the same CLI as an agent, handles clicks and builds the view. GPUI draws that view on the desktop. No host code is loaded or executed on the Mac. Unlike a [dashboard](#live-dashboards), there is no prescribed data source, table layout or set of controls. Unlike an in-process extension, it cannot access the desktop's GPUI window or register new native widgets.

Standalone host plugin sources live in [plugins/](../plugins/). They are not built or installed with Ply.

Build and install the [example](../examples/sessions-plugin.rs) on the host from this checkout:

```bash
cargo build --locked --release --example sessions-plugin
dir="${PLY_HOME:-$HOME/.ply}/plugins"
install -d -m700 "$dir"
install -m700 target/release/examples/sessions-plugin "$dir/.sessions.new"
mv "$dir/.sessions.new" "$dir/sessions"
ply ui plugin sessions
```

Only install code you trust to run as the daemon user, including on workspace restore. Plugins have shell access and are **not sandboxed**. The host resolves a name, never a path supplied by the desktop. Both the directory and executable must belong to the daemon user, mode `0700`, no symlinks. Use lowercase letters, digits, underscores and hyphens, beginning with a letter or digit, up to 64 bytes. Replace a binary atomically as above to update it without restarting Ply. See the [Rust SDK](../plugin-sdk/README.md).

## Live dashboards

Run `ply ui dashboard /absolute/path.json` once from an agent to open a read-only table to its right. Update both the daemon and the desktop first. The path is on the host, even when the desktop runs on another machine. The workspace remembers the path, not a copy of the data.

```json
{
  "version": 1,
  "title": "PR triage",
  "updated_at": "12:30 UTC",
  "summary": "One change ready to review",
  "groups": [{
    "title": "Review now",
    "collapsed": false,
    "summary": "Reply in chat with your decision.",
    "rows": [{
      "label": "#42",
      "title": "Restore offline maps on launch",
      "url": "https://github.com/example/project/pull/42",
      "status": "Ready",
      "tone": "success",
      "summary": "All checks passed."
    }]
  }]
}
```

Only `version`, `title` and `groups` are required at the top level. Each group needs `title` and `rows`; each row needs `title`. Text is plain and order is preserved. `tone` colours the status: `neutral`, `success`, `warning`, `danger` or `info`. Click a group to collapse it or a linked row to open its HTTP(S) URL. GitHub PR links follow the same plugin setting as chat.

Replace the file atomically as the data changes. Use a regular `.json` file (no symlink), up to 512 KiB, 64 groups and 500 rows total. While visible, the pane checks roughly once a second. If a read fails, it marks the last good table stale and retries automatically. Closing the pane leaves the file and its producer alone.
