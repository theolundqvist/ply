# Standalone host plugins

Keep each plugin in its own `plugins/<name>/` Cargo package with a lockfile and a relative dependency on `../../plugin-sdk`. Don't add it to the daemon or desktop dependencies. For a local-only plugin, add `/plugins/<name>/` to the root `.gitignore` before staging. Keep snapshots, credentials and other runtime data outside the checkout.

From the repository root, build and install **one trusted plugin** on the host:

```bash
name=ci  # or pr-triage
cargo build --locked --release --manifest-path "plugins/$name/Cargo.toml"
dir="${PLY_HOME:-$HOME/.ply}/plugins"
install -d -m700 "$dir"
install -m700 "plugins/$name/target/release/$name" "$dir/.$name.new"
mv "$dir/.$name.new" "$dir/$name"
```

These plugins use existing local data sources; installing them doesn't start any collectors.

- `ci` reads the Scape staging monitor under `~/.paseo/plugin-data/staging-ci-watch/` and local PR Cockpit on port 4820.
- `pr-triage` reads `~/.local/share/pr-triage/plugin-snapshot.json` (fallback: `snapshot.json`). Its actions are specific to Ludvig's Scape workflow. To enable message delivery, put the intended coordinator's full 32-character Ply session ID in `~/.local/share/pr-triage/triage-session` on the host. Rendering doesn't require that file.
