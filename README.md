# Plywake

I got tired of bloated coding harnesses with a hundred features neither my agents nor I ever used. So I built Plywake.

I borrowed the core idea from [Microsoft’s FreeHand](https://microsoft.github.io/FreeHand/): give the agent **one tool, Bash**, and let it decide how to work. Even managing its own context is just a shell command.

I wrote the [harness](src/runtime.rs) and [desktop](ui/) in Rust. [GPUI](https://www.gpui.rs/) renders the UI directly on the GPU. No Electron, browser engine or JavaScript runtime.

![Two agents working side by side on an offline map](docs/images/workspace.png)

I run the server on Linux and connect from my Mac over SSH. I can close my laptop, leave the agents working and come back to the same tabs, panes and drafts.

## One shell

Agents use `rg` to search, `git diff` to review changes and `agent` to start other agents:

```bash
agent spawn -m astra -e high --notify 'Review the offline map changes.'
agent tree
```

The parent keeps working and gets notified when the review is done. You can also steer an agent mid-command without waiting for the command to finish.

Choose **Auto (Jev)** under `/effort` or Default effort, or pass `-e auto` to `agent spawn` or `agent model`. Auto keeps your model and asks `typesafe/jev-latest` through the OMP gateway to choose low, medium, high or extra high once per turn. Only the first 16,000 characters of the incoming prompt go to Jev, not attachments, tools or earlier messages. Tool calls and steering keep that turn’s choice. If Jev is unavailable or takes more than two seconds, Plywake requests high, adjusted to the model’s supported levels. The session header changes from `auto` to the chosen level, for example `medium (auto)`, before generation starts. `agent logs ID` shows the requested level and its source in usage events. The default remains high.

`context meter` shows how much room is left and how much input came from cache. Agents can `context drop` and `context restore` messages without deleting the original conversation.

## Desktop

Press **⌘K** to find any command, setting or project, or type `/` in an empty composer.

Projects are optional desktop shortcuts for host directories. **Projects → Create project** starts with the focused pane’s directory. Choose a name and paste a logo, type a symbol or press Enter for the initial. Custom directories and imported worktrees never create projects.

**⌘T** inherits the active tab’s project and default directory. Use **⌘K → Change project** or search by name to set a different one. **Rename project** changes its display name. **⌘N** opens another agent. Before its first message, **Working directory** can give that pane a different path. Panes from different checkouts can share a tab.

Changing a tab’s project doesn’t move files, create worktrees, change existing sessions or add project details to prompts. An agent can run `agent cwd` to print its directory or `agent cwd DIR` to change it for future shell commands. Already running commands and jobs stay where they started.

![Finding terminal commands with ⌘K](docs/images/commands.png)

| Mac | Action |
| --- | --- |
| ⌘T | New tab |
| ⌘N / ⇧⌘N | Split right / down |
| ⌃H / J / K / L | Focus left / down / up / right |
| ⌃U / ⌃D | Previous / next prompt |
| ⇧⌘T | Open a remote terminal |
| ⌘W | Close pane |

Use `/import` to bring over conversations from OMP, Claude Code, Codex and Antigravity, or move a running Paseo session. Search with `/sessions` and pick up where you left off with `/model`.

**History** imports conversations without sending messages. In **Live & recent**, move one Paseo session at a time. When the first Plywake turn starts, Plywake sends the original Paseo agent a queued message asking it to stop work, forward follow-ups, and tell active collaborators where to reply. The new agent takes over and covers missed contacts. For Paseo-managed Antigravity sessions it starts a separate conversation with the imported history so the two agents do not write to the same conversation. Keep Paseo open for forwarding: it depends on the old agent receiving and acting on messages. Scheduled messages and other fixed routes are not redirected automatically.

Use `/effort` or click the model label while a chat is running to change reasoning effort. The next model request uses the new setting without interrupting the current request. For Antigravity, that means the next turn.

On the host, `plywake import paseo --agent ID` copies one unarchived session by its full Paseo ID, including closed child agents. It waits for any current import and prints the destination `id` and whether it was newly `imported`. It does not stop or start either agent, send a handoff, or import other sessions. Parent links resolve when both sessions are present. Repeating the command returns the same ID without refreshing an existing conversation.

`/usage` shows how much you have left across accounts and when each limit resets.

![Claude, Codex and Antigravity usage history](docs/images/usage.png)

## Running it

On Linux you’ll need Rust, Bash, SQLite with FTS5 and `/usr/bin/fish` for interactive terminals. Agents run as the user who starts the server, without asking before running commands.

```sh
cargo build --locked --release
export PATH="$PWD/target/release:$PATH"
plywake serve
```

Claude and Codex use the [OMP auth gateway](deploy/plywake-gateway.service). Antigravity runs through the official `agy` harness. See the [server service file](deploy/plywake.service) for the environment I use.

For a local Linux desktop, run `cargo run --locked --manifest-path ui/Cargo.toml` in another shell with `plywake` on `PATH`.

On macOS, set up the SSH alias `scape-agent` so `ssh scape-agent plywake agent list` works without a password prompt. Then run:

```sh
rustup toolchain install 1.100.1 --profile minimal
./deploy/install-updates.sh
```

This installs `~/Applications/Plywake.app` and builds updates from `main`. Choose **Restart Plywake** from ⌘K to switch to the latest build.

**⌘K → Update daemon** updates the server, not the desktop. It builds `main` on the host in a separate directory, waits up to 30 minutes for agents and imports to finish, then restarts `plywake.service`. The desktop reconnects automatically. If the new daemon fails its health check, the updater restores the previous binary. Build logs are in `~/.cache/plywake/daemon/update.log` on the host.

The [daemon updater](deploy/update-daemon.py) needs Python 3, Git, Cargo, and a running systemd service with `KillMode=process`. It supports a user service or the system service when connected as root. The binary must be `~/.local/bin/plywake` or `/usr/local/bin/plywake` (non-interactive sudo required if the latter directory is not writable).
