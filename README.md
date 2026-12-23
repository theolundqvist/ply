# Ply

I got tired of bloated coding harnesses with a hundred features neither my agents nor I ever used. So I built [Ply](https://theolundqvist.github.io/ply/).

I borrowed the core idea from [Microsoft’s FreeHand](https://microsoft.github.io/FreeHand/): give the agent **one tool, Bash**, and let it decide how to work. Even managing its own context is just a shell command.

I wrote the [harness](src/runtime.rs) and [desktop](ui/) in Rust. [GPUI](https://www.gpui.rs/) renders the UI directly on the GPU. No Electron, browser engine or JavaScript runtime.

![Two agents working side by side on an offline map](docs/images/workspace.png)

I run the server on Linux and connect from my Mac or iPhone over SSH. I can close my laptop, leave the agents working and come back to the same tabs, panes and drafts. Chats can also run [directly on a Mac](docs/hosts.md) without a server.

## Install

On the Linux host (Debian or Ubuntu, with stable Rust):

```sh
sudo apt install build-essential git curl pkg-config sqlite3 libsqlite3-dev libcurl4-openssl-dev libssl-dev
git clone https://github.com/theolundqvist/ply.git
cd ply
./deploy/install-linux.sh
```

On the Mac, from a checkout, with Xcode Command Line Tools, rustup and `brew install openssl@3`:

```sh
./deploy/install-updates.sh --host my-linux-host   # or --local-only
open "$HOME/Applications/Ply.app"
```

Press **⌘K → Add account** to sign in to Claude, Codex or Antigravity. [Setup](docs/setup.md) covers accounts, MCP, updates and resource limits.

Agents run Bash as your user, **without a sandbox**.

## Use

Press **⌘K** to find any command or setting. Agents and terminals share one CLI:

```sh
ply agent spawn -m astra -e high 'Review the offline map changes.'
ply agent tree
ply --help
```

## Docs

| Page | Covers |
| --- | --- |
| [Agents and the shell](docs/agents.md) | Subagents, jobs, schedules, context and files |
| [Reading a chat](docs/chat.md) | Tool visibility, replies and live activity |
| [Desktop](docs/desktop.md) | Shortcuts, projects, filters, session status, usage and imports |
| [Status bar and Sessions list](docs/desktop-extensions.md) | Customizing what they show |
| [Plugins and dashboards](docs/panes.md) | Custom panes and live tables |
| [Choosing a host](docs/hosts.md) | Cloud, local chats and Mac access |
| [Setup and updates](docs/setup.md) | Installation, accounts, MCP and updating |
| [iPhone](ios/README.md) | Building, pairing and notifications |
