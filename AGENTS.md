Always ship Ply changes directly to production on `main`; never open pull requests.

Keep each plugin in `plugins/<name>/` as a standalone host executable with its own `Cargo.toml`, `Cargo.lock` and relative dependency on `../../plugin-sdk`. Commit and push shared plugin sources here (see `plugins/ci/` and `plugins/pr-triage/`). For local-only plugins, add `/plugins/<name>/` to the root `.gitignore` before staging. Keep `plugins/v3/` ignored. Store private configuration and runtime data outside the checkout. See [plugins/README.md](plugins/README.md) for build and install instructions.

Keep plugin dependencies and business logic out of the daemon and desktop. Only bounded, validated data crosses into the desktop; never load plugin code into the daemon or desktop. Test boundary changes with and without the `plugins` feature in both Cargo packages.
