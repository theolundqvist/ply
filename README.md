# Plywake

A native Rust desktop for running coding agents and terminals side by side. The Linux server owns the sessions, so you can close your laptop while agents work and reconnect to the same tabs, panes and drafts.

![Two agent panes comparing an offline map design with a regression test](docs/images/workspace.png)

## Working in panes

Give one agent the implementation and another the review. Each pane has its own conversation, model, working directory and context meter. While an agent works, you can follow its commands. When the answer arrives, the work folds into an expandable group.

Press **⌘K** to find a command or setting, or type `/` in an empty composer.

![Searching for terminal commands in the command palette](docs/images/commands.png)

| On Mac | Action |
| --- | --- |
| ⌘T | Open a session in a new tab |
| ⌘N / ⇧⌘N | Split right / down |
| ⌃H / J / K / L | Focus the pane to the left / below / above / right |
| ⌃U / ⌃D | Jump to the previous / next prompt |
| ⇧⌘T | Open a remote terminal |
| ⌘W | Close a pane without stopping its agent, or end a new terminal shell |

To keep a shell running, choose **Detach terminal** instead of closing it. Use `/terminals` to reconnect. Quitting or updating the desktop also preserves running shells.

## Usage and cost

`/usage` shows remaining capacity across Claude, Codex and Antigravity accounts. Switch between weekly, five-hour and Fable limits, sort by account, remaining capacity or reset time, and toggle between local timestamps and countdowns.

![Three columns of quota history with per-account usage bars and reset times](docs/images/usage.png)

The pane header shows the latest input size against the model’s context limit. Click it, then the model row, to see cumulative input, cache reads and writes, output, and estimated **API-equivalent cost**. This is a comparison at API rates, not a subscription bill. Unpriced requests are called out separately.

*Screenshots show the native client with sample conversations and account data.*

## Running it

Plywake has two Rust workspaces: the [Linux server and CLI](src/main.rs) and the [GPUI desktop](ui/). The server stores sessions and searchable history in SQLite under `~/.plywake` by default. The desktop connects through `plywake bridge`, locally on Linux or over SSH on macOS.

> **Trust boundary:** Agents run shell commands with the server user’s permissions. There is no sandbox or approval prompt. Use a host and account appropriate for that access.

### Linux host

Use a current Rust toolchain, SQLite with FTS5, and Fish at `/usr/bin/fish` for interactive terminals. From the repository root:

```sh
cargo build --locked --release
export PATH="$PWD/target/release:$PATH"
plywake serve
```

In another shell with `plywake` on `PATH`, run `plywake catalog` to inspect model routes or `plywake agent list` to see sessions. Model discovery does not guarantee account access. Claude and Codex use the OMP auth gateway; Antigravity uses the official `agy` CLI. The [server](deploy/plywake.service) and [gateway](deploy/plywake-gateway.service) service files show the deployed paths and environment. Adapt them to your host.

### Desktop

On Linux, put `plywake` on `PATH` and run `cargo run --locked --manifest-path ui/Cargo.toml` from the repository root. On macOS, configure the SSH alias `scape-agent` so `ssh scape-agent plywake agent list` works without an interactive login, then run:

```sh
rustup toolchain install 1.100.1 --profile minimal
./deploy/install-updates.sh
```

The updater builds from `main` and installs `~/Applications/Plywake.app`. It checks GitHub once a minute and leaves the running window alone. Choose **Restart Plywake** from the command palette when you’re ready to switch builds.
