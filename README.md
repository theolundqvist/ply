# Plywake

I got tired of bloated coding harnesses with a hundred features neither my agents nor I ever used. So I built Plywake.

I borrowed the core idea from [Microsoft’s FreeHand](https://microsoft.github.io/FreeHand/): give the agent **one tool, Bash**, and let it decide how to work. Even managing its own context is just a shell command.

I wanted a fast, native desktop where I could watch several agents work side by side. I wrote both the harness and the GPU-accelerated UI entirely in Rust.

![Two agent panes comparing an offline map design with a regression test](docs/images/workspace.png)

## Give the model a shell

Plywake’s [native agent loop](src/runtime.rs) exposes exactly [one tool](src/runtime/bash.rs). To search a repository, the agent runs `rg`. To inspect a change, it runs `git diff`. To start a subagent, it runs the `agent` CLI in the same shell:

```bash
agent spawn -m astra -e high --notify \
  'Review the offline map changes. Focus on interrupted downloads.'
agent tree
```

The parent can keep working and get notified when the review finishes. No separate delegation tool, predefined roles or orchestration framework.

The agent sets its own timeouts, batches independent commands in parallel and decides what to keep in context. `context meter` shows headroom at the last request, cache reads and writes, and uncached input for that request and the session. Uncached input includes cache writes. `context drop` and `context restore` change what the model sees without deleting the original transcript. Editing early messages can invalidate the cached suffix. No automatic compaction.

The optional Antigravity adapter runs the official `agy` harness. It receives the same shell instructions, but controls its own tool interface.

## A fast desktop without a web stack

**Zero web runtime dependencies in the UI.** [GPUI](https://www.gpui.rs/) renders directly on the GPU. No Electron, browser engine or JavaScript runtime. The [server](Cargo.toml) has seven direct Rust dependencies and doesn't pull in the [desktop stack](ui/Cargo.toml).

Each active agent turn runs on its own OS thread. Idle sessions live in SQLite. The desktop uses Rust async tasks and background threads for work like SSH and media decoding, keeping that work off the UI thread. Close your laptop while agents work and reconnect to the same tabs, panes and drafts.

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

`/grid` arranges only the current tab. Use `/sessions` in an empty pane to open a conversation there. To move a pane, drag its title onto another tab or choose **Move pane to tab** (`/move-tab`). The pane keeps its session, draft and terminal connection.

To keep a shell running, choose **Detach terminal** instead of closing it. Use `/terminals` to reconnect. Quitting or updating the desktop also preserves running shells.

If you send a message while a native Bash call is running, Plywake lets the model respond immediately. The command keeps running and reports its result once. **Stop** cancels the turn, including backgrounded calls.

## Bringing sessions over

Open **Import** (`/import`) from the command palette. **History** copies selected sources in the background without stopping agents. It reads OMP, Claude Code, Codex and Antigravity journals, merges shared Antigravity history across accounts, and uses Paseo’s session titles and workspaces. Search with `/sessions` and use `/model` to continue with another model.

**Live & recent** lists running sessions and the past day’s conversations. Click a step count to preview the transcript. Moving selected sessions pauses running Paseo agents, syncs their final history, opens an **Imported** tab and sends “Moved to Plywake, continue.” Running standalone sessions need to be paused in their own app first. Running processes don’t transfer.

## Usage and cost

`/usage` shows remaining capacity across Claude, Codex and Antigravity accounts. Switch between weekly, five-hour and Fable limits, sort by account, remaining capacity or reset time, and toggle between local timestamps and countdowns.

![Three columns of quota history with per-account usage bars and reset times](docs/images/usage.png)

The pane header shows the latest input size against the model’s context limit. Click it, then the model row, to see cumulative input, cache reads and writes, output, and estimated **API-equivalent cost**. This is a comparison at API rates, not a subscription bill. Unpriced requests are called out separately.

*Screenshots show the native client with sample conversations and account data.*

## Running it

Plywake has two Rust workspaces: the [Linux server and CLI](src/main.rs) and the [GPUI desktop](ui/). The server stores sessions and searchable history in SQLite under `~/.plywake` by default. The desktop connects through `plywake bridge`, locally on Linux or over SSH on macOS.

> **Trust boundary:** Agents run shell commands with the server user’s permissions. There is no sandbox or approval prompt. Use a host and account appropriate for that access.

### Linux host

Use a current Rust toolchain, Bash, SQLite with FTS5, and Fish at `/usr/bin/fish` for interactive terminals. From the repository root:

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
