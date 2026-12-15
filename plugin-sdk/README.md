# Rust pane plugins

Start with [the sessions plugin](../examples/sessions-plugin.rs). For a separate Cargo project add `plywake-plugin = { path = "/path/to/plywake/plugin-sdk" }` under `[dependencies]`. Compile for the host, then [install by name](../README.md#plugin-panes).

`serve` reads one `Request` from stdin and writes one `View` or error to stdout. Each visible refresh (about every two seconds) and each click launches a fresh process. The host runs it in `PLYWAKE_HOME` with `agent` and `ply` on `PATH`, without an inherited agent identity. Use `std::process::Command::output` to capture child output. A plugin that reads `~/.local/share/pr-triage/snapshot.json`, for example, should resolve `HOME` itself. Reserve stdout for the SDK.

* **State** starts as `Value::Null`. Pass JSON to `View::state` to carry it to the next render and save it with that pane's workspace. Separate splits have independent state. Do not put secrets in state. Inputs from the desktop are data, not shell commands.
* **Actions** are strings you define with `.on_click("toggle")`. Match `request.action.as_deref()` in Rust. `None` means refresh, so keep that path read-only. Actions should be idempotent where possible: a connection loss can obscure whether an action completed. The desktop does not automatically retry a failed click.
* **Layout** uses `row()`, `column()` and `text(...)`. Set size, gap and padding in pixels. Use `.grow()` for flexible row children and `.truncate()` for single-line labels. Each direct child of a root column is a virtualized list entry. Give it a stable `.id(...)` to keep the reader's place when data changes. Colors take `#RRGGBB`, `foreground`, `muted`, `surface` or `accent`. `.link(...)` opens an HTTP(S) link on click, with the same GitHub PR routing as chat.
* **Errors** returned as `Err(String)` are visible on the pane; the desktop keeps the previous view while it retries refreshes. The [daemon](../src/plugins.rs) limits each render to five seconds and 1 MiB output, with eight concurrent renders. [Protocol v1](src/lib.rs) accepts 10,000 elements, 24 levels, 64 KiB state and 1,024-byte action names. Unchanged views are not retransmitted.

Test a compiled plugin directly before installation:

```bash
printf '%s\n' '{"version":1,"state":null,"action":null}' | ./target/release/my-plugin
```
