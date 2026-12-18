#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")"
bin="$HOME/.local/share/ply-codex-credits"
units="$HOME/.config/systemd/user"
install -d "$bin" "$units"
install -m644 package.json bun.lock gateway.ts policy.ts scope.ts "$bin/"
(cd "$bin" && "$HOME/.bun/bin/bun" install --frozen-lockfile --ignore-scripts)
install -m644 ply-codex-credits.service "$units/"
install -d -m700 "$HOME/.ply/codex-credits"
systemctl --user daemon-reload
systemctl --user enable ply-codex-credits.service
systemctl --user restart ply-codex-credits.service
