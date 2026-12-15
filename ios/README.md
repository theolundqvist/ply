# Plywake for iPhone and iPad

This SwiftUI client uses the same `plywake bridge` over SSH as the Mac. It connects directly to the Linux host, not through the laptop. The existing Rust daemon runs the tools and models and stores sessions. Closing the app leaves agents running. The phone keeps its own drafts and read positions, and doesn't claim desktop commands or change the Mac's panes.

## Build and pair

On a Mac with Xcode, Python 3 and [XcodeGen](https://github.com/yonaskolb/XcodeGen):

```sh
cd ios
python3 configure.py my-linux-host
open Plywake.xcodeproj
```

The optional argument is an already trusted SSH alias. The script reads the user, host, port and **public** Ed25519 host key and writes `Plywake/Server.json` (ignored by Git). This file goes in the app bundle, so remove it and rerun `python3 configure.py` before sharing a generic build. Without a preset, enter these fields in the app. The phone must reach that host directly; SSH jump hosts and the Mac's SSH config are not used at runtime.

1. Select the Plywake scheme, a signing team you control and your device (iOS 18+). Change the bundle identifier if needed. Run in Xcode.
2. Tap **Copy device public key**. Append that single line to `~/.ssh/authorized_keys` on the host using your trusted connection. For development installs you can also retrieve `Documents/plywake.pub` from the app container using Xcode. The private key stays in the device's Keychain. Each phone and simulator needs its own pairing.
3. Tap **Connect**. The first attempt with a preset will be refused until step 2 is complete. If entering the host key manually, get the full public key from `/etc/ssh/ssh_host_ed25519_key.pub` via your trusted connection.

The key line restricts SSH to `plywake bridge`. **This still grants access to sessions, files and arbitrary commands through agents.** Only authorize devices you trust. Remove the corresponding line on the server to revoke future connections.

## Use

Search sessions, open a transcript, expand a command to fetch its output, or tap the compose icon to start an agent in a recent or custom server directory. The model menu uses the server catalog. During a turn tap **Steer** to switch to **Queue**. If the connection drops during submission, **Retry** reuses the saved request and receipt key. Files upload when selected. The native client doesn't implement desktop pane layouts, terminal or plugin views.

Run the Plywake scheme's tests with ⌘U. The optional live read test requires a paired SSH test server on `127.0.0.1` in the simulator's preset, with at least one non-empty session. It reads the directory, latest transcript, incremental updates and tool output without sending a prompt.
