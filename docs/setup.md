# Setup and updates

For a Linux session host, install current stable Rust, Git, Bash, curl, pkg-config, SQLite with FTS5 and the SQLite and libcurl development packages. On Debian or Ubuntu:

```sh
sudo apt install build-essential git curl pkg-config sqlite3 libsqlite3-dev libcurl4-openssl-dev libssl-dev
git clone https://github.com/theolundqvist/ply.git
cd ply
./deploy/install-linux.sh
```

Use **⌘K → Add account** or `ply login claude`, `ply login codex`, `ply login agy` on the host. Claude and Codex use the [OMP auth gateway](../deploy/ply-gateway.service) (`omp`); Antigravity uses the official `agy` CLI. Install the CLI for the providers you want. New Neon sessions pick an account with at least 20% quota left when possible, then stick to it until exhausted.

`ply mcp list` and the desktop MCP picker show one connection per service name. `ply mcp search QUERY` searches those defaults. `ply mcp tools SERVICE` lists tools, `ply mcp describe SERVICE TOOL` shows arguments, and only `ply mcp call SERVICE TOOL [JSON|-]` executes. Use `-` for stdin; omitted arguments mean `{}`.

Ply uses the first enabled registration it recognizes, starting with its own registry before importing other clients. To choose a default, define the service under `mcpServers` in `~/.config/ply/mcp.json`. Identical registrations share a connection. Different registrations keep their own settings and credentials. Use `ply mcp list --all` to see sources and call an alternate by its listed name, e.g. `ply mcp tools docs-1`. Ply never retries a tool on a different connection.

Ply supports stdio and Streamable HTTP. Other MCP clients can register just `ply-mcp` over stdio to access the hub through a single tool. Ply ignores registrations of its own adapter. Individual tools can have their own dependencies. Agents and configured commands run as your host user without a sandbox.
`${env:NAME}` in an MCP header, argument or environment entry uses the host environment or the systemd credential `mcp-NAME`. Keep private values out of the registry.

With the default `~/.ply` home, reconnecting from the desktop asks systemd to start `ply.service` if its socket is missing or refuses connections. It uses the user service (system service for root), never restarts a running daemon, and leaves custom `PLY_HOME` instances alone. Close the desktop before stopping the service for maintenance.

Bulk imports yield between journals so messages and jobs can be saved while history loads. If a journal still holds the writer, Ply waits to save the original request rather than rerunning it. A staged session that takes over two minutes to publish rolls back. Retry that import when the host is less busy.

For a local Linux desktop, run `cargo run --locked --manifest-path ui/Cargo.toml` in another shell with `ply` on `PATH`.

For a Mac-only installation, install Xcode Command Line Tools, rustup and OpenSSL development files (`brew install openssl@3`), then run the following in a trusted Ply checkout. This installs the normal desktop updater without configuring SSH or installing anything on Linux:

```sh
./deploy/install-updates.sh --local-only
open "$HOME/Applications/Ply.app"
```

For both workspaces, use the same Mac prerequisites and a trusted SSH alias or `user@host`. With rustup on the Mac and Rust on the Linux host, this installs a missing server over SSH, checks the connection, builds the Mac app and enables updates. On Debian and Ubuntu the host installer uses apt for missing system packages (root or passwordless sudo required).

```sh
./deploy/install-updates.sh --host my-linux-host
```

This installs Ply at `~/Applications/Ply.app` and builds updates from `main`. Choose **Restart Ply** from ⌘K to switch to the latest build.

Open `/connect-phone` on your Mac and scan the QR code in Ply on your iPhone. On the same local network, compare the fingerprints and approve on your Mac. Ply on the phone connects directly to the Linux host over SSH. If your network blocks pairing, use **Use pairing code instead**. See [iPhone setup](../ios/README.md#build-and-pair).

On iPhone, **Settings → Notifications → Agent pings** can send a push after 1–60 minutes when your Mac is idle. Inferred alerts are optional. [Apple push setup and activity detection](../ios/README.md#waiting-for-you-notifications).

## Measuring desktop startup

Ply replaces `~/Library/Application Support/Ply/startup.json` on macOS (`~/.config/ply/startup.json` on Linux) after each launch. `at_ms` gives milestones in milliseconds since the app entered `run()`. `elapsed_ms` ends at the frame after the restored panes are drawn, or at a 30-second timeout. Hidden chats and terminal replay count toward readiness. Hidden dashboards and plugins load when shown and count as `deferred_views` instead.

For the first snapshot, `first_byte_ms` includes the server wait and round trip. Subtract it from `request_ms` to estimate the remaining transfer time. `decode_ms` is separate. The report contains timings and counts, not session IDs, paths or content. The local report works without Sentry.

With Sentry configured, Ply reports each failed gateway attempt, including attempts followed by a successful retry. Reports include the operation, model family, failure category, attempt number, elapsed time and HTTP status when available. They exclude cancelled requests, raw diagnostics, prompts and responses.

To keep launch history in Sentry, configure the desktop with the Ply project’s public DSN in `~/.local/state/ply/sentry-dsn` (or `PLY_SENTRY_DSN`, which takes precedence) and restart. In Sentry Trace Explorer, filter by `transaction:desktop.startup`. Each completed or timed-out launch submits one transaction with the aggregate report in `extra.timing`. The child spans measure time from launch to each milestone, including `visible_ready` and `panes_ready`; they overlap, so don’t add them together. Timeouts have `deadline_exceeded` status. Launches taking at least two seconds or timing out also report **Slow desktop startup** as a warning.

## Updating the host

**⌘K → Update daemon** builds `main` on the host while you work. If the binary is unchanged, it skips the restart. Otherwise it waits for imports to finish, queues new turns and gives active turns up to 90 seconds to finish or pause between tool batches. If the updater disconnects while waiting, the pause expires after 10 seconds. The first update from an older daemon can only wait for a quiet moment.

The desktop reconnects automatically. Sessions interrupted by the update continue from saved history, including after a rollback. Stopped sessions stay stopped. A command still running at the deadline can be interrupted after making changes, so agents are asked to check what finished before repeating work. Use `job run` for long commands that must survive a restart. If the health check fails, the updater restores and checks the previous binary. Build logs are in `~/.cache/ply/daemon/update.log` on the host.

The [daemon updater](../deploy/update-daemon.py) needs Python 3, Git, Cargo, and a systemd service with `KillMode=process`. **Update daemon** can start a stopped service for the default home. It supports a user service or the system service when connected as root. The binary must be `~/.local/bin/ply` or `/usr/local/bin/ply` (non-interactive sudo required if the latter directory is not writable).

To keep agents from taking over the host, set limits in `ply.service` (systemd 254 or later). `PLY_AGENT_*` applies to all commands one agent has running, together. The other limits cover all agents:

```ini
[Service]
Delegate=yes
DelegateSubgroup=ply-daemon
Environment="PLY_AGENT_CPU_MAX=1000000 100000"
Environment=PLY_AGENT_MEMORY_MAX=64G
Environment=PLY_AGENT_SWAP_MAX=0
MemoryMax=200G
MemorySwapMax=0
```

This allows 10 cores and 64 GB per agent, and 200 GB in total. The `PLY_AGENT_*` values use the cgroup v2 formats of `cpu.max`, `memory.max` and `memory.swap.max`. At a limit the kernel stops the largest command, never the daemon. Avoid `MemoryHigh`, also on parent slices: it slows everything in the group down instead, which can freeze Ply and even SSH logins.

When a job ends or a shell command times out, Ply also stops the processes it started in the background. Those of a finished shell command keep running until a subagent has been idle for 10 minutes, or the agent is closed.
