# Standalone host plugins

Keep each plugin in its own `plugins/<name>/` Cargo package with a lockfile and a relative dependency on `../../plugin-sdk`. Don't add it to the daemon or desktop dependencies. For a local-only plugin, add `/plugins/<name>/` to the root `.gitignore` before staging. Keep snapshots, credentials and other runtime data outside the checkout.

Set `authors`, `version` and a short `description` in the `[package]` section of `Cargo.toml`. Use public display names without email addresses. Put a landscape `preview.png` (up to 1 MiB, synthetic data only) beside the manifest. The host syncs these folders and the SDK during install and daemon updates. `/plugins` searches names, authors and descriptions without running plugin code. Selecting a result starts an agent to install and customize it, then open it beside the installer. Keep customized sources outside the managed snapshot.

To install **one trusted plugin** manually from the repository root:

```bash
name=pr-cockpit  # or ci, pr-triage
cargo build --locked --release --manifest-path "plugins/$name/Cargo.toml"
dir="${PLY_HOME:-$HOME/.ply}/plugins"
install -d -m700 "$dir"
install -m700 "plugins/$name/target/release/$name" "$dir/.$name.new"
mv "$dir/.$name.new" "$dir/$name"
```

These plugins use existing local data sources; installing them doesn't start any collectors.

- [`pr-cockpit`](pr-cockpit/) reads **your host's** PR Cockpit inbox at `127.0.0.1:4820` (`COCKPIT_PORT` to override). Run Cockpit on the Ply host first. Reconnect Ply on iPhone, then open **Tabs → PR Cockpit** (under **Plugins** if several are installed). The native queue and PR reader require a current Ply daemon and iOS app. An opened PR can be reviewed, commented on, closed, reopened and merged on GitHub; see [Ply for iPhone and iPad](../ios/README.md). On desktop use `ply plugin pr-cockpit`.

- `ci` reads the Scape staging monitor under `~/.paseo/plugin-data/staging-ci-watch/` and local PR Cockpit on port 4820.
- `pr-triage` reads `~/.local/share/pr-triage/plugin-snapshot.json` (fallback: `snapshot.json`). Its actions are specific to Ludvig's Scape workflow. To enable message delivery, put the intended coordinator's full 32-character Ply session ID in `~/.local/share/pr-triage/triage-session` on the host. Rendering doesn't require that file.
