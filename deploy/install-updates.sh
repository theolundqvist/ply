#!/bin/bash
set -euo pipefail
label=com.theolundqvist.ply.update
base="$HOME/Library/Application Support/Ply"
plist="$HOME/Library/LaunchAgents/$label.plist"
config="$HOME/.config/ply"
mkdir -p "$base" "$config" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
if [[ $# == 1 && $1 == --local-only ]]; then
    host=
elif [[ $# == 2 && $1 == --host ]]; then
    host=$2
elif [[ $# == 0 && -f "$config/mac-host" ]]; then
    host=$(<"$config/mac-host")
else
    echo "Usage: $0 --host USER@HOST (or an SSH alias) | --local-only" >&2
    exit 2
fi
[[ ${1:-} == --local-only || "$host" =~ ^[A-Za-z0-9_][A-Za-z0-9_@.:-]*$ ]] || { echo 'Invalid SSH host' >&2; exit 2; }
export PATH="$HOME/.cargo/bin:$PATH"
xcode-select -p >/dev/null || { xcode-select --install; exit 1; }
command -v rustup >/dev/null || { echo 'Install Rust from https://rustup.rs and run this again.' >&2; exit 1; }
rustup run 1.100.1 cargo --version >/dev/null 2>&1 || rustup toolchain install 1.100.1 --profile minimal
if [[ -n "$host" ]]; then
    remote=(ssh -T -oBatchMode=yes -oConnectTimeout=6 "$host")
    root=$(cd "$(dirname "$0")/.." && pwd)
    git -C "$root" archive HEAD Cargo.toml Cargo.lock examples plugins plugin-sdk shared src deploy |
        "${remote[@]}" "bash -c 'set -eu; d=\$(mktemp -d); trap \"rm -rf -- \\\"\$d\\\"\" EXIT; tar -xf - -C \"\$d\"; bash \"\$d/deploy/install-linux.sh\"'"
    # shellcheck disable=SC2088 # The remote login shell expands ~.
    "${remote[@]}" '~/.local/bin/ply bridge' <<<'{"op":"hello"}' | grep -q '"protocol":1'
    printf '%s\n' "$host" >"$config/mac-host"
fi
install -m 755 "$(dirname "$0")/update-mac.sh" "$base/update-mac.sh"
cat > "$plist" <<PLIST
<plist version="1.0"><dict>
<key>Label</key><string>$label</string>
<key>ProgramArguments</key><array><string>$base/update-mac.sh</string></array>
<key>RunAtLoad</key><true/>
<key>StartInterval</key><integer>60</integer>
<key>ProcessType</key><string>Background</string>
<key>StandardOutPath</key><string>$HOME/Library/Logs/Ply-update.log</string>
<key>StandardErrorPath</key><string>$HOME/Library/Logs/Ply-update.log</string>
</dict></plist>
PLIST
plutil -lint "$plist"
domain="gui/$(id -u)"
"$base/update-mac.sh"
codesign --verify --deep --strict "$HOME/Applications/Ply.app"
if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
launchctl enable "$domain/$label"
launchctl bootstrap "$domain" "$plist"
if [[ -z "$host" ]]; then
    # Explicit first-run choice only. A missing or unreachable server on
    # an existing installation must never imply local execution.
    if [[ ! -e "$config/mac-host" && ! -e "$base/window-host" ]]; then
        printf 'only-mac\n' > "$base/window-host"
    fi
    printf 'Open Ply and choose This Mac: open %q\n' "$HOME/Applications/Ply.app"
fi
