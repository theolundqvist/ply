#!/bin/bash
set -euo pipefail
label=com.theolundqvist.plywake.update
base="$HOME/Library/Application Support/Plywake"
plist="$HOME/Library/LaunchAgents/$label.plist"
config="$HOME/.config/plywake"
mkdir -p "$base" "$config" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
if [[ $# == 2 && $1 == --host ]]; then
    host=$2
elif [[ $# == 0 && -f "$config/mac-host" ]]; then
    host=$(<"$config/mac-host")
else
    echo "Usage: $0 --host USER@HOST (or an SSH alias)" >&2
    exit 2
fi
[[ "$host" =~ ^[A-Za-z0-9_][A-Za-z0-9_@.:-]*$ ]] || { echo 'Invalid SSH host' >&2; exit 2; }
ssh -T -oBatchMode=yes -oConnectTimeout=6 "$host" '~/.local/bin/plywake bridge' <<<'{"op":"hello"}' | grep -q '"protocol":1'
printf '%s\n' "$host" >"$config/mac-host"
install -m 755 "$(dirname "$0")/update-mac.sh" "$base/update-mac.sh"
cat > "$plist" <<PLIST
<plist version="1.0"><dict>
<key>Label</key><string>$label</string>
<key>ProgramArguments</key><array><string>$base/update-mac.sh</string></array>
<key>RunAtLoad</key><true/>
<key>StartInterval</key><integer>60</integer>
<key>ProcessType</key><string>Background</string>
<key>StandardOutPath</key><string>$HOME/Library/Logs/Plywake-update.log</string>
<key>StandardErrorPath</key><string>$HOME/Library/Logs/Plywake-update.log</string>
</dict></plist>
PLIST
plutil -lint "$plist"
domain="gui/$(id -u)"
if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
launchctl bootstrap "$domain" "$plist"
