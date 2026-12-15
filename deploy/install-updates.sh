#!/bin/bash
set -euo pipefail
label=com.theolundqvist.plywake.update
base="$HOME/Library/Application Support/Plywake"
plist="$HOME/Library/LaunchAgents/$label.plist"
mkdir -p "$base" "$HOME/Library/LaunchAgents" "$HOME/Library/Logs"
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
