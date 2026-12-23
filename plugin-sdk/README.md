# Rust pane plugins

Start with [the sessions plugin](../examples/sessions-plugin.rs). For a separate Cargo project add `ply-plugin = { path = "/path/to/ply/plugin-sdk" }` under `[dependencies]`. Compile for the host, then [install by name](../docs/panes.md#plugin-panes).

`serve` reads one `Request` from stdin and writes one `View` or error to stdout. Each visible refresh (about every two seconds) and each click launches a fresh process. The host runs it in a private `PLY_HOME/plugin-data/NAME` directory with `ply` on `PATH`, without an inherited agent, job or display target. Relative files are shared by instances of that plugin, not by other plugins or the daemon. If upgrading a plugin that wrote files relative to `PLY_HOME`, move those files into its data directory or use explicit paths. This working directory is not a sandbox. Use `std::process::Command::output` to capture child output. A plugin that reads `~/.local/share/pr-triage/snapshot.json`, for example, should resolve `HOME` itself. Reserve stdout for the SDK.

* **State** starts as `Value::Null`. Pass JSON to `View::state` to carry it to the next render and save it with that pane's workspace. Separate splits have independent state. Do not put secrets in state. Inputs from the desktop are data, not shell commands.
* **Actions** are strings you define with `.on_click("toggle")`. Match `request.action.as_deref()` in Rust. `None` means refresh, so keep that path read-only. Actions should be idempotent where possible: a connection loss can obscure whether an action completed. The desktop does not automatically retry a failed click.
* **Layout** uses `row()`, `column()` and `text(...)`. Set size, gap and padding in pixels. Use `.grow()` for flexible row children and `.truncate()` for single-line labels. Each direct child of a root column is a virtualized list entry. Give it a stable `.id(...)` to keep the reader's place when data changes. Colors take `#RRGGBB`, `foreground`, `muted`, `surface` or `accent`. `.link(...)` opens an HTTP(S) link on click, with the same GitHub PR routing as chat.
* **Failures** stay in the pane. After three consecutive errors it pauses until you click Retry.
* **Desktop caching**: hidden panes stop polling and release their workers and SSH bridges. The eight most recently visible hidden panes keep their validated views and scroll positions in memory. Returning shows the cached view immediately and refreshes it in the background when due. Evicted panes fetch a new view with the saved state. Only state, not the rendered view, persists across restarts.
* **Process limits** on the Linux host: five seconds wall time, 1 MiB output, eight concurrent renders. Each render process and its children inherit limits of 256 MiB virtual address space, three CPU seconds, 128 file descriptors and no core dumps. These are per process, not aggregate limits. Helpers in the render process group are stopped when the render ends. Use a separate service for persistent or memory-heavy work.
* **View limits**: 10,000 elements, 10 levels, 256 elements per virtualized entry, 8 KiB per label (256 KiB total), 4 KiB per link and 1,024 bytes per action. State is limited to 64 KiB, 16 levels and 4,096 JSON values. The whole response can contain up to 65,536 JSON values and 24 levels. Unchanged views are not retransmitted.

Test a compiled plugin directly before installation:

```bash
printf '%s\n' '{"version":1,"state":null,"action":null}' | ./target/release/my-plugin
```

## Keeping plugins separate

Keep each plugin's data sources, commands, layout and dependencies in its own executable outside Ply. Don't add a plugin's name, schema or behavior to the agent runtime or the desktop. The [host adapter](../src/plugins.rs) handles installation, placement and bounded execution. The [desktop adapter](../ui/src/views/plugin.rs) uses separate bridge workers and only renders validated views. No worker starts until a plugin pane needs a render.

When changing the boundary, run `cargo test --locked` and `cargo test --locked --no-default-features` in both the root and `ui/`.

`request.viewport.is_compact()` is true for compact-width clients. It defaults to false for older clients and regular windows. Use it to stack wide rows; existing plugins can ignore it.
